use super::*;
use std::collections::{BTreeMap, BTreeSet};

pub(super) fn merge_write_error(message: impl Into<String>) -> rusqlite::Error {
    rusqlite::Error::SqliteFailure(
        rusqlite::ffi::Error::new(rusqlite::ffi::SQLITE_CONSTRAINT_CHECK),
        Some(message.into()),
    )
}

pub(super) fn require_merge_write(succeeded: bool, table: &str) -> rusqlite::Result<()> {
    if !succeeded {
        return Err(merge_write_error(format!(
            "could not verify merged {table} rows"
        )));
    }
    Ok(())
}

fn mirror_promoted_promise(
    tx: &rusqlite::Connection,
    promise: &NarrativePromise,
    target_lineage: &[String],
    source_branch: &str,
    source_journal_id: &str,
    event: &spindle_core::models::PromiseStatusEvent,
) -> Result<()> {
    use super::canon_backfill::{
        load_source_map_entry_in_tx, mirrored_promise_status_event, promise_ancestor_copy_mask,
        promise_promotion_mask_revision,
    };
    use super::canon_policy::PromiseMirrorCorrection;
    use super::narrative::mirror_promise_status_in_tx;
    use spindle_core::canon::*;

    let project_id = &promise.project_id;
    let source_lineage = resolve_branch_lineage_in_conn(tx, Some(project_id), source_branch)?;
    let mut predecessor = None;
    if let Some(prior) = &event.replaces_event_id {
        for branch in target_lineage {
            predecessor =
                mirrored_promise_status_event(tx, project_id, branch, &promise.id, prior)?;
            if predecessor.is_some() {
                break;
            }
        }
        if predecessor.is_none() {
            predecessor = load_source_map_entry_in_tx(
                tx,
                project_id,
                "narrative_promise",
                &format!("{}:journal-event:{prior}", promise.id),
                CANON_BACKFILL_MIGRATION_VERSION_V1,
            )?
            .filter(|entry| target_lineage.contains(&entry.branch_id))
            .and_then(|entry| entry.event_ids.into_iter().next());
        }
    }

    let scene_id =
        if let (Some(id), Some(_)) = (&event.source_scene_id, &event.source_scene_revision) {
            let (scene, revision) = super::scenes::read_draft_source_in_conn(tx, id)?;
            (target_lineage.contains(&scene.branch_id)
                && super::scenes::promise_scene_receipt_matches(&scene, &revision, event)?)
            .then_some(id.as_str())
        } else {
            None
        };
    let published = mirror_promise_status_in_tx(
        tx,
        promise,
        event,
        scene_id,
        PromiseMirrorCorrection::Journal(predecessor),
    )?;
    let target_branch = &target_lineage[0];
    if let Some(published) = published
        && source_lineage.contains(target_branch)
        && (mirrored_promise_status_event(
            tx,
            project_id,
            source_branch,
            &promise.id,
            source_journal_id,
        )?
        .is_some()
            || load_source_map_entry_in_tx(
                tx,
                project_id,
                "narrative_promise",
                &format!("{}:journal-event:{source_journal_id}", promise.id),
                CANON_BACKFILL_MIGRATION_VERSION_V1,
            )?
            .is_some())
        && let Some(ancestor) = published
            .decisions
            .iter()
            .flat_map(|decision| &decision.events)
            .find(|event| event.predicate == "promise")
    {
        super::canon_events::append_canon_decision_in_tx(
            tx,
            AppendCanonDecisionInputV1 {
                project_id: project_id.clone(),
                branch_id: source_branch.to_owned(),
                resolve_active_descendant_branch: false,
                tier: CanonTier::Ratified,
                action: CanonPolicyAction::Ratify,
                actor: "system:branch_merge".into(),
                policy_version: CANON_POLICY_VERSION_V1.into(),
                source_revision_id: promise_promotion_mask_revision(&event.id),
                target_scene_id: None,
                replace_prior_scene_revisions: false,
                previous_decision_id: None,
                confidence_inputs: Vec::new(),
                reason: "keep the branch's own promise decision and manuscript evidence".into(),
                events: vec![promise_ancestor_copy_mask(&promise.id, &ancestor.event_id)],
            },
            timestamp_to_micros(chrono::Utc::now()),
        )?;
    }
    Ok(())
}

