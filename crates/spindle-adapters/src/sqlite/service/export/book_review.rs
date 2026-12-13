use super::{SqliteSpindleService, manuscript_min_scene_words};
use crate::format::truncate_to_bytes;
use crate::sqlite::records::Scene;
use crate::sqlite::service::scene_stub_reason;
use anyhow::{Context, Result, ensure};
use serde::Serialize;
use sha2::{Digest, Sha256};
use spindle_core::book_review::*;
use spindle_core::drafting::{
    BookAdvisoryChapterV1, BookAdvisoryInputV1, BookAdvisoryKind, BookAdvisoryPacingPointV1,
    RepeatedDeviceV1, build_book_advisory_queue,
};
use std::collections::{BTreeMap, BTreeSet};

mod evidence;
use evidence::{
    ChapterReferences, LinkedEventEvidence, PacingEvidence, PromiseReview, PromiseScope,
    SceneReferences, opening_or_closing, review_promise,
};

const EXCERPT_BYTES: usize = 240;
const EVIDENCE_LIMIT: usize = 6;
const PAGE_ENTRY_BYTES: usize = 24_000;

impl SqliteSpindleService {
    /// Prepare author-facing evidence from one read-only SQLite snapshot.
    pub async fn prepare_book_review(
        &self,
        input: PrepareBookReviewInput,
    ) -> Result<PrepareBookReviewOutput> {
        ensure!(input.book_number > 0, "book number must be positive");
        let page_size = input.page_size.unwrap_or(DEFAULT_BOOK_REVIEW_PAGE_SIZE);
        ensure!(
            (1..=MAX_BOOK_REVIEW_PAGE_SIZE).contains(&page_size),
            "book review page size must be between 1 and {MAX_BOOK_REVIEW_PAGE_SIZE}"
        );

        let repo = &self.repository;
        let (manuscript, summaries, annotations, promises, promise_events, receipts) = repo
            .pool()
            .read_snapshot(async {
                let manuscript = repo
                    .manuscript_snapshot_on_branch(
                        &input.project_id,
                        Some(input.book_number),
                        None,
                        None,
                        input.branch_id.as_deref(),
                    )
                    .await?;
                let branch_id = &manuscript.branch_id;
                let book = manuscript
                    .books
                    .get(&input.book_number)
                    .filter(|book| book.id.is_some())
                    .context("book not found in project")?;
                let summaries = repo
                    .list_chapter_summaries_by_project_and_branch(&input.project_id, branch_id)
                    .await?
                    .into_iter()
                    .filter(|summary| {
                        summary.book_number == input.book_number
                            && summary.branch_id == *branch_id
                            && book.chapters.contains_key(&summary.chapter_number)
                    })
                    .map(|summary| (summary.chapter_number, summary))
                    .collect::<BTreeMap<_, _>>();
                let scene_ids: BTreeSet<_> = book
                    .chapters
                    .values()
                    .flat_map(|chapter| chapter.scenes.iter().map(|scene| &scene.id))
                    .collect();
                let annotations = repo
                    .list_scene_beat_annotations_by_project_and_branch(&input.project_id, branch_id)
                    .await?
                    .into_iter()
                    .filter(|annotation| scene_ids.contains(&annotation.scene_id))
                    .map(|annotation| (annotation.scene_id.clone(), annotation))
                    .collect::<BTreeMap<_, _>>();
                let mut promises = if book.chapters.is_empty() {
                    Vec::new()
                } else {
                    repo.list_narrative_promise_history_by_branch(&input.project_id, branch_id)
                        .await?
                };
                promises.retain(|scoped| {
                    let promise = &scoped.promise;
                    promise.archived_at.is_none()
                        && (promise.planted_at.book_number == input.book_number
                            || promise.planned_payoff.as_ref().is_some_and(|payoff| {
                                payoff.book_number == input.book_number
                                    && promise.planted_at.book_number < input.book_number
                            }))
                });
                promises.sort_by(|a, b| a.promise.id.cmp(&b.promise.id));
                let linked_events = promises
                    .iter()
                    .flat_map(|scoped| &scoped.promise.status_history)
                    .filter(|event| {
                        event.source_scene_id.is_some() || event.source_branch_id.is_some()
                    })
                    .cloned()
                    .collect();
                let promise_events = repo
                    .book_review_promise_event_sources(&input.project_id, branch_id, linked_events)
                    .await?;
                let receipts = match book.chapters.last_key_value() {
                    Some((&chapter_number, _)) => {
                        self.book_review_reader_receipts(
                            &input.project_id,
                            branch_id,
                            input.book_number,
                            chapter_number,
                        )
                        .await?
                    }
                    None => BTreeMap::new(),
                };
                Ok((
                    manuscript,
                    summaries,
                    annotations,
                    promises,
                    promise_events,
                    receipts,
                ))
            })
            .await?;

        let branch_id = manuscript.branch_id.clone();
        let min_scene_words = manuscript_min_scene_words(&manuscript);
        let promise_events = promise_events
            .into_iter()
            .map(|(id, text)| {
                (
                    id,
                    LinkedEventEvidence::from_prose(text.as_deref(), min_scene_words),
                )
            })
            .collect();
        let book = &manuscript.books[&input.book_number];
        let mut coverage = BookReviewCoverage::default();
        let mut entries = Vec::new();
        let mut chapters = Vec::new();
        let mut chapter_refs = ChapterReferences::new();
        let mut pacing = BTreeMap::new();
        let mut repetitions: BTreeMap<_, Vec<BookReviewEvidence>> = BTreeMap::new();
        let mut last_readable = None;
        let mut complete_chapters = BTreeSet::new();
        let mut scene_refs = SceneReferences::new();
        let mut source_chapters = Vec::new();

        for (&chapter_number, chapter) in &book.chapters {
            let summary = summaries.get(&chapter_number);
            let summary_state = match summary.filter(|summary| !summary.summary.trim().is_empty()) {
                None => BookReviewSummaryState::Missing,
                Some(summary)
                    if chapter
                        .scenes
                        .iter()
                        .any(|s| s.updated_at > summary.updated_at) =>
                {
                    BookReviewSummaryState::Stale
                }
                Some(_) => BookReviewSummaryState::Unverified,
            };
            let receipt = receipts.get(&chapter_number);
            let chapter_annotations = chapter
                .scenes
                .iter()
                .filter_map(|scene| {
                    let annotation = annotations.get(&scene.id)?;
                    // The replayable annotation row can stay the same after
                    // a physical rewrite invalidates its current measurement.
                    Some((annotation, annotation.current_intensity(scene)))
                })
                .collect::<Vec<_>>();
            let source_hash = source_hash(&(
                &input.project_id,
                &branch_id,
                input.book_number,
                chapter_number,
                chapter,
                summary,
                &chapter_annotations,
                receipt,
            ))?;
            let mut chapter_ref = location(
                BookReviewEvidenceRole::Chapter,
                input.book_number,
                chapter_number,
                &source_hash,
            );
            chapter_ref.chapter_id = chapter.id.clone();
            chapter_ref.record_id = summary
                .map(|summary| summary.id.clone())
                .or_else(|| chapter.plan.as_ref().map(|plan| plan.id.clone()));

            let mut slots: BTreeMap<_, _> = chapter
                .planned_slots
                .iter()
                .map(|&order| (order, (true, None)))
                .collect();
            for scene in &chapter.scenes {
                slots.entry(scene.scene_order).or_default().1 = Some(scene);
            }
            coverage.planned_slots += slots.values().filter(|(planned, _)| *planned).count();
            let mut scene_entries = Vec::new();
            let mut readable_scene_ids = Vec::new();
            let mut measured = PacingEvidence::default();
            let mut no_prose = true;
            let mut complete_spine = !slots.is_empty();
            let mut chapter_last_readable = None;
            let first_slot = slots.first_key_value().map(|(&order, _)| order);
            let last_slot = slots.last_key_value().map(|(&order, _)| order);
            for (scene_order, (planned, scene)) in slots {
                let mut row = BookReviewScene {
                    chapter_number,
                    scene_order,
                    planned,
                    state: BookReviewSceneState::Missing,
                    scene_id: None,
                    text_sha256: None,
                    content_rating: None,
                    excerpt: None,
                    word_count: 0,
                    reason: None,
                };
                if let Some(scene) = scene {
                    fill_scene(&mut row, scene, min_scene_words);
                    let mut reference = location(
                        BookReviewEvidenceRole::Chapter,
                        input.book_number,
                        chapter_number,
                        &source_hash,
                    );
                    reference.chapter_id = chapter.id.clone();
                    reference.scene_order = Some(scene_order);
                    reference.scene_id = row.scene_id.clone();
                    reference.text_sha256 = row.text_sha256.clone();
                    if row.state == BookReviewSceneState::Readable {
                        chapter_last_readable = Some(scene_order);
                        readable_scene_ids.push(scene.id.clone());
                        for (edge, bound) in [
                            (BookReviewEvidenceRole::Opening, first_slot),
                            (BookReviewEvidenceRole::Closing, last_slot),
                        ] {
                            if Some(scene_order) == bound
                                && let Some((key, occurrence)) =
                                    opening_or_closing(edge, &scene.full_text, &reference)
                            {
                                repetitions.entry((edge, key)).or_default().push(occurrence);
                            }
                        }
                        if let Some(annotation) = annotations.get(&scene.id)
                            && let Some(intensity) = annotation.current_intensity(scene)
                            && (0.0..=1.0).contains(&intensity)
                        {
                            measured.add(annotation, intensity, &reference);
                        }
                    }
                    scene_refs.insert((chapter_number, scene_order), (row.state, reference));
                }
                match row.state {
                    BookReviewSceneState::Readable => coverage.readable_scenes += 1,
                    BookReviewSceneState::Missing => coverage.missing_slots += 1,
                    BookReviewSceneState::Empty => coverage.empty_scenes += 1,
                    BookReviewSceneState::Unreadable => coverage.unreadable_scenes += 1,
                }
                complete_spine &= row.state == BookReviewSceneState::Readable;
                no_prose &= row.word_count == 0;
                scene_entries.push(BookReviewEntry::Scene(row));
            }
            if let Some(scene_order) = chapter_last_readable {
                last_readable = Some((chapter_number, scene_order));
            }
            if complete_spine {
                complete_chapters.insert(chapter_number);
            }
            coverage.chapters += 1;
            let state = if no_prose {
                coverage.chapters_without_prose += 1;
                BookReviewChapterState::NoProse
            } else if complete_spine {
                BookReviewChapterState::ReadableProse
            } else {
                BookReviewChapterState::PartialProse
            };
            let (reading_state, verified) = match (readable_scene_ids.is_empty(), receipt) {
                (true, _) => (BookReviewReadingState::Unavailable, None),
                (false, None) => {
                    coverage.unreviewed_chapters += 1;
                    (BookReviewReadingState::Unreviewed, None)
                }
                (false, Some(receipt)) => {
                    if complete_spine && let Some(verified) = &receipt.current {
                        coverage.model_read_chapters += 1;
                        (BookReviewReadingState::ModelRead, Some(verified))
                    } else {
                        coverage.unknown_reading_chapters += 1;
                        (BookReviewReadingState::Unknown, None)
                    }
                }
            };
            entries.push(BookReviewEntry::Chapter(BookReviewChapter {
                chapter_number,
                source_hash: source_hash.clone(),
                chapter_id: chapter.id.clone(),
                title: chapter.title.as_deref().map(excerpt),
                state,
                summary_state,
                summary_id: summary.map(|summary| summary.id.clone()),
                summary_excerpt: summary.map(|summary| excerpt(&summary.summary)),
                reading_state,
                reader_memory_id: verified.map(|r| r.id.clone()),
                reader_source_hash: verified.map(|r| r.source_hash.clone()),
            }));
            entries.extend(scene_entries);
            if let Some(measured) = measured.finish(chapter_number, &source_hash) {
                pacing.insert(chapter_number, measured);
            }
            if let Ok(number) = u32::try_from(chapter_number) {
                chapters.push(BookAdvisoryChapterV1 {
                    chapter_number: number,
                    summary: summary
                        .filter(|_| summary_state == BookReviewSummaryState::Unverified)
                        .map(|summary| excerpt(&summary.summary)),
                    scene_ids: readable_scene_ids
                        .into_iter()
                        .take(EVIDENCE_LIMIT)
                        .collect(),
                    source_hash: source_hash.clone(),
                });
            }
            chapter_refs.insert(chapter_number, (summary_state, chapter_ref));
            source_chapters.push((chapter_number, source_hash));
        }

        let mut repetition_refs = BTreeMap::new();
        let mut repeated_devices = Vec::new();
        for ((edge, key), occurrences) in repetitions {
            if occurrences.len() < 2 {
                continue;
            }
            let source_hash = source_hash(&occurrences)?;
            let label = match edge {
                BookReviewEvidenceRole::Opening => "opening",
                _ => "closing",
            };
            repeated_devices.push(RepeatedDeviceV1 {
                device: format!("{label}: {key}"),
                occurrences: occurrences
                    .iter()
                    .filter_map(|occurrence| occurrence.scene_id.clone())
                    .collect(),
                source_hash: source_hash.clone(),
            });
            repetition_refs.insert(source_hash, occurrences);
        }

        let mut promise_refs = BTreeMap::new();
        let mut advisory_promises = Vec::new();
        let scope = PromiseScope {
            book_number: input.book_number,
            last_readable,
            chapters: &chapter_refs,
            complete_chapters: &complete_chapters,
            scenes: &scene_refs,
            linked_events: &promise_events,
        };
        for scoped in &promises {
            let PromiseReview { row, advisory } =
                review_promise(&scoped.promise, &scope, scoped.unknown_legacy_scope_from)?;
            promise_refs.insert(row.source_hash.clone(), row.evidence.clone());
            entries.push(BookReviewEntry::Promise(row));
            advisory_promises.extend(advisory);
        }
        for point in pacing.values() {
            entries.push(BookReviewEntry::PacingPoint(point.clone()));
        }
        coverage.pacing_points = pacing.len();
        coverage.promises = promises.len();
        coverage.status = if coverage.readable_scenes > 0 {
            BookReviewCoverageStatus::StructuralScan
        } else if coverage.missing_slots + coverage.empty_scenes + coverage.unreadable_scenes > 0 {
            BookReviewCoverageStatus::NoReadableProse
        } else {
            BookReviewCoverageStatus::Empty
        };

        let source_snapshot_hash = source_hash(&(
            BOOK_REVIEW_SCHEMA_VERSION,
            &input.project_id,
            &branch_id,
            input.book_number,
            &book.id,
            &book.title,
            min_scene_words,
            source_chapters,
            &promises,
            &promise_events,
        ))?;
        let queue = build_book_advisory_queue(&BookAdvisoryInputV1 {
            project_id: input.project_id.clone(),
            book_number: u32::try_from(input.book_number)?,
            source_snapshot_hash: source_snapshot_hash.clone(),
            chapters,
            pacing: pacing
                .values()
                .filter_map(|point| {
                    Some(BookAdvisoryPacingPointV1 {
                        chapter_number: u32::try_from(point.chapter_number).ok()?,
                        intensity: point.intensity,
                        source_hash: point.source_hash.clone(),
                    })
                })
                .collect(),
            promises: advisory_promises,
            repeated_devices,
        });
        let mut findings = Vec::new();
        for item in queue.items {
            let chapter_number = item
                .chapter_number
                .and_then(|number| i32::try_from(number).ok());
            let chapter =
                chapter_number.and_then(|chapter_number| chapter_refs.get(&chapter_number));
            let mut description = item.description;
            let references = match item.kind {
                BookAdvisoryKind::ChapterSummaryGap => {
                    if let Some((BookReviewSummaryState::Stale, _)) = chapter
                        && let Some(number) = chapter_number
                    {
                        description = format!(
                            "Chapter {number} has a summary that predates a saved scene edit. Refresh it from the current scenes before using it in a review."
                        );
                    }
                    chapter
                        .iter()
                        .map(|(_, reference)| reference.clone())
                        .collect()
                }
                BookAdvisoryKind::PacingTrajectory => {
                    let mut references = Vec::new();
                    if let Some(number) = chapter_number {
                        for (&number, point) in pacing.range(..=number).rev().take(2) {
                            let mut reference = location(
                                BookReviewEvidenceRole::PacingPoint,
                                input.book_number,
                                number,
                                &point.source_hash,
                            );
                            reference.chapter_id = chapter_refs[&number].1.chapter_id.clone();
                            references.push(reference);
                        }
                    }
                    references.reverse();
                    references
                }
                BookAdvisoryKind::RepeatedDevice => repetition_refs
                    .remove(&item.source_hash)
                    .unwrap_or_default(),
                BookAdvisoryKind::UnresolvedPromise => {
                    promise_refs.remove(&item.source_hash).unwrap_or_default()
                }
                BookAdvisoryKind::ChapterCoherence => chapter
                    .iter()
                    .map(|(_, reference)| reference.clone())
                    .collect(),
            };
            let evidence_total = references.len();
            let evidence = references
                .into_iter()
                .take(EVIDENCE_LIMIT)
                .collect::<Vec<_>>();
            findings.push(BookReviewEntry::Finding(BookReviewFinding {
                id: item.id,
                advisory_kind: item.kind,
                severity: item.severity,
                description: excerpt(&description),
                source_hash: source_hash(&(&item.source_hash, &evidence))?,
                chapter_number,
                advisory: item.advisory,
                evidence_total,
                evidence,
            }));
        }

        coverage.findings = findings.len();
        findings.extend(entries);
        let (entries, next_continuation) = paginate(
            findings,
            input.continuation,
            &source_snapshot_hash,
            page_size,
        )?;
        let limitations = vec![
            "This is a structural scan. Read the manuscript to assess character change, voice, momentum, revision priorities and the ending.".into(),
            "Model-read coverage uses successful saved records for matching cumulative prose and rating. Historical records leave some reader configuration unverified. Direct simulations and human readings lack a saved receipt.".into(),
            "Saved summaries lack exact prose revision receipts. Intensity reflects only readable scenes with a current measurement for the saved prose.".into(),
            "A recorded payoff or due date can lack readable evidence at its placement. Chapter-level dates require a complete known chapter spine.".into(),
            "Repetition matches literal opening or closing lines across chapters. A refrain or quiet passage may serve the book.".into(),
        ];
        Ok(PrepareBookReviewOutput {
            schema_version: BOOK_REVIEW_SCHEMA_VERSION.into(),
            project_id: input.project_id,
            book_number: input.book_number,
            branch_id,
            source_snapshot_hash,
            coverage,
            limitations,
            entries,
            next_continuation,
        })
    }
}

