//! Long-running series read models and local editorial workflows.
use super::SqliteSpindleService;
use anyhow::Context;
use anyhow::Result;
use rusqlite::OptionalExtension;
use sha2::Digest;
use spindle_core::serial::*;
use std::collections::{BTreeMap, BTreeSet};

mod book_review_receipts;

impl SqliteSpindleService {
    pub async fn get_editorial_queue(
        &self,
        input: GetEditorialQueueInput,
    ) -> Result<EditorialQueueOutput> {
        let signature = reader_model_signature(self)?;
        self.repository()
            .pool()
            .read(move |conn| {
                Ok((|| -> Result<_> {
                    let tx = conn.transaction()?;
                    let branch =
                        editorial_branch(&tx, &input.project_id, input.branch_id.as_deref())?;
                    let items = editorial_items(&tx, &input.project_id, &branch)?;
                    let items: Vec<_> = items
                        .into_iter()
                        .filter(|i| {
                            input.status.map_or(
                                !matches!(
                                    i.status,
                                    EditorialStatus::Resolved | EditorialStatus::Dismissed
                                ),
                                |s| s == i.status,
                            )
                        })
                        .collect();
                    let total = items.len();
                    let offset = input.offset.unwrap_or(0);
                    let limit = input.limit.unwrap_or(30).clamp(1, 100);
                    let page: Vec<_> = items.into_iter().skip(offset).take(limit).collect();
                    let source = page
                        .iter()
                        .max_by_key(|item| (item.book_number, item.chapter_number))
                        .map(|last| editorial_source(&tx, last, &signature))
                        .transpose()?;
                    let items = page
                        .into_iter()
                        .map(|item| {
                            let current_source_hash = source
                                .as_ref()
                                .and_then(|source| {
                                    source.hashes.get(&(item.book_number, item.chapter_number))
                                })
                                .cloned();
                            let observation = source
                                .as_ref()
                                .and_then(|source| source.current_editorial_observation(&item));
                            let reader_observation_current =
                                is_reader_reaction(&item).then_some(observation.is_some());
                            let chapter_preview = if input.preview_item_id.as_ref()
                                == Some(&item.id)
                            {
                                let markdown = current_source_hash
                                    .as_ref()
                                    .map(|_| editorial_chapter_markdown(&tx, &item))
                                    .transpose()?;
                                Some(EditorialChapterPreview {
                                    markdown,
                                    observation_quote: observation
                                        .and_then(|(_, observation)| observation.evidence.as_ref())
                                        .map(|evidence| evidence.exact_quote.clone()),
                                })
                            } else {
                                None
                            };
                            Ok(EditorialItemView {
                                source_changed: current_source_hash.as_ref()
                                    != Some(&item.source_hash),
                                current_source_hash,
                                reader_observation_current,
                                item,
                                chapter_preview,
                            })
                        })
                        .collect::<Result<_>>()?;
                    tx.commit()?;
                    Ok(EditorialQueueOutput {
                        items,
                        total,
                        next_offset: (offset.saturating_add(limit) < total)
                            .then_some(offset.saturating_add(limit)),
                    })
                })())
            })
            .await?
    }

    pub async fn decide_editorial_item(
        &self,
        input: DecideEditorialItemInput,
    ) -> Result<EditorialItem> {
        anyhow::ensure!(
            input.note.len() <= 4000,
            "editorial note is limited to 4000 bytes"
        );
        anyhow::ensure!(
            !matches!(
                input.status,
                EditorialStatus::Accepted | EditorialStatus::Resolved
            ) || !input.note.trim().is_empty(),
            "describe the requested revision or how it was resolved"
        );
        let signature = reader_model_signature(self)?;
        self.repository()
            .pool()
            .write(move |conn| {
                Ok((|| -> Result<_> {
                    let tx = conn.transaction()?;
                    let (branch, mut item): (String, EditorialItem) = tx.query_row(
                        "SELECT branch_id, payload FROM editorial_item WHERE id = ?1 AND project_id = ?2",
                        rusqlite::params![input.item_id, input.project_id],
                        |row| Ok((row.get(0)?, super::row::json(row, 1)?)),
                    )?;
                    anyhow::ensure!(
                        item.id == input.item_id && item.project_id == input.project_id
                            && item.branch_id == branch,
                        "editorial item identity does not match the queue"
                    );
                    anyhow::ensure!(
                        item.revision == input.expected_revision,
                        "editorial decision changed; reload the queue"
                    );
                    let source = editorial_source(&tx, &item, &signature)?;
                    let current_hash = source.hashes.get(&(item.book_number, item.chapter_number));
                    anyhow::ensure!(
                        current_hash == input.reviewed_source_hash.as_ref(),
                        "source changed since review; reload the queue and inspect the manuscript"
                    );
                    anyhow::ensure!(
                        current_hash.is_some()
                            || matches!(
                                input.status,
                                EditorialStatus::Dismissed | EditorialStatus::Resolved
                            ),
                        "source chapter was removed; only resolve or dismiss this item"
                    );
                    if is_reader_reaction(&item) {
                        if input.status == EditorialStatus::Accepted {
                            anyhow::ensure!(
                                source.current_editorial_observation(&item).is_some(),
                                "reader evidence is outdated or unavailable; reread and select a current reaction"
                            );
                        }
                        if input.status == EditorialStatus::Resolved && current_hash.is_some() {
                            anyhow::ensure!(
                                source.full_readings.contains(&(item.book_number, item.chapter_number)),
                                "reread the current chapter and any changed earlier chapters before resolving this reaction"
                            );
                        }
                    }
                    item.status = input.status;
                    item.revision = item
                        .revision
                        .checked_add(1)
                        .context("editorial revision overflow")?;
                    item.decisions.push(EditorialDecision {
                        status: input.status,
                        note: input.note.trim().into(),
                        reviewed_source_hash: input.reviewed_source_hash,
                        recorded_at: chrono::Utc::now().to_rfc3339(),
                    });
                    tx.execute(
                        "UPDATE editorial_item SET payload = ?2 WHERE id = ?1",
                        rusqlite::params![item.id, serde_json::to_string(&item)?],
                    )?;
                    tx.commit()?;
                    Ok(item)
                })())
            })
            .await?
    }

