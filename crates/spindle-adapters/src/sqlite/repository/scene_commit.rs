use super::*;
use spindle_core::models::CommitSceneOutput;

/// In-transaction write helpers backing the atomic `commit_scene` boundary.
///
/// Every method here runs inside the single SQLite writer transaction opened by
/// [`Repository::with_transaction`]. A failure returns `Err`, the surrounding
/// closure aborts, and SQLite rolls back the prose, continuity package, beats,
/// chapter summary, writer cursor, and idempotency receipt together.
impl CanonTransaction<'_> {
    fn get_scene_in_tx(&self, id: &str) -> Result<Scene> {
        let sql = format!("SELECT {SCENE_COLUMNS} FROM scene WHERE id = ?1");
        let mut stmt = self.raw_tx().prepare_cached(&sql)?;
        stmt.query_row([id], |r| Scene::try_from(r))
            .optional_inner()?
            .ok_or_else(|| anyhow!("scene not found"))
    }

    pub fn find_scene_by_natural_key_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
        scene_order: i32,
    ) -> Result<Option<Scene>> {
        let sql = format!(
            "SELECT {SCENE_COLUMNS} FROM scene \
             WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 \
               AND chapter_number = ?4 AND scene_order = ?5 LIMIT 1"
        );
        let mut stmt = self.raw_tx().prepare_cached(&sql)?;
        Ok(stmt
            .query_row(
                rusqlite::params![
                    project_id,
                    branch_id,
                    book_number,
                    chapter_number,
                    scene_order
                ],
                |r| Scene::try_from(r),
            )
            .optional_inner()?)
    }

    fn book_id_in_tx(&self, project_id: &str, book_number: i32) -> Result<String> {
        self.raw_tx()
            .query_row(
                "SELECT id FROM book WHERE project_id = ?1 AND book_number = ?2 LIMIT 1",
                rusqlite::params![project_id, book_number],
                |r| r.get::<_, String>(0),
            )
            .optional_inner()
            .map_err(anyhow::Error::from)?
            .ok_or_else(|| anyhow!("book {book_number} not found for project"))
    }

    fn chapter_id_in_tx(
        &self,
        project_id: &str,
        book_number: i32,
        chapter_number: i32,
    ) -> Result<String> {
        self.raw_tx()
            .query_row(
                "SELECT id FROM chapter WHERE project_id = ?1 AND book_number = ?2 \
                 AND chapter_number = ?3 LIMIT 1",
                rusqlite::params![project_id, book_number, chapter_number],
                |r| r.get::<_, String>(0),
            )
            .optional_inner()
            .map_err(anyhow::Error::from)?
            .ok_or_else(|| anyhow!("chapter {book_number}.{chapter_number} not found for project"))
    }

    /// The current revision follows the highest archived revision. A new scene
    /// starts at 1, matching the version reported by `prepare_scene`.
    pub fn current_scene_version_in_tx(&self, scene_id: &str) -> Result<i32> {
        let latest: i64 = self.raw_tx().query_row(
            "SELECT COALESCE(MAX(version_number), 0) FROM scene_version WHERE scene_id = ?1",
            [scene_id],
            |r| r.get(0),
        )?;
        Ok((latest as i32 + 1).max(1))
    }

    /// Create or update a committed scene and invalidate its layered memory in
    /// the caller's transaction, alongside the rest of the canon package.
    pub fn persist_scene_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        input: &SaveSceneDraftInput,
        receipt_claim: Option<(&str, &str)>,
        draft_origin: Option<&str>,
    ) -> Result<(Scene, bool)> {
        self.persist_committed_scene_in_tx(
            project_id,
            branch_id,
            input,
            receipt_claim,
            draft_origin,
            true,
        )
    }

    /// A composite operation can change continuity without rewriting the draft.
    pub(in crate::sqlite) fn persist_composite_scene_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        input: &SaveSceneDraftInput,
        receipt_claim: Option<(&str, &str)>,
        draft_origin: Option<&str>,
    ) -> Result<(Scene, bool)> {
        self.persist_committed_scene_in_tx(
            project_id,
            branch_id,
            input,
            receipt_claim,
            draft_origin,
            false,
        )
    }

    fn persist_committed_scene_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        input: &SaveSceneDraftInput,
        receipt_claim: Option<(&str, &str)>,
        draft_origin: Option<&str>,
        touch_unchanged: bool,
    ) -> Result<(Scene, bool)> {
        let existing = self.find_scene_by_natural_key_in_tx(
            project_id,
            branch_id,
            input.book_number,
            input.chapter_number,
            input.scene_order,
        )?;
        let (scene, created, changed) = self.persist_scene_row_in_tx(
            project_id,
            branch_id,
            input,
            existing.as_ref(),
            receipt_claim,
            draft_origin,
            touch_unchanged,
        )?;
        if created || changed {
            super::memory::invalidate_layered_memory_for_scene_in_conn(
                self.raw_tx(),
                project_id,
                branch_id,
                &scene.id,
                if created {
                    "scene_create"
                } else {
                    "scene_edit"
                },
            )?;
        }
        Ok((scene, created))
    }

    /// Save a draft and capture its actual prior row for the post-commit style
    /// signal. The draft caller invalidates derived memory after committing.
    pub(crate) fn persist_draft_in_tx(
        &self,
        branch_id: &str,
        input: &SaveSceneDraftInput,
        receipt_claim: Option<(&str, &str)>,
        draft_origin: Option<&str>,
    ) -> Result<(Scene, bool, Option<Scene>)> {
        let project_id = &input.project_id;
        super::canon_events::check_branch_in_project(self.raw_tx(), project_id, branch_id)?;
        let prior = self.find_scene_by_natural_key_in_tx(
            project_id,
            branch_id,
            input.book_number,
            input.chapter_number,
            input.scene_order,
        )?;
        if let Some(authoring_draft) = &self.authoring_draft {
            authoring_draft.verify_kept_manuscript(
                self.raw_tx(),
                prior.as_ref(),
                &input.full_text,
                &input.content_rating,
            )?;
            authoring_draft.prepare_in_tx(self.raw_tx())?;
        }
        // A changed human draft becomes operator prose even with style learning
        // disabled. A metadata-only save retains the prior prose's provenance.
        let origin = draft_origin.or_else(|| {
            prior
                .as_ref()
                .is_none_or(|scene| scene.full_text != input.full_text)
                .then_some("operator")
        });
        let (scene, created, _) = self.persist_scene_row_in_tx(
            project_id,
            branch_id,
            input,
            prior.as_ref(),
            receipt_claim,
            origin,
            true,
        )?;
        if let Some(authoring_draft) = &self.authoring_draft {
            authoring_draft.bind_in_tx(self.raw_tx(), &scene.id)?;
        }
        Ok((scene, created, prior))
    }

    /// Update a target the caller loaded and validated in this transaction.
    /// Reuse draft history and review handling with the exact scene row.
    pub(crate) fn update_existing_draft_in_tx(
        &self,
        existing: &Scene,
        revised_text: String,
        content_rating: spindle_core::models::ContentRating,
        draft_origin: &str,
    ) -> Result<Scene> {
        super::canon_events::check_branch_in_project(
            self.raw_tx(),
            &existing.project_id,
            &existing.branch_id,
        )?;
        let chapter_id = self.chapter_id_in_tx(
            &existing.project_id,
            existing.book_number,
            existing.chapter_number,
        )?;
        anyhow::ensure!(
            chapter_id == existing.chapter_id,
            "chapter_id {} does not match the scene's placement",
            existing.chapter_id,
        );
        let input = SaveSceneDraftInput {
            project_id: existing.project_id.clone(),
            book_number: existing.book_number,
            chapter_number: existing.chapter_number,
            scene_order: existing.scene_order,
            full_text: revised_text,
            summary: existing.summary.clone(),
            content_rating,
            tone: existing.tone.clone(),
            location_id: existing.location_id.clone(),
            ..Default::default()
        };
        let (scene, _, _) = self.persist_scene_row_in_tx(
            &existing.project_id,
            &existing.branch_id,
            &input,
            Some(existing),
            None,
            Some(draft_origin),
            true,
        )?;
        Ok(scene)
    }

    #[allow(clippy::too_many_arguments)]
    fn persist_scene_row_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        input: &SaveSceneDraftInput,
        existing: Option<&Scene>,
        receipt_claim: Option<(&str, &str)>,
        draft_origin: Option<&str>,
        touch_unchanged: bool,
    ) -> Result<(Scene, bool, bool)> {
        if input.book_number < 0 {
            anyhow::bail!(
                "book_number must be non-negative (got {})",
                input.book_number
            );
        }
        if !(0..crate::format::CHAPTER_RADIX as i32).contains(&input.chapter_number) {
            anyhow::bail!(
                "chapter_number {} is out of range 0..{}; it would collide in story-position ordering",
                input.chapter_number,
                crate::format::CHAPTER_RADIX
            );
        }
        if !(0..crate::format::SCENE_RADIX as i32).contains(&input.scene_order) {
            anyhow::bail!(
                "scene_order {} is out of range 0..{}; it would collide in story-position ordering",
                input.scene_order,
                crate::format::SCENE_RADIX
            );
        }
        if let Some(draft) = &self.authoring_draft {
            draft
                .target
                .validate_save_input(project_id, branch_id, input)?;
            self.validate_run_target_in_tx(&draft.target)?;
            draft.target.verify_replacement_source(self.raw_tx())?;
        } else {
            // An ordinary commit without a run ID still honors active handoffs
            // at its manuscript placement.
            super::authoring::check_active_run_scene_handoff_plan_revision_in_conn(
                self.raw_tx(),
                project_id,
                branch_id,
                input.book_number,
                input.chapter_number,
                input.scene_order,
            )?;
        }
        let book_id = self.book_id_in_tx(project_id, input.book_number)?;
        let chapter_id =
            self.chapter_id_in_tx(project_id, input.book_number, input.chapter_number)?;
        if let Some((receipt_id, scene_key)) = receipt_claim {
            claim_generation_receipt_in_tx(self.raw_tx(), receipt_id, scene_key)?;
        }

        if let Some(existing) = existing {
            let (scene, revised) =
                self.write_existing_scene_in_tx(existing, input, draft_origin, touch_unchanged)?;
            Ok((scene, false, revised))
        } else {
            let scene_id = mint_id("scene");
            let content_rating = input.content_rating.as_db_str();
            let now = timestamp_to_micros(chrono::Utc::now());
            self.raw_tx().execute(
                "INSERT INTO scene (id, project_id, branch_id, book_id, chapter_id, \
                 book_number, chapter_number, scene_order, full_text, summary, \
                 content_rating, tone, draft_origin, location_id, created_at, updated_at) \
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?15)",
                rusqlite::params![
                    &scene_id,
                    project_id,
                    branch_id,
                    &book_id,
                    &chapter_id,
                    input.book_number,
                    input.chapter_number,
                    input.scene_order,
                    &input.full_text,
                    &input.summary,
                    content_rating,
                    &input.tone,
                    draft_origin,
                    &input.location_id,
                    now,
                ],
            )?;
            Ok((self.get_scene_in_tx(&scene_id)?, true, true))
        }
    }

    /// Replace an existing target's draft and report whether it gained a revision.
    /// A merge leaves the target's provenance in place and skips identical drafts.
    pub(super) fn replace_existing_scene_in_tx(
        &self,
        prior: &Scene,
        next: &SaveSceneDraftInput,
    ) -> Result<(Scene, bool)> {
        self.write_existing_scene_in_tx(prior, next, None, false)
    }

    fn write_existing_scene_in_tx(
        &self,
        prior: &Scene,
        next: &SaveSceneDraftInput,
        draft_origin: Option<&str>,
        touch_unchanged: bool,
    ) -> Result<(Scene, bool)> {
        let content_rating = next.content_rating.as_db_str();
        let replacing = self
            .authoring_draft
            .as_ref()
            .is_some_and(|draft| draft.target.replacement_for_revision.is_some());
        let revised = replacing
            || prior.full_text != next.full_text
            || prior.summary != next.summary
            || prior.content_rating != content_rating
            || prior.tone != next.tone;
        let location_id = next.location_id.as_ref().or(prior.location_id.as_ref());
        let origin = draft_origin.or(prior.draft_origin.as_deref());
        if !revised
            && !touch_unchanged
            && location_id == prior.location_id.as_ref()
            && origin == prior.draft_origin.as_deref()
        {
            return Ok((prior.clone(), false));
        }

        let now = timestamp_to_micros(chrono::Utc::now());
        if revised {
            self.archive_scene_revision_in_tx(prior, now)?;
        }
        let updated = self.raw_tx().execute(
            "UPDATE scene SET full_text = ?1, summary = ?2, content_rating = ?3, \
             tone = ?4, location_id = ?5, draft_origin = ?6, updated_at = ?7 WHERE id = ?8",
            rusqlite::params![
                &next.full_text,
                &next.summary,
                content_rating,
                &next.tone,
                location_id,
                origin,
                now,
                &prior.id,
            ],
        )?;
        let scene = self.get_scene_in_tx(&prior.id)?;
        anyhow::ensure!(
            updated == 1
                && scene.full_text == next.full_text
                && scene.summary == next.summary
                && scene.content_rating == content_rating
                && scene.tone == next.tone
                && scene.location_id.as_ref() == location_id
                && scene.draft_origin.as_deref() == origin,
            "could not verify replaced scene {}",
            prior.id,
        );
        if revised {
            self.raw_tx().execute(
                "UPDATE validator_finding SET resolved_at = ?1 \
                 WHERE scene_id = ?2 AND branch_id = ?3 AND resolved_at IS NULL",
                rusqlite::params![now, &prior.id, &prior.branch_id],
            )?;
            self.raw_tx().execute(
                "UPDATE dual_persona_review SET status = 'stale', updated_at = ?1 \
                 WHERE branch_id = ?2 AND scene_id = ?3",
                rusqlite::params![now, &prior.branch_id, &prior.id],
            )?;
            let invalidated: bool = self.raw_tx().query_row(
                "SELECT NOT EXISTS (SELECT 1 FROM validator_finding
                   WHERE branch_id = ?1 AND scene_id = ?2 AND resolved_at IS NULL)
                 AND NOT EXISTS (SELECT 1 FROM dual_persona_review
                   WHERE branch_id = ?1 AND scene_id = ?2 AND status != 'stale')",
                rusqlite::params![&prior.branch_id, &prior.id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(
                invalidated,
                "could not verify scene review invalidation for {}",
                prior.id,
            );
        }
        Ok((scene, revised))
    }

    fn archive_scene_revision_in_tx(&self, prior: &Scene, now: i64) -> Result<()> {
        let version_number: i64 = self.raw_tx().query_row(
            "SELECT COALESCE(MAX(version_number), 0) + 1 FROM scene_version WHERE scene_id = ?1",
            [&prior.id],
            |r| r.get(0),
        )?;
        let id = mint_id_local("scene_version");
        let values = rusqlite::params![
            &id,
            &prior.project_id,
            &prior.branch_id,
            &prior.id,
            version_number,
            prior.book_number,
            prior.chapter_number,
            prior.scene_order,
            &prior.full_text,
            &prior.summary,
            &prior.content_rating,
            &prior.tone,
            now,
        ];
        let inserted = self.raw_tx().execute(
            "INSERT INTO scene_version (id, project_id, branch_id, scene_id, \
             version_number, book_number, chapter_number, scene_order, \
             full_text, summary, content_rating, tone, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13)",
            values,
        )?;
        let archived: bool = self.raw_tx().query_row(
            "SELECT EXISTS(SELECT 1 FROM scene_version
             WHERE id = ?1 AND project_id = ?2 AND branch_id = ?3 AND scene_id = ?4
               AND version_number = ?5 AND book_number = ?6 AND chapter_number = ?7
               AND scene_order = ?8 AND full_text = ?9 AND summary = ?10
               AND content_rating = ?11 AND tone IS ?12 AND created_at = ?13)",
            values,
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            inserted == 1 && archived,
            "could not verify archived scene_version for {}",
            prior.id,
        );
        Ok(())
    }

    /// Replace a scene's beat annotation inside the caller's transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn annotate_scene_beats_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        scene_id: &str,
        motif_ids: &[String],
        theme_ids: &[String],
        conflict_ids: &[String],
        beats: &[AnnotatedBeat],
        intensity: Option<f64>,
    ) -> Result<String> {
        let effective_intensity = match intensity {
            Some(value) => Some(value),
            None => self
                .raw_tx()
                .query_row(
                    "SELECT intensity FROM scene_beat_annotation \
                     WHERE branch_id = ?1 AND scene_id = ?2 LIMIT 1",
                    rusqlite::params![branch_id, scene_id],
                    |r| r.get::<_, Option<f64>>(0),
                )
                .optional_inner()?
                .flatten(),
        };
        let stored_beats: Vec<StoredAnnotatedBeat> =
            beats.iter().cloned().map(Into::into).collect();
        let beats_json = serde_json::to_string(&stored_beats)?;
        let motif_json = serde_json::to_string(motif_ids)?;
        let theme_json = serde_json::to_string(theme_ids)?;
        let conflict_json = serde_json::to_string(conflict_ids)?;
        let id = mint_id("scene_beat_annotation");
        let now = timestamp_to_micros(chrono::Utc::now());
        self.raw_tx().execute(
            "DELETE FROM scene_beat_annotation WHERE branch_id = ?1 AND scene_id = ?2",
            rusqlite::params![branch_id, scene_id],
        )?;
        self.raw_tx().execute(
            "INSERT INTO scene_beat_annotation (id, project_id, branch_id, scene_id, \
             beats, motif_ids, theme_ids, conflict_ids, created_at, updated_at, intensity) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9, ?10)",
            rusqlite::params![
                &id,
                project_id,
                branch_id,
                scene_id,
                &beats_json,
                &motif_json,
                &theme_json,
                &conflict_json,
                now,
                effective_intensity,
            ],
        )?;
        Ok(id)
    }

    /// Upsert a chapter summary and re-derive its book digest inside the
    /// caller's transaction. Mirrors `Repository::save_summary`.
    #[allow(clippy::too_many_arguments)]
    pub fn save_chapter_summary_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
        summary: &str,
        key_events: &[String],
        character_changes: &[String],
        relationship_shifts: &[String],
        arc_advances: &[String],
        promise_events: &[String],
    ) -> Result<String> {
        use crate::format::{build_book_synopsis, build_open_threads, story_index};
        let key_events_json = serde_json::to_string(key_events)?;
        let character_changes_json = serde_json::to_string(character_changes)?;
        let relationship_shifts_json = serde_json::to_string(relationship_shifts)?;
        let arc_advances_json = serde_json::to_string(arc_advances)?;
        let promise_events_json = serde_json::to_string(promise_events)?;
        let id = mint_id("chapter_summary");
        let digest_id = mint_id("book_digest");
        let now = timestamp_to_micros(chrono::Utc::now());
        self.raw_tx().execute(
            "DELETE FROM chapter_summary \
             WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4",
            rusqlite::params![project_id, branch_id, book_number, chapter_number],
        )?;
        self.raw_tx().execute(
            "INSERT INTO chapter_summary (id, project_id, branch_id, book_number, \
             chapter_number, summary, key_events, character_changes, relationship_shifts, \
             arc_advances, promise_events, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?12)",
            rusqlite::params![
                &id,
                project_id,
                branch_id,
                book_number,
                chapter_number,
                summary,
                &key_events_json,
                &character_changes_json,
                &relationship_shifts_json,
                &arc_advances_json,
                &promise_events_json,
                now,
            ],
        )?;

        const BOOK_DIGEST_CHAR_CAP: usize = 6000;
        let mut parts: Vec<(i32, String)> = Vec::new();
        {
            let mut stmt = self.raw_tx().prepare(
                "SELECT chapter_number, summary FROM chapter_summary \
                 WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 \
                 ORDER BY chapter_number",
            )?;
            let mut rows = stmt.query(rusqlite::params![project_id, branch_id, book_number])?;
            while let Some(row) = rows.next()? {
                parts.push((row.get::<_, i64>(0)? as i32, row.get(1)?));
            }
        }
        let last_chapter_covered = parts.iter().map(|(chapter, _)| *chapter).max().unwrap_or(0);
        let (synopsis, truncated) = build_book_synopsis(&parts, BOOK_DIGEST_CHAR_CAP);
        let token_estimate = (synopsis.len() / 4) as i64;
        let promises = {
            let mut stmt = self.raw_tx().prepare(&format!(
                "SELECT {NARRATIVE_PROMISE_COLUMNS} FROM narrative_promise \
                 WHERE project_id = ?1 AND branch_id = ?2 AND archived_at IS NULL"
            ))?;
            stmt.query_map(rusqlite::params![project_id, branch_id], |r| {
                NarrativePromise::try_from(r)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let conflicts = {
            let mut stmt = self.raw_tx().prepare(&format!(
                "SELECT {CONFLICT_COLUMNS} FROM conflict \
                 WHERE project_id = ?1 AND branch_id = ?2 AND archived_at IS NULL"
            ))?;
            stmt.query_map(rusqlite::params![project_id, branch_id], |r| {
                Conflict::try_from(r)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let plot_lines = {
            let mut stmt = self.raw_tx().prepare(&format!(
                "SELECT {PLOT_LINE_COLUMNS} FROM plot_line \
                 WHERE project_id = ?1 AND branch_id = ?2 AND archived_at IS NULL"
            ))?;
            stmt.query_map(rusqlite::params![project_id, branch_id], |r| {
                PlotLine::try_from(r)
            })?
            .collect::<rusqlite::Result<Vec<_>>>()?
        };
        let current_index = story_index(book_number, last_chapter_covered, 0);
        let open_threads = build_open_threads(&promises, &conflicts, &plot_lines, current_index);
        let open_threads_json = serde_json::to_string(&open_threads)?;
        self.raw_tx().execute(
            "INSERT INTO book_digest (id, project_id, branch_id, book_number, synopsis, \
             open_threads, last_chapter_covered, token_estimate, truncated, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?10) \
             ON CONFLICT(project_id, branch_id, book_number) DO UPDATE SET \
               synopsis = excluded.synopsis, open_threads = excluded.open_threads, \
               last_chapter_covered = excluded.last_chapter_covered, \
               token_estimate = excluded.token_estimate, truncated = excluded.truncated, \
               updated_at = excluded.updated_at",
            rusqlite::params![
                &digest_id,
                project_id,
                branch_id,
                book_number,
                &synopsis,
                &open_threads_json,
                last_chapter_covered,
                token_estimate,
                truncated as i32,
                now,
            ],
        )?;
        super::plans::recompute_pacing_for_book_in_conn(
            self.raw_tx(),
            project_id,
            branch_id,
            book_number,
        )?;
        Ok(id)
    }

    /// Upsert the branch writer cursor inside the caller's transaction.
    pub fn upsert_writer_position_in_tx(&self, params: UpsertWriterPositionParams) -> Result<()> {
        let id = mint_id("writer_position");
        let updated_at = timestamp_to_micros(params.updated_at);
        self.raw_tx().execute(
            "INSERT INTO writer_position (id, project_id, branch_id, book_id, chapter_id, \
             scene_id, intent, next_focus, updated_by, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10) \
             ON CONFLICT (project_id, branch_id) DO UPDATE SET \
                 book_id = excluded.book_id, chapter_id = excluded.chapter_id, \
                 scene_id = excluded.scene_id, intent = excluded.intent, \
                 next_focus = excluded.next_focus, updated_by = excluded.updated_by, \
                 updated_at = excluded.updated_at",
            rusqlite::params![
                &id,
                &params.project_id,
                &params.branch_id,
                &params.book_id,
                &params.chapter_id,
                &params.scene_id,
                &params.intent,
                &params.next_focus,
                &params.updated_by,
                updated_at,
            ],
        )?;
        Ok(())
    }

    /// Append a quantity state inside the caller's transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn append_quantity_state_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        subject_table: &str,
        subject_id: &str,
        measure: &str,
        state: &spindle_core::models::QuantityState,
        scene_id: Option<&str>,
        book_number: i32,
        chapter_number: i32,
        scene_order: i32,
    ) -> Result<String> {
        let id = mint_id("quantity_state");
        let now = timestamp_to_micros(chrono::Utc::now());
        self.raw_tx().execute(
            "INSERT INTO quantity_state \
             (id, project_id, branch_id, subject_table, subject_id, measure, amount, \
              unit, band, change_reason, scene_id, book_number, chapter_number, \
              scene_order, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)",
            rusqlite::params![
                &id,
                project_id,
                branch_id,
                subject_table,
                subject_id,
                measure,
                state.amount,
                &state.unit,
                &state.band,
                &state.change_reason,
                scene_id,
                book_number,
                chapter_number,
                scene_order,
                now,
            ],
        )?;
        Ok(id)
    }

    /// Plant a narrative promise inside the caller's transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn create_narrative_promise_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        promise_type: &str,
        description: &str,
        planted_at: &spindle_core::models::StoryPlacement,
        planned_payoff: Option<&spindle_core::models::StoryPlacement>,
        notes: &[String],
    ) -> Result<String> {
        let id = mint_id("narrative_promise");
        let planted: StoredStoryPlacement = planted_at.clone().into();
        let planted_json = serde_json::to_string(&planted)?;
        let payoff_json = planned_payoff
            .cloned()
            .map(StoredStoryPlacement::from)
            .map(|placement| serde_json::to_string(&placement))
            .transpose()?;
        let notes_json = serde_json::to_string(notes)?;
        let now = timestamp_to_micros(chrono::Utc::now());
        self.raw_tx().execute(
            "INSERT INTO narrative_promise (id, project_id, branch_id, promise_type, \
             description, status, planted_at, planned_payoff, notes, archived_at, \
             created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, 'planted', ?6, ?7, ?8, NULL, ?9, ?9)",
            rusqlite::params![
                &id,
                project_id,
                branch_id,
                promise_type,
                description,
                &planted_json,
                &payoff_json,
                &notes_json,
                now,
            ],
        )?;
        Ok(id)
    }

    /// Create a timeline event inside the caller's transaction.
    #[allow(clippy::too_many_arguments)]
    pub fn create_timeline_event_in_tx(
        &self,
        project_id: &str,
        branch_id: &str,
        title: &str,
        event_type: &str,
        placement: &spindle_core::models::StoryPlacement,
        summary: &str,
        related_entity_ids: &[String],
    ) -> Result<String> {
        let id = mint_id("timeline_event");
        let stored: StoredStoryPlacement = placement.clone().into();
        let placement_json = serde_json::to_string(&stored)?;
        let related_json = serde_json::to_string(related_entity_ids)?;
        let now = timestamp_to_micros(chrono::Utc::now());
        self.raw_tx().execute(
            "INSERT INTO timeline_event (id, project_id, branch_id, title, event_type, \
             placement, summary, related_entity_ids, created_at, updated_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
            rusqlite::params![
                &id,
                project_id,
                branch_id,
                title,
                event_type,
                &placement_json,
                summary,
                &related_json,
                now,
            ],
        )?;
        Ok(id)
    }

    /// Record the latest composite handoff independently of the manuscript.
    pub(in crate::sqlite) fn record_scene_commit_handoff_in_tx(
        &self,
        scene_id: &str,
        operation_id: &str,
        run_id: Option<&str>,
    ) -> Result<()> {
        let conn = self.raw_tx();
        if let Some(run_id) = run_id {
            let recorded = conn.execute(
                "INSERT INTO scene_commit_handoff (scene_id, operation_id, run_id) VALUES (?1, ?2, ?3)
                 ON CONFLICT(scene_id) DO UPDATE SET operation_id = excluded.operation_id, run_id = excluded.run_id",
                rusqlite::params![scene_id, operation_id, run_id],
            )?;
            anyhow::ensure!(
                recorded == 1,
                "could not record the composite scene handoff"
            );
        } else {
            conn.execute(
                "DELETE FROM scene_commit_handoff WHERE scene_id = ?1",
                [scene_id],
            )?;
        }
        Ok(())
    }

    /// Load a stored idempotency receipt for this key, if any.
    pub fn find_scene_commit_receipt_in_tx(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<(String, String)>> {
        Ok(self
            .stored_scene_commit_in_tx(idempotency_key)?
            .map(StoredSceneCommit::raw))
    }

    pub(in crate::sqlite) fn stored_scene_commit_in_tx(
        &self,
        key: &str,
    ) -> Result<Option<StoredSceneCommit>> {
        Ok(StoredSceneCommit::load(self.raw_tx(), key)?)
    }

    /// Store the idempotency receipt in the same transaction as the commit.
    #[allow(clippy::too_many_arguments)]
    pub fn store_scene_commit_receipt_in_tx(
        &self,
        operation_id: &str,
        project_id: &str,
        branch_id: &str,
        scene_id: &str,
        idempotency_key: &str,
        payload_hash: &str,
        receipt_json: &str,
    ) -> Result<()> {
        let now = timestamp_to_micros(chrono::Utc::now());
        self.raw_tx().execute(
            "INSERT INTO scene_commit_receipt \
             (operation_id, project_id, branch_id, scene_id, idempotency_key, payload_hash, \
              receipt_json, created_at) \
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
            rusqlite::params![
                operation_id,
                project_id,
                branch_id,
                scene_id,
                idempotency_key,
                payload_hash,
                receipt_json,
                now,
            ],
        )?;
        Ok(())
    }
}

pub(in crate::sqlite) struct StoredSceneCommit {
    pub operation_id: String,
    pub project_id: String,
    pub branch_id: String,
    pub scene_id: String,
    pub payload_hash: String,
    pub receipt_json: String,
}

impl StoredSceneCommit {
    fn load(conn: &rusqlite::Connection, key: &str) -> rusqlite::Result<Option<Self>> {
        conn.query_row(
            "SELECT operation_id, project_id, branch_id, scene_id, payload_hash, receipt_json
             FROM scene_commit_receipt WHERE idempotency_key = ?1",
            [key],
            |r| {
                Ok(Self {
                    operation_id: r.get(0)?,
                    project_id: r.get(1)?,
                    branch_id: r.get(2)?,
                    scene_id: r.get(3)?,
                    payload_hash: r.get(4)?,
                    receipt_json: r.get(5)?,
                })
            },
        )
        .optional_inner()
    }

    fn raw(self) -> (String, String) {
        (self.payload_hash, self.receipt_json)
    }
}

impl Repository {
    /// Advance a run for the exact live composite handoff. An obsolete
    /// receipt remains readable after the handoff is replaced or lost.
    pub async fn advance_run_for_scene_commit(
        &self,
        run_id: &str,
        output: &CommitSceneOutput,
    ) -> Result<()> {
        let Some(cursor) = output
            .writer_cursor
            .clone()
            .filter(|cursor| cursor.scene_id == output.scene_id)
        else {
            return Ok(());
        };
        let run_id = run_id.to_owned();
        let branch_id = output.branch_id.clone();
        let operation_id = output.operation_id.clone();
        self.with_transaction(move |tx| {
            let conn = tx.raw_tx();
            // Check the exact handoff in the transaction that advances the
            // run, including when a rewind left the manuscript unchanged.
            let advanced = conn.execute(
                "UPDATE authoring_run_scene AS slot
                 SET phase = 'beats_annotated',
                     blocked_reason = CASE WHEN slot.phase = 'beats_annotated' THEN slot.blocked_reason END,
                     scene_id = ?4
                 WHERE slot.authoring_run_id = ?1 AND slot.chapter_number = ?2 AND slot.scene_order = ?3
                   AND slot.replacement_for_revision IS NULL
                   AND slot.verify_status IS NOT 'findings'
                   AND json_extract(slot.draft_diagnostics, '$.host_revision_handoff') IS NOT 'publishing'
                   AND (slot.scene_id IS NULL OR slot.scene_id = ?4)
                   AND (slot.phase != 'beats_annotated' OR slot.scene_id IS NULL)
                   AND EXISTS (
                       SELECT 1 FROM authoring_run r
                       JOIN scene s ON s.id = ?4 AND s.project_id = r.project_id
                         AND s.branch_id = r.active_branch_id AND s.book_number = r.book_number
                         AND s.chapter_number = ?2 AND s.scene_order = ?3
                       JOIN scene_commit_handoff handoff ON handoff.scene_id = s.id
                       WHERE r.id = slot.authoring_run_id AND r.status IN ('active', 'blocked')
                         AND r.active_branch_id = ?5 AND r.book_number = ?6
                         AND handoff.operation_id = ?7 AND handoff.run_id = r.id
                   )",
                rusqlite::params![
                    run_id, cursor.chapter_number, cursor.scene_order, cursor.scene_id,
                    branch_id, cursor.book_number, operation_id,
                ],
            )?;
            if advanced == 0 {
                return Ok(());
            }

            let chapter_written = conn.execute(
                "UPDATE authoring_run_chapter
                 SET status = CASE WHEN summary_saved THEN 'complete' ELSE 'in_progress' END
                 WHERE authoring_run_id = ?1 AND chapter_number = ?2",
                rusqlite::params![run_id, cursor.chapter_number],
            )?;
            let run_written = conn.execute(
                "UPDATE authoring_run SET updated_at = MAX(updated_at + 1, ?2) WHERE id = ?1",
                rusqlite::params![run_id, timestamp_to_micros(chrono::Utc::now())],
            )?;
            anyhow::ensure!(
                chapter_written == 1 && run_written == 1,
                "could not finalize the authoring run after its scene commit"
            );
            Ok(())
        })
        .await
    }

    pub(in crate::sqlite) async fn stored_scene_commit(
        &self,
        key: &str,
    ) -> Result<Option<StoredSceneCommit>> {
        let key = key.to_owned();
        self.pool()
            .read(move |conn| StoredSceneCommit::load(conn, &key))
            .await
    }

    /// Read a persisted `commit_scene` idempotency receipt by key.
    pub async fn find_scene_commit_receipt(
        &self,
        idempotency_key: &str,
    ) -> Result<Option<(String, String)>> {
        Ok(self
            .stored_scene_commit(idempotency_key)
            .await?
            .map(StoredSceneCommit::raw))
    }
}