fn fill_scene(row: &mut BookReviewScene, scene: &Scene, min_scene_words: usize) {
    let text = &scene.full_text;
    row.scene_id = Some(scene.id.clone());
    row.text_sha256 = Some(format!("{:x}", Sha256::digest(text.as_bytes())));
    row.content_rating = Some(scene.content_rating.clone());
    row.word_count = text.split_whitespace().count();
    if row.word_count == 0 {
        row.state = BookReviewSceneState::Empty;
    } else if let Some(reason) = scene_stub_reason(text, min_scene_words) {
        row.state = BookReviewSceneState::Unreadable;
        row.reason = Some(reason);
    } else {
        row.state = BookReviewSceneState::Readable;
        row.excerpt = Some(excerpt(text));
    }
}

fn location(
    role: BookReviewEvidenceRole,
    book_number: i32,
    chapter_number: i32,
    source_hash: &str,
) -> BookReviewEvidence {
    BookReviewEvidence {
        role,
        book_number,
        chapter_number,
        source_hash: source_hash.to_owned(),
        chapter_id: None,
        scene_order: None,
        scene_id: None,
        record_id: None,
        text_sha256: None,
        start_byte: None,
        end_byte: None,
        excerpt: None,
    }
}

fn source_hash(value: &impl Serialize) -> Result<String> {
    Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(value)?)))
}