    pub(crate) async fn editorial_threads(
        &self,
        project_id: &str,
        branch_id: &str,
        position: (i32, i32),
        scene_order: Option<i32>,
        target_rating: Option<&str>,
    ) -> Result<Vec<spindle_core::models::ActiveThreadSummary>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let rating_limit = target_rating
            .and_then(|rating| {
                READER_RATINGS
                    .iter()
                    .position(|known| known.eq_ignore_ascii_case(rating))
            })
            .unwrap_or(0) as u8;
        let signature = reader_model_signature(self)?;
        self.repository()
            .pool()
            .read(move |conn| {
                Ok((|| -> Result<_> {
                    let snapshot = conn.savepoint()?;
                    let items: Vec<_> = editorial_items(&snapshot, &project_id, &branch_id)?
                        .into_iter()
                        .rev()
                        .filter(|item| {
                            item.status == EditorialStatus::Accepted
                                && (item.book_number, item.chapter_number) == position
                        })
                        .collect();
                    let Some(first) = items.first() else {
                        return Ok(Vec::new());
                    };
                    let source = editorial_source(&snapshot, first, &signature)?;
                    let Some(current_hash) = source.hashes.get(&position) else {
                        return Ok(Vec::new());
                    };
                    let threads = items
                        .iter()
                        .filter_map(|item| {
                            let decision = item.decisions.last().filter(|decision| {
                                decision.status == EditorialStatus::Accepted
                                    && decision.reviewed_source_hash.as_ref() == Some(current_hash)
                                    && !decision.note.trim().is_empty()
                            })?;
                            if is_reader_reaction(item) {
                                let (record, observation) =
                                    source.current_editorial_observation(item)?;
                                let evidence = observation.evidence.as_ref()?;
                                if scene_order.is_none()
                                    || observation.scene_order != scene_order
                                    || serial_rating_rank(&record.rating) > rating_limit
                                {
                                    return None;
                                }
                                Some(spindle_core::models::ActiveThreadSummary {
                                    id: item.id.clone(),
                                    kind: "editorial".into(),
                                    name: format!(
                                        "Selected reader reaction in scene {}",
                                        scene_order?
                                    ),
                                    statement: format!(
                                        "{} — “{}”",
                                        crate::format::truncate_to_bytes(&item.description, 180),
                                        crate::format::truncate_to_bytes(
                                            &evidence.exact_quote,
                                            120
                                        )
                                    ),
                                    status: "accepted; unresolved".into(),
                                    next_expectation: Some(decision.note.clone()),
                                })
                            } else if source
                                .readings
                                .get(&position)
                                .map_or(serial_rating_rank(&source.rating), |record| {
                                    serial_rating_rank(&record.rating)
                                })
                                <= rating_limit
                            {
                                Some(spindle_core::models::ActiveThreadSummary {
                                    id: item.id.clone(),
                                    kind: "editorial".into(),
                                    name: "Author's chapter revision note".into(),
                                    statement: decision.note.clone(),
                                    status: "accepted; unresolved".into(),
                                    next_expectation: None,
                                })
                            } else {
                                None
                            }
                        })
                        .collect();
                    snapshot.commit()?;
                    Ok(threads)
                })())
            })
            .await?
    }

    pub(crate) async fn reader_question_threads(
        &self,
        project_id: &str,
        branch_id: &str,
        book: i32,
        chapter: i32,
        target_rating: Option<&str>,
    ) -> Result<Vec<spindle_core::models::ActiveThreadSummary>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let target_explicit =
            target_rating.is_some_and(|r| r.trim().eq_ignore_ascii_case("explicit"));
        let signature = reader_model_signature(self)?;
        self.repository()
            .pool()
            .read(move |conn| {
                Ok((|| -> Result<_> {
                    // No inference and no hash walk for projects without an
                    // earlier reading. Validate the candidate and all fallback
                    // readings in the same snapshot as the prose they saw.
                    // A nested savepoint keeps the enclosing preparation snapshot.
                    // On a standalone reader it starts the read transaction.
                    let tx = conn.savepoint()?;
                    let last = tx
                        .query_row(
                            &format!(
                                "SELECT book_number, chapter_number FROM reader_memory \
                         WHERE project_id = ?1 AND branch_id = ?2 \
                           AND {READER_CACHE_CURSOR} AND (book_number, chapter_number) < (?3, ?4) \
                         ORDER BY book_number DESC, chapter_number DESC LIMIT 1"
                            ),
                            rusqlite::params![project_id, branch_id, book, chapter],
                            |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i32>(1)?)),
                        )
                        .optional()?;
                    let Some((book_number, chapter_number)) = last else {
                        return Ok(Vec::new());
                    };
                    let mut source = reader_source(
                        &tx,
                        &ReadEpisodeInput {
                            project_id,
                            branch_id: Some(branch_id),
                            book_number,
                            chapter_number,
                            force: false,
                        },
                        &signature,
                    )?;
                    let record = source
                        .readings
                        .remove(&(book_number, chapter_number))
                        .filter(|record| record.outcome.status == "read")
                        .or(source.prior);
                    tx.commit()?;
                    let Some(record) = record else {
                        return Ok(Vec::new());
                    };
                    let questions_source = if record.rating.trim().eq_ignore_ascii_case("explicit")
                        && !target_explicit
                    {
                        record
                            .safe_open_questions
                            .into_iter()
                            .filter(|q| super::service::is_non_explicit_question(q))
                            .collect::<Vec<_>>()
                    } else {
                        record.open_questions
                    };
                    Ok(questions_source
                        .into_iter()
                        .map(|q| q.trim().to_string())
                        .filter(|q| !q.is_empty())
                        .take(6)
                        .enumerate()
                        .map(|(idx, q)| spindle_core::models::ActiveThreadSummary {
                            id: format!("{}:q:{idx}", record.id),
                            kind: "reader_question".into(),
                            name: format!(
                                "Unresolved reader question (Bk {} Ch {})",
                                record.book_number, record.chapter_number
                            ),
                            statement: crate::format::truncate_to_bytes(&q, 240).into(),
                            status: "open".into(),
                            next_expectation: Some(
                                "Keep this thread alive or pay it off cleanly — do not drop it."
                                    .into(),
                            ),
                        })
                        .collect())
                })())
            })
            .await?
    }

    pub async fn read_episode(&self, input: ReadEpisodeInput) -> Result<ReadEpisodeOutput> {
        let model_signature = reader_model_signature(self)?;
        let source = self
            .repository()
            .pool()
            .read({
                let input = input.clone();
                let signature = model_signature.clone();
                move |conn| {
                    Ok((|| -> Result<_> {
                        let tx = conn.transaction()?;
                        let source = reader_source(&tx, &input, &signature)?;
                        tx.commit()?;
                        Ok(source)
                    })())
                }
            })
            .await??;
        let target = (input.book_number, input.chapter_number);
        let source_hash = source
            .hashes
            .get(&target)
            .context("reader source cursor missing")?
            .clone();
        let prior = &source.prior;
        let expected_parent_id = prior.as_ref().map(|p| p.id.clone());
        let expected_current_id = source.readings.get(&target).map(|record| record.id.clone());
        let mut trace = ReaderMemoryTrace {
            source_hash: source_hash.clone(),
            loaded_memory_id: prior.as_ref().map(|p| p.id.clone()),
            stale_records_ignored: source.stale_records,
            chapter_coverage: Some(source.coverage.clone()),
            unread_prior_chapters: source
                .hashes
                .keys()
                .filter(|position| **position < target)
                .map(|(b, c)| format!("{b}:{c}"))
                .filter(|key| {
                    prior
                        .as_ref()
                        .is_none_or(|p| !p.chapters_read.contains(key))
                })
                .collect(),
            ..Default::default()
        };
        if let Some(cached) = source.readings.get(&target).filter(|_| !input.force) {
            trace.cached = true;
            trace.stored_memory_id = Some(cached.id.clone());
            return Ok(ReadEpisodeOutput {
                outcome: cached.outcome.clone(),
                memory: trace,
            });
        }
        let mut prior_notes = prior
            .as_ref()
            .map(|p| p.outcome.notes.clone())
            .unwrap_or_default();
        if let Some(prior) = prior
            && !prior.open_questions.is_empty()
        {
            prior_notes.push_str(&format!(
                "\nOpen reader questions:\n{}",
                prior.open_questions.join("\n")
            ));
        }
        if !trace.unread_prior_chapters.is_empty() {
            prior_notes.push_str(&format!("\n{} earlier chapters have not been reviewed. Treat their events as unknown; do not fill gaps by invention.", trace.unread_prior_chapters.len()));
        }
        let rating = source.rating.clone();
        let (mut outcome, safe_plot_questions) = self
            .read_available_chapter(
                &input.project_id,
                &source.scenes,
                &source.audience,
                Some(rating.clone()),
                &prior_notes,
                source.coverage.is_complete(),
            )
            .await?;
        if !matches!(outcome.status.as_str(), "read" | "partial") {
            trace.persistence_note = Some(format!(
                "reading {}: previous memory preserved",
                outcome.status
            ));
            return Ok(ReadEpisodeOutput {
                outcome,
                memory: trace,
            });
        }
        outcome.notes = crate::format::truncate_to_bytes(&outcome.notes, 4000).to_string();
        let questions = outcome
            .open_questions
            .clone()
            .unwrap_or_else(|| {
                prior
                    .as_ref()
                    .map(|p| p.open_questions.clone())
                    .unwrap_or_default()
            })
            .into_iter()
            .filter(|q| !q.trim().is_empty())
            .take(12)
            .map(|q| crate::format::truncate_to_bytes(&q, 240).to_string())
            .collect::<Vec<_>>();
        let safe_raw = if rating.trim().eq_ignore_ascii_case("explicit") {
            safe_plot_questions.unwrap_or_else(|| {
                prior
                    .as_ref()
                    .map(|p| p.safe_open_questions.clone())
                    .unwrap_or_default()
            })
        } else {
            safe_plot_questions.unwrap_or_else(|| questions.clone())
        };
        let safe_questions = safe_raw
            .into_iter()
            .map(|q| q.trim().to_string())
            .filter(|q| !q.is_empty() && super::service::is_non_explicit_question(q))
            .take(12)
            .map(|q| crate::format::truncate_to_bytes(&q, 240).to_string())
            .collect::<Vec<_>>();
        outcome.open_questions = Some(questions.clone());
        let mut chapters_read = prior
            .as_ref()
            .map(|p| p.chapters_read.clone())
            .unwrap_or_default();
        if outcome.status == "read" {
            chapters_read.push(format!("{}:{}", target.0, target.1));
        }
        let available_scene_ids = source
            .scenes
            .iter()
            .filter(|scene| super::service::scene_stub_reason(&scene.full_text, 1).is_none())
            .map(|scene| scene.id.clone())
            .collect::<Vec<_>>();
        let record = ReaderMemoryRecord {
            id: format!("reader_memory:{}", ulid::Ulid::new()),
            project_id: input.project_id.clone(),
            branch_id: source.branch_id,
            book_number: target.0,
            chapter_number: target.1,
            source_hash: source_hash.clone(),
            chapters_read,
            open_questions: questions,
            safe_open_questions: safe_questions,
            rating,
            outcome: outcome.clone(),
        };
        let id = record.id.clone();
        if reader_model_signature(self)? != model_signature {
            trace.persistence_note =
                Some("Model configuration changed during reading; memory was not stored".into());
            return Ok(ReadEpisodeOutput {
                outcome,
                memory: trace,
            });
        }
        let stored = self.repository().pool().write(move |conn| {
            Ok((|| -> Result<bool> {
                let tx = conn.transaction()?;
                let mut check_input = input;
                check_input.branch_id = Some(record.branch_id.clone());
                let current = reader_source(&tx, &check_input, &model_signature)?;
                if current.hashes.get(&target) != Some(&source_hash)
                    || current.prior.as_ref().map(|p| &p.id) != expected_parent_id.as_ref()
                    || current.readings.get(&target).map(|record| &record.id) != expected_current_id.as_ref()
                {
                    return Ok(false);
                }
                // Derived caches after this chapter depend on this reading.
                // Refreshing an earlier read invalidates that dependent suffix.
                tx.execute("DELETE FROM reader_memory WHERE project_id = ?1 AND branch_id = ?2 AND (book_number, chapter_number) >= (?3, ?4)",
                    rusqlite::params![record.project_id, record.branch_id, target.0, target.1])?;
                tx.execute("INSERT INTO reader_memory (id, project_id, branch_id, book_number, chapter_number, payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    rusqlite::params![record.id, record.project_id, record.branch_id, target.0, target.1, serde_json::to_string(&record)?])?;
                stage_reader_concerns(&tx, &record, &available_scene_ids)?;
                tx.commit()?; Ok(true)
            })())
        }).await;
        match stored {
            Ok(Ok(true)) => trace.stored_memory_id = Some(id),
            Ok(Ok(false)) => {
                trace.persistence_note =
                    Some("Manuscript or prior reading changed; memory was not stored".into())
            }
            _ => {
                trace.persistence_note = Some(
                    "Reading completed, but memory could not be stored; retry the reading".into(),
                )
            }
        }
        Ok(ReadEpisodeOutput {
            outcome,
            memory: trace,
        })
    }

    pub async fn prepare_episode_release(
        &self,
        input: PrepareEpisodeReleaseInput,
    ) -> Result<EpisodeReleasePreview> {
        self.repository()
            .pool()
            .read(move |conn| {
                Ok((|| -> Result<_> {
                    let tx = conn.transaction()?;
                    let preview = episode_preview(&tx, &input)?;
                    tx.commit()?;
                    Ok(preview)
                })())
            })
            .await?
    }

    pub async fn release_episode(&self, input: ReleaseEpisodeInput) -> Result<EpisodeRelease> {
        self.repository().pool().write(move |conn| {
            Ok((|| -> Result<_> {
                let tx = conn.transaction()?;
                let preview = episode_preview(&tx, &PrepareEpisodeReleaseInput {
                    project_id: input.project_id.clone(), book_number: input.book_number, chapter_number: input.chapter_number,
                })?;
                anyhow::ensure!(preview.blocking_issues.is_empty(), "episode is not ready: {}", preview.blocking_issues.join("; "));
                anyhow::ensure!(preview.source_hash == input.expected_source_hash, "episode changed since preview; prepare the release again");
                let previous = latest_episode_release(&tx, &input.project_id, input.book_number, input.chapter_number)?;
                if let Some(previous) = &previous && previous.source_hash == preview.source_hash {
                    return Ok(previous.clone()); // retry of an already-recorded release
                }
                anyhow::ensure!(preview.previous_release_id == input.previous_release_id, "release history changed; prepare the release again before correcting it");
                let release = EpisodeRelease {
                    id: format!("episode_release:{}", ulid::Ulid::new()),
                    revision: previous.map_or(Some(1), |r| r.revision.checked_add(1)).context("release revision overflow")?, source_hash: preview.source_hash,
                    previous_release_id: preview.previous_release_id, released_at: chrono::Utc::now().to_rfc3339(),
                    note: input.note, snapshot: preview.snapshot,
                };
                tx.execute("INSERT INTO episode_release (id, project_id, book_number, chapter_number, revision, source_hash, payload) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
                    rusqlite::params![release.id, input.project_id, input.book_number, input.chapter_number, release.revision, release.source_hash, serde_json::to_string(&release)?])?;
                tx.commit()?;
                Ok(release)
            })())
        }).await?
    }

    pub async fn get_episode_release(
        &self,
        input: GetEpisodeReleaseInput,
    ) -> Result<EpisodeRelease> {
        self.repository()
            .pool()
            .read(move |conn| {
                conn.query_row(
                    "SELECT payload FROM episode_release WHERE id = ?1",
                    [&input.release_id],
                    |r| super::row::json(r, 0),
                )
            })
            .await
    }

    pub async fn get_series_status(
        &self,
        input: GetSeriesStatusInput,
    ) -> Result<SeriesStatusOutput> {
        let limit = input.limit.unwrap_or(50);
        anyhow::ensure!(
            (1..=200).contains(&limit),
            "limit must be between 1 and 200"
        );
        self.repository().pool().read(move |conn| {
            Ok((|| -> Result<_> {
                let tx = conn.transaction()?;
                let branch_id: String = tx.query_row("SELECT active_branch_id FROM project WHERE id = ?1", [&input.project_id], |r| r.get(0))?;
                let chapters = {
                    let mut stmt = tx.prepare("SELECT book_number, chapter_number FROM chapter WHERE project_id = ?1 ORDER BY book_number, chapter_number")?;
                    stmt.query_map([&input.project_id], |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i32>(1)?)))?.collect::<rusqlite::Result<Vec<_>>>()?
                };
                let mut output = SeriesStatusOutput { project_id: input.project_id.clone(), branch_id, published_through: None,
                    released_episodes: 0, draft_backlog: 0, ready_backlog: 0, episodes: Vec::new(), next_offset: None };
                let mut contiguous = true;
                let mut previous_position = None;
                // ponytail: status validates current prose in O(manuscript size).
                // Cache per-chapter source hashes if this becomes a measured UI bottleneck.
                for (book_number, chapter_number) in chapters {
                    let preview = episode_preview(&tx, &PrepareEpisodeReleaseInput { project_id: input.project_id.clone(), book_number, chapter_number })?;
                    let release = latest_episode_release(&tx, &input.project_id, book_number, chapter_number)?;
                    let adjacent = match previous_position {
                        None => book_number == 1 && (0..=1).contains(&chapter_number),
                        Some((book, chapter)) => (book_number == book && chapter_number == chapter + 1)
                            || (book_number == book + 1 && (0..=1).contains(&chapter_number)),
                    };
                    contiguous &= adjacent && release.is_some();
                    if contiguous { output.published_through = Some(spindle_core::models::StoryPlacement { book_number, chapter_number, scene_order: None, note: None }); }
                    previous_position = Some((book_number, chapter_number));
                    if release.is_some() { output.released_episodes += 1; }
                    else if preview.snapshot.word_count > 0 { output.draft_backlog += 1; }
                    if release.is_none() && preview.blocking_issues.is_empty() { output.ready_backlog += 1; }
                    if input.book_number.is_some_and(|book| book != book_number) { continue; }
                    output.episodes.push(EpisodeStatus { book_number, chapter_number, title: preview.snapshot.title,
                        word_count: preview.snapshot.word_count, ready: preview.blocking_issues.is_empty(), blocking_issues: preview.blocking_issues,
                        latest_release_id: release.as_ref().map(|r| r.id.clone()), release_revision: release.as_ref().map(|r| r.revision),
                        changed_since_release: release.is_some_and(|r| r.source_hash != preview.source_hash),
                    });
                }
                let offset = input.offset.unwrap_or(0);
                output.next_offset = offset.checked_add(limit).filter(|next| *next < output.episodes.len());
                output.episodes = output.episodes.into_iter().skip(offset).take(limit).collect();
                tx.commit()?;
                Ok(output)
            })())
        }).await?
    }

    pub async fn get_model_usage(
        &self,
        input: spindle_core::models::GetModelUsageInput,
    ) -> Result<spindle_core::models::GetModelUsageOutput> {
        use spindle_core::models::GetModelUsageOutput;
        if let Some(project_id) = &input.project_id {
            self.repository().get_project(project_id).await?;
        }
        let limit = input.limit.unwrap_or(50);
        anyhow::ensure!(
            (1..=200).contains(&limit),
            "limit must be between 1 and 200"
        );
        self.repository().pool().read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT payload, scene_id, run_id, prompt_template_id, prompt_version, context_packet_hash, temperature, top_p, max_tokens
                 FROM model_call
                 WHERE (?1 IS NULL OR project_id = ?1)
                   AND (?2 IS NULL OR run_id = ?2)
                   AND (?3 IS NULL OR scene_id = ?3)
                   AND (?4 IS NULL OR prompt_template_id = ?4)
                 ORDER BY recorded_at DESC, id DESC LIMIT ?5",
            )?;
            let calls = stmt
                .query_map(
                    rusqlite::params![
                        input.project_id,
                        input.run_id,
                        input.scene_id,
                        input.prompt_template_id,
                        limit as i64
                    ],
                    |row| {
                        let mut record: ModelCallRecord = super::row::json(row, 0)?;
                        if record.scene_id.is_none() {
                            record.scene_id = row.get(1)?;
                        }
                        if record.run_id.is_none() {
                            record.run_id = row.get(2)?;
                        }
                        if record.prompt_template_id.is_none() {
                            record.prompt_template_id = row.get(3)?;
                        }
                        if record.prompt_version.is_none() {
                            record.prompt_version = row.get(4)?;
                        }
                        if record.context_packet_hash.is_none() {
                            record.context_packet_hash = row.get(5)?;
                        }
                        if record.temperature.is_none() {
                            record.temperature = row.get(6)?;
                        }
                        if record.top_p.is_none() {
                            record.top_p = row.get(7)?;
                        }
                        if record.max_tokens.is_none() {
                            record.max_tokens = row.get(8)?;
                        }
                        Ok(record)
                    },
                )?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let (total_calls, calls_with_unknown_tokens, known_input_tokens, known_output_tokens, elapsed_ms) = conn.query_row(
                "SELECT count(*), coalesce(sum(json_extract(payload, '$.usage.input_tokens') IS NULL OR json_extract(payload, '$.usage.output_tokens') IS NULL), 0),
                 coalesce(sum(json_extract(payload, '$.usage.input_tokens')), 0), coalesce(sum(json_extract(payload, '$.usage.output_tokens')), 0),
                 coalesce(sum(json_extract(payload, '$.elapsed_ms')), 0)
                 FROM model_call
                 WHERE (?1 IS NULL OR project_id = ?1)
                   AND (?2 IS NULL OR run_id = ?2)
                   AND (?3 IS NULL OR scene_id = ?3)
                   AND (?4 IS NULL OR prompt_template_id = ?4)",
                rusqlite::params![
                    input.project_id,
                    input.run_id,
                    input.scene_id,
                    input.prompt_template_id
                ],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?)),
            )?;
            let unattributed_calls = conn.query_row("SELECT count(*) FROM model_call WHERE project_id IS NULL", [], |row| row.get(0))?;
            Ok(GetModelUsageOutput { calls, total_calls, calls_with_unknown_tokens, known_input_tokens, known_output_tokens, elapsed_ms, unattributed_calls })
        }).await
    }

    /// Fresh layered chapter summaries before the cursor, if the project has
    /// been rebuilt. Returns `None` so callers fall back to the legacy
    /// chapter_summary/recency path without changing the rendered shape.
    async fn layered_story_so_far_books(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
        scene_order: i32,
    ) -> Result<Option<BTreeMap<i32, Vec<(i32, String)>>>> {
        use spindle_core::memory::{
            MemoryLayerV1, MemoryPositionV1, MemoryVisibilityPolicyV1, select_layered_memory,
        };
        let summaries = self
            .repository()
            .list_layered_memory(project_id, branch_id)
            .await?;
        // This consumer renders chapter-level STORY SO FAR entries. Filter to
        // chapter candidates before selection so a completed earlier book is
        // not selected as a Book parent and then discarded with its children.
        let chapters: Vec<_> = summaries
            .into_iter()
            .filter(|summary| summary.layer == MemoryLayerV1::Chapter)
            .collect();
        if chapters.is_empty() {
            return Ok(None);
        }
        let cursor = MemoryPositionV1::new(book_number, chapter_number, scene_order);
        let selection =
            select_layered_memory(&chapters, &cursor, &MemoryVisibilityPolicyV1::default());
        let mut books: BTreeMap<i32, Vec<(i32, String)>> = BTreeMap::new();
        for summary in selection.items.into_iter() {
            books
                .entry(summary.coverage.start.book_number)
                .or_default()
                .push((summary.coverage.start.chapter_number, summary.text));
        }
        if books.is_empty() {
            return Ok(None);
        }
        for parts in books.values_mut() {
            parts.sort_by_key(|(chapter, _)| *chapter);
        }
        Ok(Some(books))
    }

    pub(crate) async fn story_so_far(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
        scene_order: i32,
    ) -> Result<String> {
        let repo = self.repository();
        let books = match self
            .layered_story_so_far_books(
                project_id,
                branch_id,
                book_number,
                chapter_number,
                scene_order,
            )
            .await?
        {
            Some(books) => books,
            None => {
                let mut books: BTreeMap<i32, Vec<(i32, String)>> = BTreeMap::new();
                for summary in repo
                    .list_chapter_summaries_by_project_and_branch(project_id, branch_id)
                    .await?
                {
                    if (summary.book_number, summary.chapter_number) < (book_number, chapter_number)
                    {
                        books
                            .entry(summary.book_number)
                            .or_default()
                            .push((summary.chapter_number, summary.summary));
                    }
                }
                for parts in books.values_mut() {
                    parts.sort_by_key(|(chapter, _)| *chapter);
                }
                books
            }
        };
        let cursor = crate::format::story_index(book_number, chapter_number, scene_order);
        let promises = repo
            .list_narrative_promises_by_project_and_branch(project_id, branch_id)
            .await?
            .into_iter()
            .filter(|p| p.archived_at.is_none())
            .filter_map(|mut p| {
                p.status = p.status_at(cursor)?.to_string();
                Some(p)
            })
            .collect::<Vec<_>>();
        let conflicts = repo
            .list_conflicts_by_project_and_branch(project_id, branch_id)
            .await?
            .into_iter()
            .filter(|c| c.archived_at.is_none())
            .collect::<Vec<_>>();
        let plots = repo
            .list_plot_lines_by_project_and_branch(project_id, branch_id)
            .await?
            .into_iter()
            .filter(|p| p.archived_at.is_none())
            .collect::<Vec<_>>();
        let threads = crate::format::build_open_threads(&promises, &conflicts, &plots, cursor);
        Ok(crate::format::render_story_so_far(&books, &threads))
    }
}