impl Repository {
    /// Promote only the source branch's accepted decisions on effective promises.
    pub(crate) async fn promote_promise_events(
        &self,
        project_id: &str,
        source_branch: &str,
        target_branch: &str,
        promise_ids: &[String],
        accepted_scenes: &[Scene],
    ) -> Result<()> {
        if source_branch == target_branch || promise_ids.is_empty() {
            return Ok(());
        }
        let project_id = project_id.to_owned();
        let source_branch = source_branch.to_owned();
        let target_branch = target_branch.to_owned();
        let promise_ids = promise_ids.to_vec();
        let accepted_scenes = accepted_scenes.to_vec();
        self.with_transaction(move |unit| {
            let tx = unit.raw_tx();
            let lineage = resolve_branch_lineage_in_conn(tx, Some(&project_id), &target_branch)?;
            let mirror = super::canon_cutover::canon_cutover_mode_in_conn(tx, &project_id)?.mirrors_writes();
            let mut select = tx.prepare_cached(&format!(
                "SELECT {NARRATIVE_PROMISE_COLUMNS} FROM narrative_promise WHERE id = ?1 AND project_id = ?2"
            ))?;
            let mut target_scene = tx.prepare_cached(
                "SELECT id FROM scene WHERE project_id = ?1 AND branch_id = ?2
                 AND book_number = ?3 AND chapter_number = ?4 AND scene_order = ?5",
            )?;
            for id in promise_ids {
                let mut promise = select.query_row([&id, &project_id], |row| NarrativePromise::try_from(row))?;
                if !lineage.contains(&promise.branch_id) {
                    continue;
                }
                let mut target_events = std::collections::HashMap::new();
                let mut source_events = Vec::new();
                for event in &promise.status_history {
                    let origin = super::narrative::promise_event_origin(&event.id).to_owned();
                    let branch = super::narrative::promise_event_branch(tx, &promise, event)?;
                    if branch.as_deref() == Some(&source_branch) {
                        source_events.push(event.clone());
                    }
                    if let Some(depth) = branch.and_then(|branch| lineage.iter().position(|id| *id == branch)) {
                        let current = target_events.entry(origin).or_insert_with(|| (depth, event.id.clone()));
                        if depth < current.0 {
                            *current = (depth, event.id.clone());
                        }
                    }
                }

                let original_len = promise.status_history.len();
                for mut event in source_events {
                    let origin = super::narrative::promise_event_origin(&event.id).to_owned();
                    if target_events.contains_key(&origin) {
                        continue;
                    }
                    if let Some(prior) = event.replaces_event_id.as_mut() {
                        let Some((_, target_id)) = target_events.get(super::narrative::promise_event_origin(prior)) else {
                            // The decision it corrects was outside the accepted history.
                            continue;
                        };
                        prior.clone_from(target_id);
                    }
                    if let Some(scene_id) = &event.source_scene_id {
                        let exists: bool = tx.query_row("SELECT EXISTS (SELECT 1 FROM scene WHERE id = ?1 AND project_id = ?2)", [scene_id, &project_id], |row| row.get(0))?;
                        if !exists {
                            continue;
                        }
                        let (source, revision) = super::scenes::read_draft_source_in_conn(tx, scene_id)?;
                        let mut visible_id = None;
                        for branch in &lineage {
                            visible_id = target_scene.query_row(
                                rusqlite::params![&project_id, branch, source.book_number, source.chapter_number, source.scene_order],
                                |row| row.get::<_, String>(0),
                            ).optional_inner()?;
                            if visible_id.is_some() {
                                break;
                            }
                        }
                        let Some(visible_id) = visible_id else { continue; };
                        if source.branch_id == source_branch {
                            if !accepted_scenes.iter().any(|scene| scene.id == source.id) {
                                continue;
                            }
                            let (target, target_revision) = super::scenes::read_draft_source_in_conn(tx, &visible_id)?;
                            require_merge_write(target.branch_id == target_branch
                                && Repository::scene_revision_fingerprint(&target) == Repository::scene_revision_fingerprint(&source), "promise evidence scene")?;
                            if let Some(recorded) = event.source_scene_revision.as_deref()
                                && super::scenes::promise_scene_receipt_matches(&source, &revision, &event)?
                            {
                                let target_receipt = super::scenes::rebind_promise_scene_receipt(
                                    tx, &target, target_revision, recorded,
                                )?;
                                event.source_scene_id = Some(visible_id);
                                event.source_scene_revision = Some(target_receipt);
                            }
                        } else if visible_id != *scene_id {
                            continue;
                        }
                    }

                    let source_journal_id = std::mem::replace(&mut event.id, format!("{origin}@promoted:{target_branch}"));
                    event.source_branch_id = Some(target_branch.clone());
                    target_events.insert(origin, (0, event.id.clone()));
                    promise.status_history.push(event.clone());
                    if mirror {
                        let scoped = super::narrative::scope_promise_history(tx, &lineage, promise.clone())?.promise;
                        mirror_promoted_promise(tx, &scoped, &lineage, &source_branch, &source_journal_id, &event)?;
                    }
                }
                if promise.status_history.len() == original_len {
                    continue;
                }
                let scoped = super::narrative::scope_promise_history(tx, &lineage, promise.clone())?.promise;
                let history = serde_json::to_string(&promise.status_history)?;
                let status = if promise.branch_id == target_branch { scoped.status } else { promise.status };
                let changed = tx.execute(
                    "UPDATE narrative_promise SET status_history = ?1, status = ?2 WHERE id = ?3 AND project_id = ?4",
                    rusqlite::params![&history, &status, &id, &project_id],
                )?;
                let saved = tx.query_row(
                    "SELECT status_history = ?1 AND status = ?2 FROM narrative_promise WHERE id = ?3 AND project_id = ?4",
                    rusqlite::params![&history, &status, &id, &project_id],
                    |row| row.get(0),
                )?;
                require_merge_write(changed == 1 && saved, "narrative_promise journal")?;
            }
            Ok(())
        }).await
    }