fn excerpt(text: &str) -> String {
    truncate_to_bytes(text.trim(), EXCERPT_BYTES).to_owned()
}

fn paginate(
    entries: Vec<BookReviewEntry>,
    continuation: Option<BookReviewContinuation>,
    source_snapshot_hash: &str,
    page_size: usize,
) -> Result<(Vec<BookReviewEntry>, Option<BookReviewContinuation>)> {
    let offset = match continuation {
        Some(continuation) => {
            ensure!(
                continuation.source_snapshot_hash == source_snapshot_hash,
                "book review continuation is stale. Please restart from the first page."
            );
            ensure!(
                continuation.offset > 0 && continuation.offset < entries.len(),
                "invalid book review continuation offset"
            );
            continuation.offset
        }
        None => 0,
    };
    let total = entries.len();
    let mut bytes = 0;
    let mut page = Vec::new();
    for entry in entries.into_iter().skip(offset).take(page_size) {
        bytes += serde_json::to_vec(&entry)?.len() + 1;
        if bytes > PAGE_ENTRY_BYTES && !page.is_empty() {
            break;
        }
        page.push(entry);
    }
    let next_offset = offset + page.len();
    let next = (next_offset < total).then(|| BookReviewContinuation {
        source_snapshot_hash: source_snapshot_hash.to_owned(),
        offset: next_offset,
    });
    Ok((page, next))
}