fn editorial_branch(
    conn: &rusqlite::Connection,
    project_id: &str,
    requested: Option<&str>,
) -> Result<String> {
    let branch: String = match requested {
        Some(branch) => branch.into(),
        None => conn.query_row(
            "SELECT active_branch_id FROM project WHERE id = ?1",
            [project_id],
            |r| r.get(0),
        )?,
    };
    let belongs: bool = conn.query_row(
        "SELECT EXISTS(SELECT 1 FROM bible_branch WHERE id = ?1 AND project_id = ?2)",
        rusqlite::params![branch, project_id],
        |r| r.get(0),
    )?;
    anyhow::ensure!(belongs, "editorial branch does not belong to project");
    Ok(branch)
}

fn editorial_items(
    conn: &rusqlite::Connection,
    project: &str,
    branch: &str,
) -> Result<Vec<EditorialItem>> {
    // ponytail: JSON queue scan; index status/cursor only if a measured queue outgrows this.
    let mut stmt = conn.prepare(
        "SELECT id, payload FROM editorial_item WHERE project_id = ?1 AND branch_id = ?2 ORDER BY id",
    )?;
    let rows = stmt
        .query_map(rusqlite::params![project, branch], |row| {
            Ok((
                row.get::<_, String>(0)?,
                super::row::json::<EditorialItem>(row, 1)?,
            ))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    Ok(rows
        .into_iter()
        .filter_map(|(id, item)| {
            (id == item.id
                && project == item.project_id
                && branch == item.branch_id
                && item.book_number > 0
                && item.chapter_number >= 0)
                .then_some(item)
        })
        .collect())
}

fn editorial_chapter_markdown(
    tx: &rusqlite::Transaction<'_>,
    item: &EditorialItem,
) -> Result<String> {
    use super::json_records::StoredPlannedScene;
    use super::repository::resolve_branch_lineage_in_conn;
    use std::fmt::Write;

    let EditorialItem {
        project_id,
        branch_id,
        book_number,
        chapter_number,
        ..
    } = item;
    let mut stmt = tx.prepare_cached(
        "SELECT scene_order, full_text FROM scene
         WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4",
    )?;
    let mut scenes = stmt
        .query_map(
            rusqlite::params![project_id, branch_id, book_number, chapter_number],
            |row| Ok((row.get::<_, i32>(0)?, row.get::<_, String>(1)?)),
        )?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;

    let lineage = resolve_branch_lineage_in_conn(tx, Some(project_id), branch_id)?;
    let mut plan = tx.prepare_cached(
        "SELECT scenes FROM chapter_plan
         WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4",
    )?;
    for branch in lineage {
        let planned = plan
            .query_row(
                rusqlite::params![project_id, branch, book_number, chapter_number],
                |row| super::row::json::<Vec<StoredPlannedScene>>(row, 0),
            )
            .optional()?;
        if let Some(planned) = planned {
            // The closest plan replaces the ancestor's whole scene spine.
            for scene in planned {
                scenes.entry(scene.scene_order).or_default();
            }
            break;
        }
    }

    let mut markdown = format!("## Chapter {chapter_number}\n\n");
    for (order, text) in scenes {
        writeln!(markdown, "### Scene {chapter_number}.{order}\n")?;
        if text.trim().is_empty() {
            writeln!(
                markdown,
                "[Scene {chapter_number}.{order} not yet drafted]\n"
            )?;
        } else {
            writeln!(markdown, "{text}\n")?;
        }
    }
    Ok(markdown)
}

const READER_REACTION_ITEM_PREFIX: &str = "editorial_item:reader_reaction:";

fn is_reader_reaction(item: &EditorialItem) -> bool {
    item.reader_observation.is_some() || item.id.starts_with(READER_REACTION_ITEM_PREFIX)
}

fn editorial_observation_locator(
    observation: &spindle_core::models::ReaderObservation,
) -> Option<EditorialReaderObservation> {
    let anchor = observation.evidence.as_ref()?;
    Some(EditorialReaderObservation {
        kind: observation.kind,
        scene_order: observation.scene_order?,
        evidence: EditorialSceneEvidence {
            scene_id: anchor.scene_id.clone(),
            text_sha256: anchor.text_sha256.clone(),
            start_byte: anchor.start_byte,
            end_byte: anchor.end_byte,
        },
    })
}

fn stage_reader_concerns(
    conn: &rusqlite::Connection,
    memory: &ReaderMemoryRecord,
    scene_ids: &[String],
) -> Result<()> {
    let item = |id, severity, description, scene_ids, reader_observation| EditorialItem {
        id,
        project_id: memory.project_id.clone(),
        branch_id: memory.branch_id.clone(),
        book_number: memory.book_number,
        chapter_number: memory.chapter_number,
        source_hash: memory.source_hash.clone(),
        reader_memory_id: memory.id.clone(),
        scene_ids,
        severity,
        description,
        status: EditorialStatus::Open,
        revision: 0,
        decisions: vec![],
        reader_observation,
    };
    for concern in memory
        .outcome
        .concerns
        .iter()
        .filter(|c| !c.description.trim().is_empty())
        .take(20)
    {
        let description = editorial_description(&concern.description).to_string();
        let basis = (
            &memory.project_id,
            &memory.branch_id,
            memory.book_number,
            memory.chapter_number,
            &memory.source_hash,
            &description,
        );
        let key = format!("{:x}", sha2::Sha256::digest(serde_json::to_vec(&basis)?));
        insert_editorial_item(
            conn,
            &key,
            item(
                format!("editorial_item:{}", ulid::Ulid::new()),
                concern.severity.clone(),
                description,
                scene_ids.to_vec(),
                None,
            ),
        )?;
    }
    for observation in memory
        .outcome
        .reactions
        .iter()
        .flat_map(|reactions| &reactions.observations)
    {
        let Some(locator) = editorial_observation_locator(observation) else {
            continue;
        };
        let description = editorial_description(&observation.description).to_string();
        let key = format!(
            "{:x}",
            sha2::Sha256::digest(serde_json::to_vec(&(
                "reader-reaction-v1",
                &memory.id,
                &locator,
                &description,
            ))?)
        );
        insert_editorial_item(
            conn,
            &key,
            item(
                format!("{READER_REACTION_ITEM_PREFIX}{}", ulid::Ulid::new()),
                "info".into(),
                description,
                vec![locator.evidence.scene_id.clone()],
                Some(locator),
            ),
        )?;
    }
    Ok(())
}

fn editorial_description(text: &str) -> &str {
    crate::format::truncate_to_bytes(text.trim(), 2000)
}

fn insert_editorial_item(
    conn: &rusqlite::Connection,
    key: &str,
    item: EditorialItem,
) -> Result<()> {
    conn.execute(
        "INSERT INTO editorial_item (id, project_id, branch_id, dedupe_key, payload) VALUES (?1, ?2, ?3, ?4, ?5) ON CONFLICT(dedupe_key) DO NOTHING",
        rusqlite::params![item.id, item.project_id, item.branch_id, key, serde_json::to_string(&item)?],
    )?;
    Ok(())
}

fn serial_rating_rank(rating: &str) -> u8 {
    match rating.trim().to_ascii_lowercase().as_str() {
        "general" => 0,
        "teen" => 1,
        "mature" => 2,
        _ => 3,
    }
}

const READER_RATINGS: [&str; 4] = ["general", "teen", "mature", "explicit"];
const READER_ROUTES: [&str; 2] = ["reader_sim", "review"];

fn reader_model_signature(svc: &SqliteSpindleService) -> Result<String> {
    let router = svc.repository().model_router();
    let bindings: Vec<_> = router
        .list_route_bindings()?
        .into_iter()
        .filter(|binding| READER_ROUTES.contains(&binding.route.route_name.as_str()))
        .map(|binding| (binding.rating, binding.route))
        .collect();
    let mut effective = Vec::new();
    for route in READER_ROUTES {
        for rating in READER_RATINGS {
            effective.push((
                route,
                rating,
                router.resolved_route_identity(route, Some(rating))?,
                router.route_clears_rating(route, rating)?,
            ));
        }
    }
    Ok(format!(
        "{:x}",
        sha2::Sha256::digest(serde_json::to_vec(&(bindings, effective))?)
    ))
}

// Legacy reader caches have no schema constraint on the position or SQLite
// storage class. Only positions the public reader can represent can bound a
// digest walk or supply a fallback. A zero chapter is a valid prologue.
const READER_CACHE_CURSOR: &str = "typeof(book_number) = 'integer'
    AND book_number BETWEEN 1 AND 2147483647
    AND typeof(chapter_number) = 'integer'
    AND chapter_number BETWEEN 0 AND 2147483647
    AND typeof(id) = 'text' AND typeof(payload) = 'text'";

struct ReaderSource {
    branch_id: String,
    scenes: Vec<super::records::Scene>,
    audience: ReaderAudience,
    coverage: ReaderChapterCoverage,
    hashes: BTreeMap<(i32, i32), String>,
    readings: BTreeMap<(i32, i32), ReaderMemoryRecord>,
    full_readings: BTreeSet<(i32, i32)>,
    verified_editorial_observations: BTreeMap<(i32, i32), Vec<usize>>,
    prior: Option<ReaderMemoryRecord>,
    stale_records: usize,
    rating: String,
}

impl ReaderSource {
    fn current_editorial_observation(
        &self,
        item: &EditorialItem,
    ) -> Option<(
        &ReaderMemoryRecord,
        &spindle_core::models::ReaderObservation,
    )> {
        let position = (item.book_number, item.chapter_number);
        let locator = item.reader_observation.as_ref()?;
        let record = self.readings.get(&position).filter(|record| {
            record.id == item.reader_memory_id && record.source_hash == item.source_hash
        })?;
        let observations = &record.outcome.reactions.as_ref()?.observations;
        self.verified_editorial_observations
            .get(&position)?
            .iter()
            .filter_map(|&index| observations.get(index))
            .find(|observation| {
                editorial_description(&observation.description) == item.description
                    && editorial_observation_locator(observation).as_ref() == Some(locator)
            })
            .map(|observation| (record, observation))
    }
}

fn editorial_source(
    conn: &rusqlite::Connection,
    item: &EditorialItem,
    model_signature: &str,
) -> Result<ReaderSource> {
    resolve_reader_source(
        conn,
        &ReadEpisodeInput {
            project_id: item.project_id.clone(),
            branch_id: Some(item.branch_id.clone()),
            book_number: item.book_number,
            chapter_number: item.chapter_number,
            force: false,
        },
        model_signature,
        true,
    )
}

fn reader_source(
    conn: &rusqlite::Connection,
    input: &ReadEpisodeInput,
    model_signature: &str,
) -> Result<ReaderSource> {
    resolve_reader_source(conn, input, model_signature, false)
}

fn resolve_reader_source(
    conn: &rusqlite::Connection,
    input: &ReadEpisodeInput,
    model_signature: &str,
    verify_observations: bool,
) -> Result<ReaderSource> {
    use super::records::{PROJECT_COLUMNS, Project};
    use super::repository::load_manuscript;

    anyhow::ensure!(
        input.book_number > 0 && input.chapter_number >= 0,
        "invalid reader cursor"
    );
    let target = (input.book_number, input.chapter_number);
    let project = conn.query_row(
        &format!("SELECT {PROJECT_COLUMNS} FROM project WHERE id = ?1"),
        [&input.project_id],
        |r| Project::try_from(r),
    )?;
    let manuscript = load_manuscript(
        conn,
        &input.project_id,
        None,
        None,
        None,
        Some(
            input
                .branch_id
                .as_deref()
                .or(project.active_branch_id.as_deref())
                .context("project has no active branch")?,
        ),
        Some(target),
    )?;
    let min_words = manuscript
        .min_scene_word_count
        .and_then(|words| usize::try_from(words).ok())
        .filter(|&words| words > 0)
        .unwrap_or(super::service::DEFAULT_MIN_SCENE_WORD_COUNT);
    let audience = ReaderAudience::new(
        project.genre,
        project.project_type,
        project.reader_contract.promise,
    );
    let mut source = ReaderSource {
        branch_id: manuscript.branch_id,
        scenes: Vec::new(),
        audience,
        coverage: ReaderChapterCoverage::default(),
        hashes: BTreeMap::new(),
        readings: BTreeMap::new(),
        full_readings: BTreeSet::new(),
        verified_editorial_observations: BTreeMap::new(),
        prior: None,
        stale_records: 0,
        rating: "general".into(),
    };

    let records = reader_memory_rows(conn, input, &source.branch_id)?;
    let mut hash = sha2::Sha256::new();
    // A v3 receipt may reflect author-only context. The v4 fingerprint
    // binds the audience portion to the exact context sent to the model.
    hash.update(serde_json::to_vec(&(
        "reader-memory-v4",
        &input.project_id,
        &source.branch_id,
        &source.audience,
        min_words,
        model_signature,
    ))?);
    let mut accepted: Option<ReaderMemoryRecord> = None;
    for (book_number, book) in manuscript.books {
        for (chapter_number, chapter) in book.chapters {
            let position = (book_number, chapter_number);
            let coverage =
                reader_chapter_coverage(&chapter.planned_slots, &chapter.scenes, min_words);
            let planned_ratings: BTreeMap<_, _> = chapter
                .plan
                .iter()
                .flat_map(|plan| &plan.scenes)
                .map(|scene| {
                    (
                        scene.scene_order,
                        scene
                            .content_rating
                            .as_ref()
                            .map(spindle_core::models::ContentRating::as_str),
                    )
                })
                .collect();
            let minimum_rating = chapter
                .scenes
                .iter()
                .map(|scene| serial_rating_rank(&scene.content_rating))
                .chain(
                    planned_ratings
                        .values()
                        .flatten()
                        .map(|rating| serial_rating_rank(rating)),
                )
                .chain(
                    accepted
                        .as_ref()
                        .map(|record| serial_rating_rank(&record.rating)),
                )
                .max()
                .unwrap_or(0);

            // Hash the prose, its revision, and only the outline fields that
            // govern reader coverage and dispatch. Authors' plans never go
            // into the prompt.
            hash.update(serde_json::to_vec(&(
                position,
                &coverage,
                &planned_ratings,
            ))?);
            for scene in &chapter.scenes {
                hash.update(serde_json::to_vec(&(
                    &scene.id,
                    scene.scene_order,
                    &scene.full_text,
                    &scene.content_rating,
                    scene.updated_at,
                ))?);
            }
            let source_hash = format!("{:x}", hash.clone().finalize());
            source.hashes.insert(position, source_hash.clone());
            let chapter_scenes = if position == target {
                source.prior = accepted.clone();
                source.rating = READER_RATINGS[minimum_rating as usize].into();
                source.coverage = coverage.clone();
                source.scenes = chapter.scenes;
                &source.scenes
            } else {
                &chapter.scenes
            };

            let Some((id, payload)) = records.get(&position) else {
                continue;
            };
            let Ok(record) = serde_json::from_str::<ReaderMemoryRecord>(payload) else {
                continue;
            };
            let expected_status = if coverage.is_complete() {
                "read"
            } else {
                "partial"
            };
            let label = record.rating.trim().to_ascii_lowercase();
            if record.id != *id
                || record.project_id != input.project_id
                || record.branch_id != source.branch_id
                || (record.book_number, record.chapter_number) != position
                || record.source_hash != source_hash
                || record.outcome.status != expected_status
                || !record
                    .outcome
                    .provenance
                    .as_ref()
                    .is_some_and(|provenance| {
                        READER_ROUTES.contains(&provenance.route.as_str())
                            && !provenance.agent_id.trim().is_empty()
                            && !provenance.model.trim().is_empty()
                    })
                || !matches!(
                    record.outcome.engagement.as_str(),
                    "high" | "steady" | "dipping"
                )
                || !matches!(label.as_str(), "general" | "teen" | "mature" | "explicit")
                || serial_rating_rank(&label) < minimum_rating
                || coverage.available_scenes == 0
            {
                continue;
            }
            let mut chapters_read = accepted
                .as_ref()
                .map(|prior| prior.chapters_read.clone())
                .unwrap_or_default();
            if expected_status == "read" {
                chapters_read.push(format!("{book_number}:{chapter_number}"));
            }
            if record.chapters_read != chapters_read {
                continue;
            }
            source.readings.insert(position, record.clone());
            if expected_status == "read" {
                if chapters_read.len() == source.hashes.len() {
                    source.full_readings.insert(position);
                    if verify_observations && let Some(reactions) = &record.outcome.reactions {
                        let verified = reactions
                            .observations
                            .iter()
                            .enumerate()
                            .filter_map(|(index, observation)| {
                                reader_passage_matches(chapter_scenes, observation).then_some(index)
                            })
                            .collect();
                        source
                            .verified_editorial_observations
                            .insert(position, verified);
                    }
                }
                // Descendants consume these exact accepted inputs. Merely
                // matching the earlier prose digest leaves modified notes or
                // questions undetected.
                hash.update(serde_json::to_vec(&(
                    &record.id,
                    &record.outcome.notes,
                    &record.open_questions,
                    &record.safe_open_questions,
                    &record.rating,
                ))?);
                accepted = Some(record);
            }
        }
    }
    source.stale_records = records
        .keys()
        .rev()
        .take_while(|position| {
            source.readings.get(position).is_none_or(|record| {
                record.outcome.status != "read" || (input.force && **position == target)
            })
        })
        .filter(|position| !source.readings.contains_key(position))
        .count();
    Ok(source)
}

fn reader_passage_matches(
    scenes: &[super::records::Scene],
    observation: &spindle_core::models::ReaderObservation,
) -> bool {
    let (Some(order), Some(anchor)) = (observation.scene_order, observation.evidence.as_ref())
    else {
        return false;
    };
    let mut matches = scenes.iter().filter(|scene| scene.scene_order == order);
    let Some(scene) = matches.next() else {
        return false;
    };
    if scene.id != anchor.scene_id
        || matches.next().is_some()
        || anchor.exact_quote.trim().is_empty()
        || scene.full_text.get(anchor.start_byte..anchor.end_byte)
            != Some(anchor.exact_quote.as_str())
        || format!("{:x}", sha2::Sha256::digest(scene.full_text.as_bytes())) != anchor.text_sha256
        || scene.full_text.find(&anchor.exact_quote) != Some(anchor.start_byte)
    {
        return false;
    }
    let first_char_bytes = anchor.exact_quote.chars().next().map_or(0, char::len_utf8);
    !scene.full_text[anchor.start_byte + first_char_bytes..].contains(&anchor.exact_quote)
}

fn reader_memory_rows(
    conn: &rusqlite::Connection,
    input: &ReadEpisodeInput,
    branch_id: &str,
) -> Result<BTreeMap<(i32, i32), (String, String)>> {
    let mut stmt = conn.prepare(&format!(
        "SELECT book_number, chapter_number, id, payload FROM reader_memory
         WHERE project_id = ?1 AND branch_id = ?2 AND {READER_CACHE_CURSOR}
           AND (book_number, chapter_number) <= (?3, ?4)
         ORDER BY book_number, chapter_number",
    ))?;
    Ok(stmt
        .query_map(
            rusqlite::params![
                input.project_id,
                branch_id,
                input.book_number,
                input.chapter_number
            ],
            |row| Ok(((row.get(0)?, row.get(1)?), (row.get(2)?, row.get(3)?))),
        )?
        .collect::<rusqlite::Result<_>>()?)
}

/// Audience context for both the model request and its reading fingerprint.
#[derive(serde::Serialize)]
pub(super) struct ReaderAudience {
    pub(super) promise: String,
    pub(super) lenses: Vec<&'static str>,
}

impl ReaderAudience {
    pub(super) fn new(genre: String, project_type: String, promise: String) -> Self {
        // Derive lenses from public cues so private style guidance cannot
        // introduce or suppress a reader expectation.
        let directive = spindle_core::style::StyleDirective {
            genre,
            project_type,
            promise,
            ..Default::default()
        };
        Self {
            lenses: directive.target_reader_questions(),
            promise: directive.promise,
        }
    }
}

fn reader_chapter_coverage(
    planned_slots: &[i32],
    scenes: &[super::records::Scene],
    min_words: usize,
) -> ReaderChapterCoverage {
    use super::service::scene_stub_reason;

    let mut slots: BTreeMap<_, _> = planned_slots.iter().map(|&order| (order, None)).collect();
    for scene in scenes {
        slots.insert(scene.scene_order, Some(&scene.full_text));
    }
    let mut coverage = ReaderChapterCoverage {
        scene_slots: slots.len(),
        ..Default::default()
    };
    for (scene_order, text) in slots {
        let kind = match text {
            None => ReaderSceneGapKind::Missing,
            Some(text) if text.trim().is_empty() => ReaderSceneGapKind::Empty,
            Some(text) => {
                if scene_stub_reason(text, 1).is_none() {
                    coverage.available_scenes += 1;
                }
                if scene_stub_reason(text, min_words).is_none() {
                    continue;
                }
                ReaderSceneGapKind::Unreadable
            }
        };
        coverage.gaps.push(ReaderSceneGap { scene_order, kind });
    }
    coverage
}

fn latest_episode_release(
    conn: &rusqlite::Connection,
    project_id: &str,
    book: i32,
    chapter: i32,
) -> Result<Option<EpisodeRelease>> {
    Ok(conn.query_row("SELECT payload FROM episode_release WHERE project_id = ?1 AND book_number = ?2 AND chapter_number = ?3 ORDER BY revision DESC LIMIT 1",
        rusqlite::params![project_id, book, chapter], |r| super::row::json(r, 0)).optional()?)
}

fn episode_preview(
    conn: &rusqlite::Connection,
    input: &PrepareEpisodeReleaseInput,
) -> Result<EpisodeReleasePreview> {
    use super::records::*;
    anyhow::ensure!(
        input.book_number > 0
            && (0..crate::format::CHAPTER_RADIX as i32).contains(&input.chapter_number),
        "invalid episode placement"
    );
    let project = conn.query_row(
        &format!("SELECT {PROJECT_COLUMNS} FROM project WHERE id = ?1"),
        [&input.project_id],
        |r| Project::try_from(r),
    )?;
    let branch_id = project
        .active_branch_id
        .context("project has no active branch")?;
    let chapter = conn.query_row(&format!("SELECT {CHAPTER_COLUMNS} FROM chapter WHERE project_id = ?1 AND book_number = ?2 AND chapter_number = ?3"),
        rusqlite::params![input.project_id, input.book_number, input.chapter_number], |r| Chapter::try_from(r))?;
    let scenes = {
        let mut stmt = conn.prepare(&format!("SELECT {SCENE_COLUMNS} FROM scene WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4 ORDER BY scene_order"))?;
        stmt.query_map(
            rusqlite::params![
                input.project_id,
                branch_id,
                input.book_number,
                input.chapter_number
            ],
            |r| Scene::try_from(r),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?
    };
    let planned: Option<Vec<StoredPlannedScene>> = conn.query_row("SELECT scenes FROM chapter_plan WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4",
        rusqlite::params![input.project_id, branch_id, input.book_number, input.chapter_number], |r| super::row::json(r, 0)).optional()?;
    let min_words = project
        .min_scene_word_count
        .and_then(|n| usize::try_from(n).ok())
        .filter(|n| *n > 0)
        .unwrap_or(super::service::DEFAULT_MIN_SCENE_WORD_COUNT);
    let mut blocking_issues = Vec::new();
    if scenes.is_empty() {
        blocking_issues.push("No drafted scenes".into());
    }
    if planned.as_ref().is_none_or(|p| p.is_empty()) {
        blocking_issues.push("No scene plan; plan the episode before releasing it".into());
    }
    let plan_orders = planned
        .iter()
        .flatten()
        .map(|s| s.scene_order)
        .collect::<Vec<_>>();
    let drafted_orders = scenes.iter().map(|s| s.scene_order).collect::<Vec<_>>();
    for order in super::service::missing_planned_slots(&plan_orders, &drafted_orders) {
        blocking_issues.push(format!("Scene {order} is not drafted"));
    }
    for scene in &scenes {
        if scene.chapter_id != chapter.id || scene.book_id != chapter.book_id {
            blocking_issues.push(format!(
                "Scene {} has an inconsistent chapter reference",
                scene.scene_order
            ));
        }
        if let Some(reason) = super::service::scene_stub_reason(&scene.full_text, min_words) {
            blocking_issues.push(format!("Scene {}: {reason}", scene.scene_order));
        }
    }
    let title = chapter
        .title
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_else(|| format!("Chapter {}", chapter.chapter_number));
    let snapshot = EpisodeSnapshot {
        project_id: input.project_id.clone(),
        branch_id,
        book_number: input.book_number,
        chapter_number: input.chapter_number,
        markdown: format!(
            "# {title}\n\n{}\n",
            scenes
                .iter()
                .map(|s| s.full_text.as_str())
                .collect::<Vec<_>>()
                .join("\n\n***\n\n")
        ),
        title,
        word_count: scenes
            .iter()
            .map(|s| s.full_text.split_whitespace().count())
            .sum(),
        scenes: scenes
            .iter()
            .map(|s| ReleasedScene {
                scene_id: s.id.clone(),
                scene_order: s.scene_order,
                text_sha256: format!("{:x}", sha2::Sha256::digest(s.full_text.as_bytes())),
                content_rating: s.content_rating.clone(),
                draft_origin: s.draft_origin.clone(),
            })
            .collect(),
    };
    let source_hash = format!("{:x}", sha2::Sha256::digest(serde_json::to_vec(&snapshot)?));
    let previous_release_id = latest_episode_release(
        conn,
        &input.project_id,
        input.book_number,
        input.chapter_number,
    )?
    .map(|r| r.id);
    Ok(EpisodeReleasePreview {
        snapshot,
        source_hash,
        blocking_issues,
        previous_release_id,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ai::{ModelRouter, reader_test_support::ReaderHttpFixture};
    use spindle_core::models::*;

    async fn service() -> (tempfile::TempDir, SqliteSpindleService, String) {
        let tmp = tempfile::tempdir().unwrap();
        let pool = super::super::SqlitePool::open(&tmp.path().join("serial.db"))
            .await
            .unwrap();
        let router = ModelRouter::local_only();
        ReaderHttpFixture::install(&router, tmp.path(), "reader_sim").await;
        let svc = SqliteSpindleService::new(super::super::Repository::with_model_router(
            pool,
            tmp.path().into(),
            router,
        ));
        let project = svc
            .create_project(CreateProjectInput {
                name: "Serial".into(),
                project_type: "webserial".into(),
                genre: "fantasy".into(),
                reader_contract: ReaderContract {
                    promise: "Choices have lasting consequences".into(),
                    style_notes: vec![],
                    boundaries: vec![],
                },
            })
            .await
            .unwrap();
        (tmp, svc, project.project_id)
    }

    async fn plan(svc: &SqliteSpindleService, project_id: &str, chapter: i32, orders: &[i32]) {
        svc.plan_chapter(PlanChapterInput {
            project_id: project_id.into(),
            book_number: 1,
            chapter_number: chapter,
            pov_character_id: None,
            synopsis: "A consequential choice".into(),
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
            scenes: orders
                .iter()
                .map(|order| PlanChapterSceneInput {
                    scene_order: *order,
                    purpose: "Make a choice".into(),
                    ..Default::default()
                })
                .collect(),
        })
        .await
        .unwrap();
    }

    async fn draft(
        svc: &SqliteSpindleService,
        project_id: &str,
        chapter: i32,
        order: i32,
        text: &str,
    ) {
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: project_id.into(),
            book_number: 1,
            chapter_number: chapter,
            scene_order: order,
            full_text: text.into(),
            summary: "A choice was made".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    }

    fn release_input(preview: &EpisodeReleasePreview) -> ReleaseEpisodeInput {
        ReleaseEpisodeInput {
            project_id: preview.snapshot.project_id.clone(),
            book_number: preview.snapshot.book_number,
            chapter_number: preview.snapshot.chapter_number,
            expected_source_hash: preview.source_hash.clone(),
            previous_release_id: preview.previous_release_id.clone(),
            note: None,
        }
    }

    #[tokio::test]
    async fn reader_sim_episode_reports_plan_gaps_and_omits_author_only_and_future_text() {
        let (_tmp, svc, project_id) = service().await;
        plan(&svc, &project_id, 1, &[1, 2]).await;
        plan(&svc, &project_id, 2, &[1]).await;
        draft(&svc, &project_id, 1, 1, "Mara examined the key on the table and returned it to the guard without saying what else she had found that morning.").await;
        draft(&svc, &project_id, 2, 1, "The clock struck twice before Zoë recognized the stranger in the library and closed the gate to keep him inside.").await;
        let log = svc
            .repository()
            .model_router()
            .install_dispatch_recorder()
            .unwrap();
        let input = ReadEpisodeInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            branch_id: None,
            force: false,
        };
        let first = svc.read_episode(input.clone()).await.unwrap();
        let value = serde_json::to_value(&first.memory).unwrap();
        assert_eq!(value["chapter_coverage"]["gaps"][0]["scene_order"], 2);
        assert_eq!(value["chapter_coverage"]["gaps"][0]["kind"], "missing");
        assert_eq!(first.outcome.status, "partial");
        {
            let records = log.lock().unwrap();
            let prompt = records
                .iter()
                .find_map(|record| match record {
                    crate::ai::DispatchRecord::Dispatch { prompt, .. } => Some(prompt),
                    _ => None,
                })
                .expect("available scene reached the reader");
            assert!(prompt.contains("Mara examined the key"));
            assert!(!prompt.contains("Make a choice"));
            assert!(!prompt.contains("A consequential choice"));
            assert!(!prompt.contains("Zoë"));
        }
        let next = svc
            .read_episode(ReadEpisodeInput {
                chapter_number: 2,
                ..input.clone()
            })
            .await
            .unwrap();
        assert_eq!(next.outcome.status, "read");
        assert!(next.memory.loaded_memory_id.is_none());
        assert_eq!(next.memory.unread_prior_chapters, ["1:1"]);
        let scanned = svc
            .prepare_book_review(spindle_core::book_review::PrepareBookReviewInput {
                project_id: project_id.clone(),
                book_number: 1,
                branch_id: None,
                page_size: None,
                continuation: None,
            })
            .await
            .unwrap();
        assert_eq!(scanned.coverage.model_read_chapters, 0);
        assert_eq!(scanned.coverage.unknown_reading_chapters, 2);
        plan(&svc, &project_id, 1, &[1]).await;
        let complete = svc.read_episode(input).await.unwrap();
        assert_eq!(complete.outcome.status, "read");
        assert!(!complete.memory.cached);
        assert_ne!(complete.memory.source_hash, first.memory.source_hash);
    }

    #[tokio::test]
    async fn reader_sim_episode_cache_and_book_review_follow_audience_and_prior_inputs() {
        use spindle_core::book_review::{
            BookReviewEntry, BookReviewReadingState, PrepareBookReviewInput,
        };

        let (_tmp, svc, project_id) = service().await;
        for chapter in 1..=2 {
            plan(&svc, &project_id, chapter, &[1]).await;
            draft(&svc, &project_id, chapter, 1, "Mara examined the brass key in the market and returned it to the guard without saying why the lock on the gate was broken.").await;
        }
        let input = ReadEpisodeInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            branch_id: None,
            force: false,
        };
        let first = svc.read_episode(input.clone()).await.unwrap();
        let next = ReadEpisodeInput {
            chapter_number: 2,
            ..input
        };
        let original = svc.read_episode(next.clone()).await.unwrap();
        let project_for_edit = project_id.clone();
        svc.repository().pool().write(move |conn| {
            conn.execute(
                "UPDATE chapter_plan SET synopsis = 'An author-only change' WHERE project_id = ?1 AND chapter_number = 2",
                [project_for_edit],
            )?;
            Ok(())
        }).await.unwrap();
        let unchanged = svc.read_episode(next.clone()).await.unwrap();
        assert!(unchanged.memory.cached);
        assert_eq!(unchanged.memory.source_hash, original.memory.source_hash);
        let first_id = first.memory.stored_memory_id.unwrap();
        let review = PrepareBookReviewInput {
            project_id: project_id.clone(),
            book_number: 1,
            branch_id: None,
            page_size: None,
            continuation: None,
        };
        let chapter_two = |report: spindle_core::book_review::PrepareBookReviewOutput| {
            report
                .entries
                .into_iter()
                .find_map(|entry| match entry {
                    BookReviewEntry::Chapter(chapter) if chapter.chapter_number == 2 => {
                        Some(chapter)
                    }
                    _ => None,
                })
                .expect("review includes chapter two")
        };
        let original_receipt = chapter_two(svc.prepare_book_review(review.clone()).await.unwrap());
        assert_eq!(
            original_receipt.reader_source_hash.as_deref(),
            Some(original.memory.source_hash.as_str())
        );
        svc.repository().pool().write(move |conn| {
            conn.execute(
                "UPDATE reader_memory SET payload=json_set(payload,'$.outcome.notes', 'New accepted reader notes') WHERE id=?1",
                [first_id],
            )?;
            Ok(())
        }).await.unwrap();
        let changed = svc.read_episode(next.clone()).await.unwrap();
        assert!(!changed.memory.cached);
        assert_ne!(changed.memory.source_hash, original.memory.source_hash);
        let fresh_receipt = chapter_two(svc.prepare_book_review(review.clone()).await.unwrap());
        assert_eq!(
            fresh_receipt.reader_source_hash.as_deref(),
            Some(changed.memory.source_hash.as_str())
        );

        let new_promise = "A sci-fi story about the cost of staying in orbit.";
        svc.update_entity(UpdateEntityInput {
            entity_type: "project".into(),
            entity_id: project_id,
            changes: serde_json::json!({"promise": new_promise}),
            allow_rename: None,
        })
        .await
        .unwrap();
        let stale_receipt = chapter_two(svc.prepare_book_review(review).await.unwrap());
        assert_eq!(stale_receipt.reading_state, BookReviewReadingState::Unknown);
        let dispatch = svc
            .repository()
            .model_router()
            .install_dispatch_recorder()
            .unwrap();
        let updated = svc.read_episode(next).await.unwrap();
        assert!(!updated.memory.cached);
        assert_eq!(updated.memory.unread_prior_chapters, ["1:1"]);
        assert_ne!(updated.memory.source_hash, changed.memory.source_hash);
        let calls = dispatch.lock().unwrap();
        assert!(calls.iter().any(|record| matches!(record,
            crate::ai::DispatchRecord::Dispatch { prompt, .. }
                if prompt.contains("Sci-fi grounding:") && prompt.contains(new_promise)
        )));
    }

    #[tokio::test]
    async fn reader_sim_episode_preserves_current_evidence_after_writer_only_edits() {
        use spindle_core::book_review::PrepareBookReviewInput;

        let (tmp, svc, project_id) = service().await;
        let reader = ReaderHttpFixture::start().await;
        let config = reader.write_config(tmp.path(), "reader_sim", "fixture-reader", &["general"]);
        svc.repository()
            .model_router()
            .configure(config.to_str())
            .unwrap();
        let text = "MOCK_READER_NOTES_ECHO. Mara kept the brass key because she wanted to ask her sister why the gate was locked before sunset.";
        for chapter in 1..=2 {
            plan(&svc, &project_id, chapter, &[1]).await;
            draft(&svc, &project_id, chapter, 1, text).await;
        }
        let first = svc
            .read_episode(ReadEpisodeInput {
                project_id: project_id.clone(),
                branch_id: None,
                book_number: 1,
                chapter_number: 1,
                force: false,
            })
            .await
            .unwrap();
        let input = ReadEpisodeInput {
            project_id: project_id.clone(),
            branch_id: None,
            book_number: 1,
            chapter_number: 2,
            force: false,
        };
        let current = svc.read_episode(input.clone()).await.unwrap();
        assert_eq!(current.outcome.status, "read");
        assert_eq!(
            current.memory.loaded_memory_id,
            first.memory.stored_memory_id
        );
        let private_note = "WRITER-ONLY: Marcel secretly carries the missing blue map.";
        let private_boundary = "Don't reveal the blue map before chapter three.";
        let private_rule = "Ground the sci-fi in operational constraints.";
        let private_voice = "The narrator must treat the stolen map like a grocery list.";
        svc.update_entity(UpdateEntityInput {
            entity_type: "project".into(),
            entity_id: project_id.clone(),
            changes: serde_json::json!({
                "style_notes": [private_note],
                "boundaries": [private_boundary],
            }),
            allow_rename: None,
        })
        .await
        .unwrap();
        svc.create_world_rule(CreateWorldRuleInput {
            project_id: project_id.clone(),
            rule_name: "View from the orbiting ship".into(),
            rule_type: "style".into(),
            description: private_rule.into(),
            scan_pattern: None,
            relevance_tags: vec![],
            established_in: None,
        })
        .await
        .unwrap();
        svc.set_narrator_voice(SetNarratorVoiceInput {
            project_id: project_id.clone(),
            narrator_voice: spindle_core::style::NarratorVoice {
                chapter_ending_style: Some("cliffhanger".into()),
                notes: vec![private_voice.into()],
                ..Default::default()
            },
        })
        .await
        .unwrap();
        let review = svc
            .prepare_book_review(PrepareBookReviewInput {
                project_id,
                branch_id: None,
                book_number: 1,
                page_size: None,
                continuation: None,
            })
            .await
            .unwrap();
        let cached = svc.read_episode(input.clone()).await.unwrap();
        assert!(
            cached.memory.cached,
            "writer-only edits invalidated the receipt"
        );
        assert_eq!(cached.memory.source_hash, current.memory.source_hash);
        assert_eq!(
            cached.memory.stored_memory_id,
            current.memory.stored_memory_id
        );
        assert_eq!(
            cached.memory.loaded_memory_id,
            current.memory.loaded_memory_id
        );
        assert_eq!(
            reader.requests().len(),
            2,
            "no model calls on cached read or review"
        );
        assert_eq!(review.coverage.model_read_chapters, 2);

        let refreshed = svc
            .read_episode(ReadEpisodeInput {
                force: true,
                ..input
            })
            .await
            .unwrap();
        assert_eq!(refreshed.outcome.status, "read");
        let requests = reader.requests();
        assert_eq!(requests.len(), 3);
        let prompt = requests[2]["messages"][1]["content"].as_str().unwrap();
        assert_eq!(requests[2]["messages"], requests[1]["messages"]);
        assert!(prompt.contains("Choices have lasting consequences"));
        assert!(prompt.contains("Serial pull:"));
        assert!(prompt.contains(&first.outcome.notes));
        for private in [
            private_note,
            private_boundary,
            private_rule,
            private_voice,
            "Sci-fi grounding:",
            "Hook ending:",
        ] {
            assert!(
                !prompt.contains(private),
                "writer-only input reached the reader: {private:?}"
            );
        }
    }

    #[tokio::test]
    async fn reader_sim_episode_rejects_v3_receipts_but_keeps_editorial_history() {
        use spindle_core::book_review::PrepareBookReviewInput;

        let (_tmp, svc, project_id) = service().await;
        let prose = "MOCK_READER_DIP. Mara took the key from the guard and promised to return it before the market closed and the clocks fell silent.";
        draft(&svc, &project_id, 1, 1, prose).await;
        let input = ReadEpisodeInput {
            project_id: project_id.clone(),
            branch_id: None,
            book_number: 1,
            chapter_number: 1,
            force: false,
        };
        let initial = svc.read_episode(input.clone()).await.unwrap();
        assert_eq!(initial.outcome.status, "read");
        let id = initial.memory.stored_memory_id.unwrap();
        let queue_input = GetEditorialQueueInput {
            project_id: project_id.clone(),
            branch_id: None,
            status: None,
            offset: None,
            limit: None,
            preview_item_id: None,
        };
        let editorial = svc.get_editorial_queue(queue_input.clone()).await.unwrap();
        let old_item = editorial.items[0].item.id.clone();
        let signature = reader_model_signature(&svc).unwrap();
        // Reconstruct the v3 receipt for this one-scene fixture using the
        // pre-upgrade fingerprint, with all other receipt fields valid.
        let source = svc
            .repository()
            .pool()
            .read({
                let input = input.clone();
                move |conn| {
                    let current = reader_source(conn, &input, &signature).unwrap();
                    let scene = &current.scenes[0];
                    let mut hash = sha2::Sha256::new();
                    hash.update(
                        serde_json::to_vec(&(
                            "reader-memory-v3",
                            &input.project_id,
                            &current.branch_id,
                            spindle_core::style::StyleDirective {
                                genre: "fantasy".into(),
                                project_type: "webserial".into(),
                                promise: "Choices have lasting consequences".into(),
                                ..Default::default()
                            },
                            super::super::service::DEFAULT_MIN_SCENE_WORD_COUNT,
                            signature,
                        ))
                        .unwrap(),
                    );
                    hash.update(
                        serde_json::to_vec(&(
                            (1, 1),
                            ReaderChapterCoverage {
                                scene_slots: 1,
                                available_scenes: 1,
                                gaps: vec![],
                            },
                            BTreeMap::<i32, Option<&str>>::new(),
                        ))
                        .unwrap(),
                    );
                    hash.update(
                        serde_json::to_vec(&(
                            &scene.id,
                            1,
                            &scene.full_text,
                            &scene.content_rating,
                            scene.updated_at,
                        ))
                        .unwrap(),
                    );
                    Ok(format!("{:x}", hash.finalize()))
                }
            })
            .await
            .unwrap();
        svc.repository()
            .pool()
            .write({
                let old_item = old_item.clone();
                move |conn| {
                    conn.execute(
                        "UPDATE reader_memory SET payload=json_set(payload,'$.source_hash',?2,'$.outcome.notes','Writer-only v3 feedback') WHERE id=?1",
                        rusqlite::params![id, source],
                    )?;
                    conn.execute(
                        "UPDATE editorial_item SET payload=json_set(payload,'$.source_hash',?2), dedupe_key='v3-fixture:'||id WHERE id=?1",
                        rusqlite::params![old_item, source],
                    )?;
                    Ok(())
                }
            })
            .await
            .unwrap();
        let report = svc
            .prepare_book_review(PrepareBookReviewInput {
                project_id,
                branch_id: None,
                book_number: 1,
                page_size: None,
                continuation: None,
            })
            .await
            .unwrap();
        let fresh = svc.read_episode(input).await.unwrap();
        assert_eq!(
            (report.coverage.model_read_chapters, fresh.memory.cached),
            (0, false),
            "v3 appeared as current book or episode evidence"
        );
        assert_eq!(report.coverage.unknown_reading_chapters, 1);
        assert_eq!(fresh.memory.stale_records_ignored, 1);
        assert_eq!(fresh.outcome.status, "read");
        assert_ne!(fresh.outcome.notes, "Writer-only v3 feedback");
        let editorial = svc.get_editorial_queue(queue_input).await.unwrap();
        assert!(
            editorial
                .items
                .iter()
                .any(|row| row.item.id == old_item && row.source_changed)
        );
    }

    #[tokio::test]
    async fn reader_sim_episode_invalidated_on_repointed_model() {
        let (tmp, svc, project_id) = service().await;
        draft(&svc, &project_id, 1, 1, "Mara examined the brass key in the market and returned it to the guard without saying why the lock on the gate was broken.").await;
        let fixture = ReaderHttpFixture::start().await;
        let configure = |model: &str| {
            let config = fixture.write_config(tmp.path(), "reader_sim", model, &["general"]);
            svc.configure_agents(ConfigureAgentsInput {
                config_path: Some(config.display().to_string()),
            })
            .unwrap();
        };
        let input = ReadEpisodeInput {
            project_id,
            book_number: 1,
            chapter_number: 1,
            branch_id: None,
            force: false,
        };
        configure("first-model");
        let first = svc.read_episode(input.clone()).await.unwrap();
        assert!(first.memory.stored_memory_id.is_some());
        assert!(svc.read_episode(input.clone()).await.unwrap().memory.cached);
        configure("second-model");
        let changed = svc.read_episode(input).await.unwrap();
        assert!(!changed.memory.cached);
        assert_ne!(first.memory.source_hash, changed.memory.source_hash);
    }

    #[tokio::test]
    async fn editorial_preview_combines_the_requested_branch_plan_and_persisted_scenes() {
        let (_tmp, svc, project_id) = service().await;
        let repo = svc.repository();
        let main = repo.get_active_branch(&project_id).await.unwrap().id;
        plan(&svc, &project_id, 1, &[1, 2, 3]).await;
        let child = repo
            .create_branch(&project_id, &main, "Alternate", "revision", None)
            .await
            .unwrap()
            .id;
        let main_text = "MOCK_READER_DIP. Mara took the key from the guard and promised to return it before the market closed.";
        let child_text =
            "MOCK_READER_DIP. Mara left the key with her brother, who knew which gate it opened.";
        draft(&svc, &project_id, 1, 1, main_text).await;
        repo.switch_active_branch(&project_id, &child)
            .await
            .unwrap();
        draft(&svc, &project_id, 1, 1, child_text).await;
        draft(&svc, &project_id, 1, 3, " \n\t ").await;
        let extra = "Her brother crossed the river and heard the bell for curfew.";
        draft(&svc, &project_id, 1, 4, extra).await;

        let mut inputs = Vec::new();
        for branch in [&main, &child] {
            let reading = svc
                .read_episode(ReadEpisodeInput {
                    project_id: project_id.clone(),
                    branch_id: Some(branch.clone()),
                    book_number: 1,
                    chapter_number: 1,
                    force: false,
                })
                .await
                .unwrap();
            let input = GetEditorialQueueInput {
                project_id: project_id.clone(),
                branch_id: Some(branch.clone()),
                status: None,
                offset: None,
                limit: None,
                preview_item_id: None,
            };
            let queue = svc.get_editorial_queue(input.clone()).await.unwrap();
            assert_eq!(queue.items.len(), 1);
            let row = &queue.items[0];
            assert!(!row.source_changed);
            assert!(row.chapter_preview.is_none());
            assert_eq!(
                row.current_source_hash.as_deref(),
                Some(reading.memory.source_hash.as_str())
            );
            inputs.push((
                GetEditorialQueueInput {
                    preview_item_id: Some(row.item.id.clone()),
                    ..input
                },
                row.current_source_hash.clone(),
            ));
        }
        let [(main_input, main_hash), (child_input, child_hash)] = inputs.try_into().unwrap();
        repo.switch_active_branch(&project_id, &main).await.unwrap();
        let inherited = svc.get_editorial_queue(child_input.clone()).await.unwrap();
        let row = inherited.items.into_iter().next().unwrap();
        assert_eq!(row.current_source_hash, child_hash);
        let markdown = row.chapter_preview.unwrap().markdown.unwrap();
        assert!(markdown.contains(child_text));
        assert!(
            markdown.contains("[Scene 1.2 not yet drafted]"),
            "{markdown}"
        );
        assert!(
            markdown.contains("[Scene 1.3 not yet drafted]"),
            "{markdown}"
        );
        assert!(markdown.contains(extra));
        assert!(!markdown.contains(main_text));
        assert_eq!(
            markdown
                .lines()
                .filter_map(|line| line.strip_prefix("### Scene "))
                .collect::<Vec<_>>(),
            ["1.1", "1.2", "1.3", "1.4"]
        );

        repo.switch_active_branch(&project_id, &child)
            .await
            .unwrap();
        plan(&svc, &project_id, 1, &[5, 1, 3]).await;
        let inverse = svc.get_editorial_queue(main_input).await.unwrap();
        let row = inverse.items.into_iter().next().unwrap();
        assert_eq!(row.current_source_hash, main_hash);
        let markdown = row.chapter_preview.unwrap().markdown.unwrap();
        assert!(markdown.contains(main_text));
        assert!(
            markdown.contains("[Scene 1.2 not yet drafted]"),
            "{markdown}"
        );
        assert!(!markdown.contains("Scene 1.5"), "{markdown}");
        assert!(!markdown.contains(child_text));

        repo.switch_active_branch(&project_id, &main).await.unwrap();
        let overridden = svc.get_editorial_queue(child_input).await.unwrap();
        let row = overridden.items.into_iter().next().unwrap();
        assert_ne!(
            row.current_source_hash, child_hash,
            "changing the effective scene spine invalidates its old coverage"
        );
        assert!(row.source_changed);
        let markdown = row.chapter_preview.unwrap().markdown.unwrap();
        assert!(
            markdown.contains("[Scene 1.5 not yet drafted]"),
            "{markdown}"
        );
        assert!(!markdown.contains("Scene 1.2"), "{markdown}");
        assert_eq!(
            markdown
                .lines()
                .filter_map(|line| line.strip_prefix("### Scene "))
                .collect::<Vec<_>>(),
            ["1.1", "1.3", "1.4", "1.5"]
        );
    }

    #[tokio::test]
    async fn editorial_decisions_require_reviewed_source_and_preserve_author_revision_intent() {
        let (_tmp, svc, project_id) = service().await;
        let text = "MOCK_READER_DIP. Mara went back to the market and bargained for the same key. Nobody remembered yesterday, and the gate was still locked when she returned.";
        draft(&svc, &project_id, 1, 1, text).await;
        let read_input = ReadEpisodeInput {
            project_id: project_id.clone(),
            branch_id: None,
            book_number: 1,
            chapter_number: 1,
            force: false,
        };
        let reading = svc.read_episode(read_input.clone()).await.unwrap();
        assert!(reading.memory.stored_memory_id.is_some());
        let queue_input = GetEditorialQueueInput {
            project_id: project_id.clone(),
            branch_id: None,
            status: None,
            offset: None,
            limit: None,
            preview_item_id: None,
        };
        let queue = svc.get_editorial_queue(queue_input.clone()).await.unwrap();
        assert_eq!(queue.total, 1);
        let view = &queue.items[0];
        assert!(!view.source_changed);
        assert_eq!(view.item.scene_ids.len(), 1);
        assert!(view.chapter_preview.is_none());
        let preview_input = GetEditorialQueueInput {
            branch_id: Some(view.item.branch_id.clone()),
            preview_item_id: Some(view.item.id.clone()),
            ..queue_input.clone()
        };
        let preview = svc
            .get_editorial_queue(preview_input.clone())
            .await
            .unwrap();
        assert_eq!(
            preview.items[0].current_source_hash,
            view.current_source_hash
        );
        assert!(
            preview.items[0]
                .chapter_preview
                .as_ref()
                .unwrap()
                .markdown
                .as_ref()
                .unwrap()
                .contains(text)
        );
        let decision = DecideEditorialItemInput {
            project_id: project_id.clone(),
            item_id: view.item.id.clone(),
            expected_revision: 0,
            reviewed_source_hash: view.current_source_hash.clone(),
            status: EditorialStatus::Accepted,
            note: "Make the failed bargain change Mara's next choice".into(),
        };
        let accepted = svc.decide_editorial_item(decision.clone()).await.unwrap();
        assert_eq!(accepted.status, EditorialStatus::Accepted);
        assert!(
            svc.decide_editorial_item(decision.clone()).await.is_err(),
            "stale decision cannot overwrite author intent"
        );
        assert_eq!(
            svc.editorial_threads(
                &project_id,
                &accepted.branch_id,
                (1, 1),
                Some(1),
                Some("general")
            )
            .await
            .unwrap()
            .len(),
            1
        );
        assert!(
            svc.editorial_threads(
                &project_id,
                &accepted.branch_id,
                (1, 0),
                Some(1),
                Some("general")
            )
            .await
            .unwrap()
            .is_empty(),
            "future editorial work stays out of historical drafting"
        );
        assert!(
            svc.editorial_threads(
                &project_id,
                &accepted.branch_id,
                (1, 2),
                Some(1),
                Some("general")
            )
            .await
            .unwrap()
            .is_empty(),
            "a chapter note must not become a direction for future chapters"
        );
        svc.read_episode(ReadEpisodeInput {
            force: true,
            ..read_input
        })
        .await
        .unwrap();
        assert_eq!(
            svc.get_editorial_queue(queue_input.clone())
                .await
                .unwrap()
                .total,
            1,
            "same concern is idempotent and keeps its decision"
        );
        draft(
            &svc,
            &project_id,
            1,
            1,
            &format!("The revision changes her choice. {text}"),
        )
        .await;
        let resolve = DecideEditorialItemInput {
            expected_revision: 1,
            status: EditorialStatus::Resolved,
            note: "The failed bargain now forces a costly choice".into(),
            ..decision
        };
        assert!(
            svc.decide_editorial_item(resolve.clone()).await.is_err(),
            "an old preview cannot approve newly changed prose"
        );
        let changed = svc
            .get_editorial_queue(preview_input.clone())
            .await
            .unwrap();
        assert!(changed.items[0].source_changed);
        assert!(
            changed.items[0]
                .chapter_preview
                .as_ref()
                .unwrap()
                .markdown
                .as_ref()
                .unwrap()
                .contains("The revision changes her choice.")
        );
        let resolved = svc
            .decide_editorial_item(DecideEditorialItemInput {
                reviewed_source_hash: changed.items[0].current_source_hash.clone(),
                ..resolve
            })
            .await
            .unwrap();
        assert_eq!(resolved.decisions.len(), 2);
        assert!(
            svc.editorial_threads(
                &project_id,
                &accepted.branch_id,
                (1, 1),
                Some(1),
                Some("general")
            )
            .await
            .unwrap()
            .is_empty()
        );
        assert_eq!(
            svc.get_editorial_queue(queue_input.clone())
                .await
                .unwrap()
                .total,
            0
        );
        assert_eq!(
            svc.get_editorial_queue(GetEditorialQueueInput {
                status: Some(EditorialStatus::Resolved),
                ..queue_input
            })
            .await
            .unwrap()
            .total,
            1
        );
        let scene = svc
            .repository()
            .get_scene(&accepted.scene_ids[0])
            .await
            .unwrap();
        assert!(
            scene.full_text.starts_with("The revision changes"),
            "editorial decisions never rewrite prose"
        );
        svc.repository()
            .pool()
            .write(move |conn| {
                conn.execute("DELETE FROM chapter WHERE id = ?1", [&scene.chapter_id])
            })
            .await
            .unwrap();
        let removed = svc
            .get_editorial_queue(GetEditorialQueueInput {
                status: Some(EditorialStatus::Resolved),
                ..preview_input
            })
            .await
            .unwrap();
        assert_eq!(removed.items[0].current_source_hash, None);
        assert_eq!(
            removed.items[0].chapter_preview.as_ref().unwrap().markdown,
            None
        );
        assert_eq!(removed.items[0].item.revision, resolved.revision);
    }

    #[tokio::test]
    async fn reader_memory_survives_restart_and_books_but_invalidates_retcons_and_contract_changes()
    {
        let (tmp, svc, project_id) = service().await;
        let text = "Mara wondered who had left the key. MOCK_READER_NOTES_ECHO. She waited by the gate until the guard returned with a letter from her brother.";
        draft(&svc, &project_id, 1, 1, text).await;
        let input = ReadEpisodeInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            branch_id: None,
            force: false,
        };
        let first = svc.read_episode(input.clone()).await.unwrap();
        assert_eq!(first.outcome.status, "read");
        assert!(first.memory.stored_memory_id.is_some());
        let pool = super::super::SqlitePool::open(&tmp.path().join("serial.db"))
            .await
            .unwrap();
        let router = ModelRouter::local_only();
        router
            .configure(tmp.path().join("inline-reader-fixture.toml").to_str())
            .unwrap();
        let reopened = SqliteSpindleService::new(super::super::Repository::with_model_router(
            pool,
            tmp.path().into(),
            router,
        ));
        let log = reopened
            .repository()
            .model_router()
            .install_dispatch_recorder()
            .unwrap();
        let cached = reopened.read_episode(input.clone()).await.unwrap();
        assert!(cached.memory.cached);
        assert_eq!(
            cached.memory.stored_memory_id,
            first.memory.stored_memory_id
        );
        assert!(
            log.lock().unwrap().is_empty(),
            "unchanged reading avoids another model call"
        );
        reopened
            .create_book(CreateBookInput {
                project_id: project_id.clone(),
                title: Some("Book two".into()),
            })
            .await
            .unwrap();
        reopened
            .create_chapter(CreateChapterInput {
                project_id: project_id.clone(),
                book_number: Some(2),
                book_id: None,
                chapter_number: Some(1),
                title: None,
            })
            .await
            .unwrap();
        reopened
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project_id.clone(),
                book_number: 2,
                chapter_number: 1,
                scene_order: 1,
                full_text: text.into(),
                summary: "Next book".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let next_input = ReadEpisodeInput {
            book_number: 2,
            ..input.clone()
        };
        let next = reopened.read_episode(next_input.clone()).await.unwrap();
        assert_eq!(next.memory.loaded_memory_id, first.memory.stored_memory_id);
        assert!(next.memory.unread_prior_chapters.is_empty());
        assert!(
            next.outcome
                .notes
                .contains(&first.outcome.notes.chars().take(40).collect::<String>())
        );
        let historical = reopened.read_episode(input).await.unwrap();
        assert_eq!(
            historical.outcome.notes, first.outcome.notes,
            "a historical read cannot load later-book memory"
        );
        draft(&reopened, &project_id, 1, 1, &format!("RETCON. {text}")).await;
        let revised = reopened.read_episode(next_input.clone()).await.unwrap();
        assert!(!revised.memory.cached);
        assert!(revised.memory.loaded_memory_id.is_none());
        assert_eq!(revised.memory.stale_records_ignored, 2);
        assert_eq!(revised.memory.unread_prior_chapters, vec!["1:1"]);
        reopened
            .update_entity(UpdateEntityInput {
                entity_type: "project".into(),
                entity_id: project_id.clone(),
                changes: serde_json::json!({"promise": "A comic story about mistaken loyalty"}),
                allow_rename: None,
            })
            .await
            .unwrap();
        let changed_contract = reopened.read_episode(next_input.clone()).await.unwrap();
        assert!(changed_contract.memory.loaded_memory_id.is_none());
        assert_eq!(changed_contract.memory.stale_records_ignored, 2);
        let main = reopened
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let fork = reopened
            .create_branch(CreateBranchInput {
                project_id: project_id.clone(),
                name: "Other reader".into(),
                branch_type: "draft".into(),
                description: None,
                parent_branch_id: Some(main.id),
            })
            .await
            .unwrap();
        let isolated = reopened
            .read_episode(ReadEpisodeInput {
                branch_id: Some(fork.branch_id),
                ..next_input
            })
            .await
            .unwrap();
        assert!(
            isolated.memory.loaded_memory_id.is_none()
                && isolated.memory.stored_memory_id.is_none()
        );
        assert_eq!(isolated.outcome.status, "skipped");
    }

    #[tokio::test]
    async fn episode_release_guards_gaps_stubs_stale_previews_and_preserves_corrections() {
        let (_tmp, svc, project_id) = service().await;
        let main = svc
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let input = PrepareEpisodeReleaseInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
        };
        let prose = "Mara left the key beside the sleeping guard and walked back into the rain. Tomorrow someone else would have to decide whether the gate should open.";
        plan(&svc, &project_id, 1, &[1, 2]).await;
        draft(&svc, &project_id, 1, 1, prose).await;
        let preview = svc.prepare_episode_release(input.clone()).await.unwrap();
        assert!(
            preview
                .blocking_issues
                .iter()
                .any(|issue| issue.contains("not drafted"))
        );
        assert!(svc.release_episode(release_input(&preview)).await.is_err());
        draft(&svc, &project_id, 1, 2, "placeholder").await;
        let preview = svc.prepare_episode_release(input.clone()).await.unwrap();
        assert!(
            preview
                .blocking_issues
                .iter()
                .any(|issue| issue.contains("placeholder"))
        );
        draft(&svc, &project_id, 1, 2, prose).await;
        let stale = svc.prepare_episode_release(input.clone()).await.unwrap();
        draft(&svc, &project_id, 1, 1, &format!("Changed. {prose}")).await;
        assert!(
            svc.release_episode(release_input(&stale))
                .await
                .unwrap_err()
                .to_string()
                .contains("changed since preview")
        );
        let preview = svc.prepare_episode_release(input.clone()).await.unwrap();
        let first = svc.release_episode(release_input(&preview)).await.unwrap();
        let retry = svc.release_episode(release_input(&preview)).await.unwrap();
        assert_eq!(first.id, retry.id);
        assert_eq!(first.revision, 1);
        draft(&svc, &project_id, 1, 1, &format!("CORRECTED. {prose}")).await;
        let preview = svc.prepare_episode_release(input.clone()).await.unwrap();
        let mut wrong_parent = release_input(&preview);
        wrong_parent.previous_release_id = None;
        assert!(svc.release_episode(wrong_parent).await.is_err());
        let second = svc.release_episode(release_input(&preview)).await.unwrap();
        assert_eq!(second.revision, 2);
        assert_eq!(
            second.previous_release_id.as_deref(),
            Some(first.id.as_str())
        );
        let original = svc
            .get_episode_release(GetEpisodeReleaseInput {
                release_id: first.id.clone(),
            })
            .await
            .unwrap();
        assert!(!original.snapshot.markdown.contains("CORRECTED"));
        assert_eq!(original.snapshot.markdown, first.snapshot.markdown);
        assert!(
            svc.repository()
                .pool()
                .write(|conn| conn.execute("UPDATE episode_release SET revision = 99", []))
                .await
                .is_err()
        );

        let branch = svc
            .create_branch(CreateBranchInput {
                project_id: project_id.clone(),
                name: "Alternative".into(),
                branch_type: "draft".into(),
                description: None,
                parent_branch_id: Some(main.id.clone()),
            })
            .await
            .unwrap();
        svc.switch_branch(SwitchBranchInput {
            project_id: project_id.clone(),
            branch_id: branch.branch_id,
        })
        .await
        .unwrap();
        let fork = svc.prepare_episode_release(input).await.unwrap();
        assert!(
            !fork.blocking_issues.is_empty(),
            "missing branch prose cannot borrow the main release"
        );
        svc.switch_branch(SwitchBranchInput {
            project_id: project_id.clone(),
            branch_id: main.id,
        })
        .await
        .unwrap();
        plan(&svc, &project_id, 2, &[1]).await;
        plan(&svc, &project_id, 3, &[1]).await;
        draft(&svc, &project_id, 3, 1, prose).await;
        let later = svc
            .prepare_episode_release(PrepareEpisodeReleaseInput {
                project_id: project_id.clone(),
                book_number: 1,
                chapter_number: 3,
            })
            .await
            .unwrap();
        svc.release_episode(release_input(&later)).await.unwrap();
        plan(&svc, &project_id, 4, &[1]).await;
        draft(&svc, &project_id, 4, 1, prose).await;
        let series = svc
            .get_series_status(GetSeriesStatusInput {
                project_id,
                book_number: None,
                offset: None,
                limit: Some(2),
            })
            .await
            .unwrap();
        assert_eq!(
            series.published_through.unwrap().chapter_number,
            1,
            "unreleased chapter 2 stops the cursor"
        );
        assert_eq!(
            (
                series.released_episodes,
                series.draft_backlog,
                series.ready_backlog
            ),
            (2, 1, 1)
        );
        assert_eq!(series.next_offset, Some(2));
    }

    #[tokio::test]
    async fn drafting_context_drops_stale_reader_questions_after_retcon() {
        let (_tmp, svc, project_id) = service().await;
        let location = svc
            .create_location(CreateLocationInput {
                project_id: project_id.clone(),
                name: "Relay dock".into(),
                kind: "station".into(),
                realm: None,
                summary: "Cold mooring ring.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();

        draft(
                &svc,
                &project_id,
                1,
                1,
                "Mara found the sabotaged relay. She wondered who had broken its lock. She sent a note to the guard at the upper gate.",
            )
            .await;
        let reading_input = ReadEpisodeInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            branch_id: None,
            force: false,
        };
        let reading = svc.read_episode(reading_input).await.unwrap();
        assert_eq!(reading.outcome.status, "read");
        let memory_id = reading.memory.stored_memory_id.unwrap();

        // The local reader adapter returns no questions. Simulate a question
        // in its response while preserving the genuine source hash.
        const QUESTION: &str = "Who sabotaged the relay lock?";
        svc.repository()
                .pool()
                .write(move |conn| {
                    let updated = conn.execute(
                        "UPDATE reader_memory SET payload = json_set(payload, '$.open_questions', json_array(?1)) WHERE id = ?2",
                        rusqlite::params![QUESTION, memory_id],
                    )?;
                    assert_eq!(updated, 1);
                    Ok(())
                })
                .await
                .unwrap();

        let context_input = GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![],
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        };
        let before = svc.get_scene_context(context_input.clone()).await.unwrap();
        assert!(
            before
                .novel
                .active_threads
                .iter()
                .any(|thread| { thread.kind == "reader_question" && thread.statement == QUESTION })
        );

        draft(
                &svc,
                &project_id,
                1,
                1,
                "Mara walked past the intact relay. The lock worked normally. No one had opened the outer gate that night.",
            )
            .await;
        let after = svc.get_scene_context(context_input).await.unwrap();
        assert!(
            !after
                .novel
                .active_threads
                .iter()
                .any(|thread| { thread.kind == "reader_question" && thread.statement == QUESTION }),
            "drafting context must discard reader questions tied to superseded prose",
        );
    }

    mod reader_questions;
}