    // =========================================================================
    // Bible branch
    // =========================================================================

    pub async fn get_branch(&self, id: &str) -> Result<BibleBranch> {
        let id = id.to_string();
        let branch = self
            .inner
            .pool
            .read(move |conn| {
                let sql = format!("SELECT {BIBLE_BRANCH_COLUMNS} FROM bible_branch WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| BibleBranch::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("bible_branch not found"))?;
        Ok(branch)
    }

    /// Look up the active branch on a project, falling back to its 'main'
    /// branch if `active_branch_id` is NULL.
    pub async fn get_active_branch(&self, project_id: &str) -> Result<BibleBranch> {
        let project = self.get_project(project_id).await?;
        if let Some(branch_id) = project.active_branch_id.clone() {
            return self.get_branch(&branch_id).await;
        }
        let project_id = project_id.to_string();
        let branch = self
            .inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {BIBLE_BRANCH_COLUMNS} FROM bible_branch \
                     WHERE project_id = ?1 AND name = 'main'"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&project_id], |r| BibleBranch::try_from(r))
                    .optional_inner()
            })
            .await?
            .ok_or_else(|| anyhow!("no main branch for project"))?;
        Ok(branch)
    }

    pub async fn list_branches_by_project(&self, project_id: &str) -> Result<Vec<BibleBranch>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {BIBLE_BRANCH_COLUMNS} FROM bible_branch \
                     WHERE project_id = ?1 ORDER BY created_at"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| BibleBranch::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn create_branch(
        &self,
        project_id: &str,
        parent_branch_id: &str,
        name: &str,
        branch_type: &str,
        description: Option<String>,
    ) -> Result<BibleBranch> {
        let id = mint_id("bible_branch");
        let project_id = project_id.to_string();
        let parent_branch_id = parent_branch_id.to_string();
        let name = name.to_string();
        let branch_type = branch_type.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        let id_for_lookup = id.clone();
        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO bible_branch (id, project_id, parent_branch_id, name, status, \
                     branch_type, description, created_from_save_point_id, created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, 'active', ?5, ?6, NULL, ?7, ?7)",
                    rusqlite::params![
                        &id,
                        &project_id,
                        &parent_branch_id,
                        &name,
                        &branch_type,
                        &description,
                        now,
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_branch(&id_for_lookup).await
    }

    pub async fn switch_active_branch(&self, project_id: &str, branch_id: &str) -> Result<Project> {
        let project_id_owned = project_id.to_string();
        let branch_id_owned = branch_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "UPDATE project SET active_branch_id = ?1, updated_at = ?2 WHERE id = ?3",
                    rusqlite::params![&branch_id_owned, now, &project_id_owned],
                )?;
                Ok(())
            })
            .await?;
        self.get_project(project_id).await
    }

    /// Return the ancestor branch chain `[branch_id, parent_id, ..., main_id]`
    /// ordered from most specific (child) to least specific (`main`).
    pub async fn resolve_branch_lineage(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<String>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| resolve_branch_lineage_in_conn(conn, Some(&project_id), &branch_id))
            .await
    }

    /// True when `branch_id` equals `ancestor_branch_id` or inherits from it
    /// along the `parent_branch_id` chain (including fallback to `main`).
    pub async fn branch_inherits_from(
        &self,
        project_id: &str,
        branch_id: &str,
        ancestor_branch_id: &str,
    ) -> Result<bool> {
        let lineage = self.resolve_branch_lineage(project_id, branch_id).await?;
        Ok(lineage.iter().any(|b| b == ancestor_branch_id))
    }

    /// Resolve a project's active branch id without round-tripping through
    /// the full Project record. Useful when create_* helpers only need the
    /// branch_id string.
    pub(super) async fn active_branch_id(&self, project_id: &str) -> Result<String> {
        Ok(self.get_active_branch(project_id).await?.id)
    }

    /// Public version of [`Self::active_branch_id`] for service-layer callers.
    pub async fn active_branch_id_public(&self, project_id: &str) -> Result<String> {
        self.active_branch_id(project_id).await
    }

    // =========================================================================
    // Save point
    // =========================================================================

    pub async fn create_save_point(
        &self,
        project_id: &str,
        branch_id: &str,
        name: &str,
        description: Option<String>,
    ) -> Result<SavePoint> {
        let id = mint_id("save_point");
        let id_out = id.clone();
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let name = name.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO save_point (id, project_id, branch_id, name, description, \
                     snapshot_file_path, snapshot_format, snapshot_record_count, \
                     snapshot_created_at, snapshot_sha256, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, NULL, NULL, NULL, NULL, NULL, ?6)",
                    rusqlite::params![&id, &project_id, &branch_id, &name, &description, now],
                )?;
                Ok(())
            })
            .await?;
        self.get_save_point(&id_out).await
    }

    pub async fn get_save_point(&self, id: &str) -> Result<SavePoint> {
        self.find_save_point(id)
            .await?
            .ok_or_else(|| anyhow!("save_point not found"))
    }

    pub(crate) async fn find_save_point(&self, id: &str) -> Result<Option<SavePoint>> {
        let id = id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!("SELECT {SAVE_POINT_COLUMNS} FROM save_point WHERE id = ?1");
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row([&id], |r| SavePoint::try_from(r))
                    .optional_inner()
            })
            .await
    }

    pub async fn list_save_points_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<SavePoint>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {SAVE_POINT_COLUMNS} FROM save_point \
                     WHERE project_id = ?1 AND branch_id = ?2 \
                     ORDER BY created_at DESC"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map(rusqlite::params![&project_id, &branch_id], |r| {
                        SavePoint::try_from(r)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn delete_save_point(&self, save_point_id: &str) -> Result<()> {
        let id = save_point_id.to_string();
        self.inner
            .pool
            .write(move |conn| {
                let n = conn.execute("DELETE FROM save_point WHERE id = ?1", [&id])?;
                if n == 0 {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn update_save_point_snapshot(
        &self,
        save_point_id: &str,
        file_path: &str,
        format: &str,
        record_count: i64,
        sha256: &str,
    ) -> Result<SavePoint> {
        let save_point_id_owned = save_point_id.to_string();
        let file_path = file_path.to_string();
        let format = format.to_string();
        let sha256 = sha256.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                let n = conn.execute(
                    "UPDATE save_point SET snapshot_file_path = ?1, snapshot_format = ?2, \
                     snapshot_record_count = ?3, snapshot_created_at = ?4, snapshot_sha256 = ?5 \
                     WHERE id = ?6",
                    rusqlite::params![
                        &file_path,
                        &format,
                        record_count,
                        now,
                        &sha256,
                        &save_point_id_owned,
                    ],
                )?;
                if n == 0 {
                    return Err(rusqlite::Error::QueryReturnedNoRows);
                }
                Ok(())
            })
            .await?;
        self.get_save_point(save_point_id).await
    }

    // =========================================================================
    // Merge branch snapshot
    //
    // Ports the SurrealDB-era `merge_branch_snapshot` to SQLite. Writes the
    // mergeable slice of a source branch (scenes, character_state,
    // relates_to, pacing_tracker) into `target_branch_id`. The savepoint
    // composes with the service's writer transaction for a full branch merge.
    // The caller has already filtered out conflicting positions.
    //
    // Semantic note: scene/character_state/pacing_tracker rows are
    // re-stamped with the target branch's id and minted fresh primary keys.
    // Relationship edges (relates_to) reuse the source row's character ids
    // (in_id/out_id) — they're FK-constrained to `character(id)`, which is
    // a per-branch row in the SQLite schema. The caller is responsible for
    // ensuring those characters exist on the target branch (typical case:
    // both branches descend from the same parent main branch and share
    // characters).
    // =========================================================================

    /// Apply a pre-filtered set of source-branch rows onto `target_branch_id`
    /// in a single transaction. Mirrors `merge_branch_snapshot` from the
    /// SurrealDB-era repository (repository.rs:5414..5535 in 705b835^).
    pub async fn merge_branch_snapshot(
        &self,
        project_id: &str,
        target_branch_id: &str,
        source_scenes: &[Scene],
        source_states: &[CharacterState],
        source_relationships: &[RelatesTo],
        source_pacing: &[PacingTracker],
    ) -> Result<()> {
        self.merge_branch_snapshot_with_revisions(
            project_id,
            target_branch_id,
            source_scenes,
            source_states,
            source_relationships,
            source_pacing,
        )
        .await?;
        Ok(())
    }

    /// Carry accepted target scene revisions out of the writer for later publication.
    pub(crate) async fn merge_branch_snapshot_with_revisions(
        &self,
        project_id: &str,
        target_branch_id: &str,
        source_scenes: &[Scene],
        source_states: &[CharacterState],
        source_relationships: &[RelatesTo],
        source_pacing: &[PacingTracker],
    ) -> Result<Vec<Scene>> {
        let project_id = project_id.to_string();
        let target_branch_id = target_branch_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());

        // Materialize owned inputs so the move-closure can take them. Each
        // entry carries everything the INSERT/UPDATE statements need, plus
        // pre-serialized JSON blobs for the columns that store JSON.
        let scenes_owned = source_scenes.to_vec();

        struct StateRow {
            emotional_json: String,
            goals_json: String,
            status_json: String,
            notes_json: String,
            authored_fields: Option<String>,
        }
        // Preserve source precedence when accepted rows share one timestamp.
        // Restore can allocate new rowids after loading rows at distinct times.
        let mut states_owned = source_states.to_vec();
        states_owned.sort_by_key(|state| (state.created_at, state.rowid));
        let state_rows = states_owned
            .iter()
            .map(|s| {
                Ok(StateRow {
                    emotional_json: serde_json::to_string(&s.emotional_state)
                        .context("serializing character_state.emotional_state")?,
                    goals_json: serde_json::to_string(&s.goals)
                        .context("serializing character_state.goals")?,
                    status_json: serde_json::to_string(&s.status)
                        .context("serializing character_state.status")?,
                    notes_json: serde_json::to_string(&s.notes)
                        .context("serializing character_state.notes")?,
                    authored_fields: s
                        .authored_fields
                        .as_ref()
                        .map(serde_json::to_string)
                        .transpose()?,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        struct RelRow {
            source_branch_id: String,
            in_id: String,
            out_id: String,
            relationship_type: String,
            trust: i32,
            tension: i32,
            dynamics_json: String,
            reason: Option<String>,
            last_scene_id: Option<String>,
        }
        let rels_owned: Vec<RelRow> = source_relationships
            .iter()
            .map(|r| {
                Ok(RelRow {
                    source_branch_id: r.branch_id.clone(),
                    in_id: r.in_id.clone(),
                    out_id: r.out_id.clone(),
                    relationship_type: r.relationship_type.clone(),
                    trust: r.trust,
                    tension: r.tension,
                    dynamics_json: serde_json::to_string(&r.dynamics)
                        .context("serializing relates_to.dynamics")?,
                    reason: r.reason.clone(),
                    last_scene_id: r.last_scene_id.clone(),
                })
            })
            .collect::<Result<Vec<_>>>()?;

        struct TrackerRow {
            character_arc_id: String,
            per_book_budget_json: String,
            max_progress_per_chapter: Option<f64>,
            milestone_spacing: Option<i32>,
            sprint_allowance: Option<i32>,
            regression_budget: Option<f64>,
            current_progress: f64,
            budget_remaining: f64,
            velocity: String,
            status: String,
            next_milestone: Option<String>,
            warnings_json: String,
        }
        let trackers_owned: Vec<TrackerRow> = source_pacing
            .iter()
            .map(|t| {
                Ok(TrackerRow {
                    character_arc_id: t.character_arc_id.clone(),
                    per_book_budget_json: serde_json::to_string(&t.per_book_budget)
                        .context("serializing pacing_tracker.per_book_budget")?,
                    max_progress_per_chapter: t.max_progress_per_chapter,
                    milestone_spacing: t.milestone_spacing,
                    sprint_allowance: t.sprint_allowance,
                    regression_budget: t.regression_budget,
                    current_progress: t.current_progress,
                    budget_remaining: t.budget_remaining,
                    velocity: t.velocity.clone(),
                    status: t.status.clone(),
                    next_milestone: t.next_milestone.clone(),
                    warnings_json: serde_json::to_string(&t.warnings)
                        .context("serializing pacing_tracker.warnings")?,
                })
            })
            .collect::<Result<Vec<_>>>()?;

        self
            .with_transaction(move |unit| {
                let tx = unit.raw_tx();
                let mut accepted_revisions = Vec::new();
                let mut accepted_scene_ids = BTreeMap::new();

                // A legacy link may only know its scene's old ratings. Capture
                // the target's observations before replacing that scene.
                let mut replaced_state_history = BTreeMap::new();
                let mut replaced_state_slots = BTreeSet::new();
                let mut previous_states = tx.prepare_cached(&format!(
                    "SELECT {CHARACTER_STATE_COLUMNS} FROM character_state
                     WHERE project_id = ?1 AND branch_id = ?2 AND character_id = ?3
                       AND book_number = ?4 AND chapter_number = ?5 AND scene_order = ?6
                     ORDER BY rowid"
                ))?;
                for state in &states_owned {
                    let position = (state.book_number, state.chapter_number, state.scene_order);
                    if let std::collections::btree_map::Entry::Vacant(entry) =
                        replaced_state_history.entry((&state.character_id, position))
                    {
                        let mut previous = previous_states.query_map(
                            rusqlite::params![
                                &project_id,
                                &target_branch_id,
                                &state.character_id,
                                position.0,
                                position.1,
                                position.2,
                            ],
                            |row| CharacterState::try_from(row),
                        )?.peekable();
                        if previous.peek().is_some() {
                            replaced_state_slots.insert((&state.character_id, position));
                        }
                        entry.insert(super::drafting_sources::collect_replaced_state_history(tx, previous)?);
                    }
                }

                let mut inherited_fields = BTreeMap::new();
                if !replaced_state_slots.is_empty() {
                    for state in &states_owned {
                        let fields = super::drafting_sources::collect_inherited_state_fields(tx, state, |donor| {
                            donor.branch_id == target_branch_id
                                && replaced_state_slots.contains(&(
                                    &donor.character_id,
                                    (donor.book_number, donor.chapter_number, donor.scene_order),
                                ))
                        })?;
                        if !fields.is_empty() {
                            inherited_fields.insert(&state.id, fields);
                        }
                    }
                }

                // Existing target slots keep their identity, location and origin.
                // New slots have their own identity and retain the source location.
                for source in scenes_owned {
                    let position = (source.book_number, source.chapter_number, source.scene_order);
                    let (accepted, reason) = if let Some(prior) = unit.find_scene_by_natural_key_in_tx(
                        &project_id, &target_branch_id, position.0, position.1, position.2,
                    )? {
                        let next = SaveSceneDraftInput {
                            project_id: project_id.clone(),
                            book_number: position.0,
                            chapter_number: position.1,
                            scene_order: position.2,
                            full_text: source.full_text,
                            summary: source.summary,
                            content_rating: serde_json::from_value(Value::String(
                                source.content_rating,
                            ))?,
                            tone: source.tone,
                            ..Default::default()
                        };
                        let (scene, revised) = unit.replace_existing_scene_in_tx(&prior, &next)?;
                        if !revised {
                            accepted_scene_ids.insert(source.id, scene.id);
                            continue;
                        }
                        (scene, "scene_edit")
                    } else {
                        let new_id = mint_id_local("scene");
                        let inserted = tx.execute(
                            "INSERT INTO scene (id, project_id, branch_id, book_id, \
                             chapter_id, book_number, chapter_number, scene_order, \
                             full_text, summary, content_rating, tone, draft_origin, \
                             location_id, created_at, updated_at) \
                             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, \
                                     NULL, ?13, ?14, ?14)",
                            rusqlite::params![
                                &new_id,
                                &project_id,
                                &target_branch_id,
                                &source.book_id,
                                &source.chapter_id,
                                position.0,
                                position.1,
                                position.2,
                                &source.full_text,
                                &source.summary,
                                &source.content_rating,
                                &source.tone,
                                &source.location_id,
                                now,
                            ],
                        )?;
                        require_merge_write(inserted == 1, "scene")?;
                        let scene = unit.get_scene(&new_id)?;
                        require_merge_write(
                            scene.location_id == source.location_id && scene.draft_origin.is_none(),
                            "scene metadata",
                        )?;
                        (scene, "scene_create")
                    };
                    super::memory::invalidate_layered_memory_for_scene_in_conn(
                        tx, &project_id, &target_branch_id, &accepted.id, reason,
                    )?;
                    accepted_scene_ids.insert(source.id, accepted.id.clone());
                    accepted_revisions.push(accepted);
                }

                // SQLite can reuse rowids when deleting the latest snapshots.
                // Keep chronology monotonic across the replacement writes.
                let mut state_rowid: i64 = tx.query_row(
                    "SELECT COALESCE(MAX(rowid), 0) FROM character_state",
                    [],
                    |row| row.get(0),
                )?;
                let mut state_counts = BTreeMap::new();
                for (state, raw) in states_owned.iter().zip(&state_rows) {
                    let position = (state.book_number, state.chapter_number, state.scene_order);
                    let count = state_counts.entry((&state.character_id, position)).or_insert(0i64);
                    // The incoming snapshots replace the live slot. Keep its
                    // earlier observations in the incoming state's provenance.
                    let target_history = if *count == 0 {
                        tx.execute(
                            "DELETE FROM character_state
                             WHERE project_id = ?1 AND branch_id = ?2 AND character_id = ?3
                               AND book_number = ?4 AND chapter_number = ?5 AND scene_order = ?6",
                            rusqlite::params![
                                &project_id,
                                &target_branch_id,
                                &state.character_id,
                                state.book_number,
                                state.chapter_number,
                                state.scene_order,
                            ],
                        )?;
                        replaced_state_history.remove(&(&state.character_id, position))
                    } else {
                        None
                    };
                    *count += 1;
                    let mut scene_id = state.scene_id.as_deref();
                    let mut source = state.drafting_source.clone();
                    if let Some(original) = scene_id
                        && let Some(accepted) = accepted_scene_ids.get(original)
                        && original != accepted
                        && let Some(rehomed) = super::drafting_sources::rehome_character_state_source_in_conn(
                            tx, original, accepted, position, source.as_ref(),
                        )?
                    {
                        scene_id = Some(accepted);
                        source = Some(rehomed);
                    }
                    source = DraftingCueSource::with_merged_state_fields(
                        source, state, inherited_fields.remove(&state.id).unwrap_or_default(),
                    );
                    if let Some(history) = target_history {
                        source = DraftingCueSource::with_replaced_state_history(source, scene_id, history);
                    }
                    let drafting_source = source.as_ref().map(serde_json::to_string).transpose()?;
                    let new_id = mint_id_local("character_state");
                    state_rowid = state_rowid
                        .checked_add(1)
                        .context("character_state rowid exhausted")?;
                    let inserted = tx.execute(
                        "INSERT INTO character_state (id, project_id, branch_id, \
                         character_id, scene_id, book_number, chapter_number, \
                         scene_order, emotional_state, goals, status, notes, \
                         source_summary, created_at, drafting_source, authored_fields, rowid) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, \
                                 ?13, ?14, ?15, ?16, ?17)",
                        rusqlite::params![
                            &new_id,
                            &project_id,
                            &target_branch_id,
                            &state.character_id,
                            scene_id,
                            state.book_number,
                            state.chapter_number,
                            state.scene_order,
                            &raw.emotional_json,
                            &raw.goals_json,
                            &raw.status_json,
                            &raw.notes_json,
                            &state.source_summary,
                            now,
                            drafting_source,
                            raw.authored_fields,
                            state_rowid,
                        ],
                    )?;
                    let copied: bool = tx.query_row(
                        "SELECT COUNT(*) = ?17 AND COALESCE(SUM(
                            id = ?6 AND project_id = ?7 AND scene_id IS ?8
                            AND emotional_state = ?9 AND goals = ?10 AND status = ?11
                            AND notes = ?12 AND source_summary IS ?13 AND created_at = ?14
                            AND drafting_source IS ?15 AND authored_fields IS ?16 AND rowid = ?18
                         ), 0) = 1 FROM character_state
                         WHERE branch_id = ?1 AND character_id = ?2
                           AND book_number = ?3 AND chapter_number = ?4 AND scene_order = ?5",
                        rusqlite::params![
                            &target_branch_id, &state.character_id, state.book_number,
                            state.chapter_number, state.scene_order, &new_id, &project_id,
                            scene_id, &raw.emotional_json, &raw.goals_json,
                            &raw.status_json, &raw.notes_json, &state.source_summary, now,
                            drafting_source, raw.authored_fields, *count, state_rowid,
                        ],
                        |row| row.get(0),
                    )?;
                    require_merge_write(inserted == 1 && copied, "character_state")?;
                }

                // relates_to: DELETE-then-INSERT keyed by composite PK
                // (branch_id, in_id, out_id). Re-stamps branch_id to target.
                for rel in &rels_owned {
                    tx.execute(
                        "DELETE FROM relates_to \
                         WHERE branch_id = ?1 AND in_id = ?2 AND out_id = ?3",
                        rusqlite::params![&target_branch_id, &rel.in_id, &rel.out_id,],
                    )?;
                    let inserted = tx.execute(
                        "INSERT INTO relates_to (in_id, out_id, branch_id, \
                         relationship_type, trust, tension, dynamics, reason, \
                         last_scene_id, updated_at) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        rusqlite::params![
                            &rel.in_id,
                            &rel.out_id,
                            &target_branch_id,
                            &rel.relationship_type,
                            rel.trust,
                            rel.tension,
                            &rel.dynamics_json,
                            &rel.reason,
                            &rel.last_scene_id,
                            now,
                        ],
                    )?;
                    let copied: bool = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM relates_to
                         WHERE branch_id = ?1 AND in_id = ?2 AND out_id = ?3
                           AND relationship_type = ?4 AND trust = ?5 AND tension = ?6
                           AND dynamics = ?7 AND reason IS ?8 AND last_scene_id IS ?9
                           AND updated_at = ?10)",
                        rusqlite::params![
                            &target_branch_id, &rel.in_id, &rel.out_id, &rel.relationship_type,
                            rel.trust, rel.tension, &rel.dynamics_json, &rel.reason,
                            &rel.last_scene_id, now,
                        ],
                        |row| row.get(0),
                    )?;
                    require_merge_write(inserted == 1 && copied, "relates_to")?;
                    if rel.source_branch_id != target_branch_id {
                        let deltas = |branch: &str| -> rusqlite::Result<Vec<Vec<rusqlite::types::Value>>> {
                            let mut stmt = tx.prepare_cached(
                                "SELECT in_id, out_id, scene_id, source, book_number, chapter_number,
                                        scene_order, trust_delta, tension_delta, reason, updated_at
                                 FROM relationship_scene_delta WHERE branch_id = ?1
                                 AND ((in_id = ?2 AND out_id = ?3) OR (in_id = ?3 AND out_id = ?2))
                                 ORDER BY in_id, out_id, scene_id, source",
                            )?;
                            let columns = stmt.column_count();
                            stmt.query_map(rusqlite::params![branch, &rel.in_id, &rel.out_id], |row| {
                                (0..columns).map(|column| row.get(column)).collect()
                            })?.collect()
                        };
                        let expected = deltas(&rel.source_branch_id)?;
                        tx.execute(
                            "DELETE FROM relationship_scene_delta \
                             WHERE branch_id = ?1 \
                               AND ((in_id = ?2 AND out_id = ?3) OR (in_id = ?3 AND out_id = ?2))",
                            rusqlite::params![&target_branch_id, &rel.in_id, &rel.out_id],
                        )?;
                        tx.execute(
                            "INSERT OR REPLACE INTO relationship_scene_delta ( \
                                branch_id, in_id, out_id, scene_id, source, \
                                book_number, chapter_number, scene_order, \
                                trust_delta, tension_delta, reason, updated_at \
                             ) \
                             SELECT ?1, in_id, out_id, scene_id, source, \
                                    book_number, chapter_number, scene_order, \
                                    trust_delta, tension_delta, reason, updated_at \
                             FROM relationship_scene_delta \
                             WHERE branch_id = ?2 \
                               AND ((in_id = ?3 AND out_id = ?4) OR (in_id = ?4 AND out_id = ?3))",
                            rusqlite::params![
                                &target_branch_id,
                                &rel.source_branch_id,
                                &rel.in_id,
                                &rel.out_id,
                            ],
                        )?;
                        require_merge_write(deltas(&target_branch_id)? == expected, "relationship_scene_delta")?;
                    }
                }

                // pacing_tracker: DELETE-then-INSERT keyed by
                // (branch_id, character_arc_id). Re-stamps branch_id to target.
                for tracker in &trackers_owned {
                    tx.execute(
                        "DELETE FROM pacing_tracker \
                         WHERE branch_id = ?1 AND character_arc_id = ?2",
                        rusqlite::params![&target_branch_id, &tracker.character_arc_id],
                    )?;
                    let new_id = mint_id_local("pacing_tracker");
                    let inserted = tx.execute(
                        "INSERT INTO pacing_tracker (id, project_id, branch_id, \
                         character_arc_id, per_book_budget, max_progress_per_chapter, \
                         milestone_spacing, sprint_allowance, regression_budget, \
                         current_progress, budget_remaining, velocity, status, \
                         next_milestone, warnings, updated_at) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, \
                                 ?13, ?14, ?15, ?16)",
                        rusqlite::params![
                            &new_id,
                            &project_id,
                            &target_branch_id,
                            &tracker.character_arc_id,
                            &tracker.per_book_budget_json,
                            tracker.max_progress_per_chapter,
                            tracker.milestone_spacing,
                            tracker.sprint_allowance,
                            tracker.regression_budget,
                            tracker.current_progress,
                            tracker.budget_remaining,
                            &tracker.velocity,
                            &tracker.status,
                            &tracker.next_milestone,
                            &tracker.warnings_json,
                            now,
                        ],
                    )?;
                    let copied: bool = tx.query_row(
                        "SELECT EXISTS (SELECT 1 FROM pacing_tracker
                         WHERE id = ?1 AND project_id = ?2 AND branch_id = ?3 AND character_arc_id = ?4
                           AND per_book_budget = ?5 AND max_progress_per_chapter IS ?6
                           AND milestone_spacing IS ?7 AND sprint_allowance IS ?8 AND regression_budget IS ?9
                           AND current_progress = ?10 AND budget_remaining = ?11 AND velocity = ?12
                           AND status = ?13 AND next_milestone IS ?14 AND warnings = ?15 AND updated_at = ?16)",
                        rusqlite::params![
                            &new_id, &project_id, &target_branch_id, &tracker.character_arc_id,
                            &tracker.per_book_budget_json, tracker.max_progress_per_chapter,
                            tracker.milestone_spacing, tracker.sprint_allowance, tracker.regression_budget,
                            tracker.current_progress, tracker.budget_remaining, &tracker.velocity,
                            &tracker.status, &tracker.next_milestone, &tracker.warnings_json, now,
                        ],
                        |row| row.get(0),
                    )?;
                    require_merge_write(inserted == 1 && copied, "pacing_tracker")?;
                }

                Ok(accepted_revisions)
            })
            .await
    }

    pub(crate) async fn verify_merge_owners(
        &self,
        project: &str,
        branch: &str,
        table: &'static str,
        ids: &[String],
    ) -> Result<()> {
        if ids.is_empty() {
            return Ok(());
        }
        let project = project.to_owned();
        let branch = branch.to_owned();
        let ids = ids.to_vec();
        self.pool().read(move |conn| {
            let mut stmt = conn.prepare_cached(&format!(
                "SELECT EXISTS (SELECT 1 FROM {table} WHERE id = ?1 AND project_id = ?2 AND branch_id = ?3)"
            ))?;
            for id in &ids {
                let owns_row: bool = stmt.query_row([id, &project, &branch], |row| row.get(0))?;
                if !owns_row {
                    return Err(merge_write_error(format!("{table} {id} did not reach the merge target")));
                }
            }
            Ok(())
        }).await
    }

    // =========================================================================
    // Typed project-wide list_all_* helpers
    //
    // These mirror the existing `_by_project` / `_by_project_and_branch`
    // accessors but always span every branch on the project — the shape
    // `build_project_export_payload` needs to round-trip a full project
    // snapshot through the typed records (so timestamps serialize as
    // RFC-3339 strings rather than unix-micro integers).
    //
    // Each `SELECT` order is stable so the exported `tables.*` arrays are
    // deterministic across runs.
    // =========================================================================

    pub async fn list_all_save_points(&self, project_id: &str) -> Result<Vec<SavePoint>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {SAVE_POINT_COLUMNS} FROM save_point \
                     WHERE project_id = ?1 ORDER BY created_at DESC"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| SavePoint::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    /// Resolve the effective target branch for canon checks and writes anchored
    /// to a scene on `scene_branch_id`. If the project's active branch is
    /// `scene_branch_id` or a descendant branch that inherits from
    /// `scene_branch_id`, returns the active branch; otherwise returns
    /// `scene_branch_id`.
    pub async fn resolve_effective_scene_branch(
        &self,
        project_id: &str,
        scene_branch_id: &str,
    ) -> Result<String> {
        let project_id = project_id.to_string();
        let scene_branch_id = scene_branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                resolve_effective_scene_branch_in_conn(conn, &project_id, &scene_branch_id)
            })
            .await
    }
}
