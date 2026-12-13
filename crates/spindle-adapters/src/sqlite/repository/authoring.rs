use super::*;
use crate::sqlite::json_records::StoredPlannedScene;
use crate::sqlite::records::{
    AuthoringCheckpoint, AuthoringRun, AuthoringRunChapter, AuthoringRunScene,
};
use spindle_core::models::{
    AuthoringHandoffPlan, HostRevisionHandoff, planned_scene_location_and_rating,
};

use super::branch_restore::{BranchPreImage, full_commit};
use crate::sqlite::source_bridge::{SourceFileFingerprints, source_files_match};

#[derive(Clone, Debug)]
pub struct CheckpointKey {
    pub(crate) project_id: String,
    pub(crate) branch_id: String,
    run_id: String,
    book_number: i32,
    pub start_chapter: i32,
    pub end_chapter: i32,
    input_digest: String,
    database_digest: String,
    sampled_scene_ids: Vec<String>,
    source_files: SourceFileFingerprints,
}

pub struct CheckpointRecord {
    pub save_point_id: String,
    pub report_json: Option<String>,
}

impl CheckpointKey {
    pub(crate) fn with_source_file_fingerprints(
        mut self,
        source_files: SourceFileFingerprints,
    ) -> Result<Self> {
        self.input_digest = if source_files.is_empty() {
            self.database_digest.clone()
        } else {
            let inputs = serde_json::to_vec(&(
                "checkpoint-linked-sources-v1",
                &self.database_digest,
                &source_files,
            ))?;
            crate::sqlite::import::sha256_hex(&inputs)
        };
        self.source_files = source_files;
        Ok(self)
    }

    pub(crate) async fn verify_source_files(&self) -> Result<()> {
        anyhow::ensure!(
            source_files_match(&self.source_files).await?,
            "checkpoint linked source files changed; reload the run before retrying"
        );
        Ok(())
    }

    fn capture_matching_image(
        &self,
        conn: &rusqlite::Connection,
    ) -> Result<Option<BranchPreImage>> {
        let image = BranchPreImage::capture(conn, &self.project_id, Some(&self.branch_id))?;
        let matches =
            image.checkpoint_input_digest(conn, &self.sampled_scene_ids)? == self.database_digest;
        Ok(matches.then_some(image))
    }

    fn read(&self, conn: &rusqlite::Connection) -> rusqlite::Result<CheckpointRecord> {
        conn.query_row(
            "SELECT save_point_id, report_json FROM checkpoint_operation
             WHERE project_id = ?1 AND branch_id = ?2 AND run_id = ?3 AND book_number = ?4
               AND start_chapter = ?5 AND end_chapter = ?6 AND input_digest = ?7",
            rusqlite::params![
                self.project_id,
                self.branch_id,
                self.run_id,
                self.book_number,
                self.start_chapter,
                self.end_chapter,
                self.input_digest,
            ],
            |row| {
                Ok(CheckpointRecord {
                    save_point_id: row.get(0)?,
                    report_json: row.get(1)?,
                })
            },
        )
    }
}

/// Each guarded publication must validate its own input against the same
/// SQLite snapshot used to advance the run.
enum RunPublicationGuard {
    Artifact(Box<super::AuthoringArtifactGuard>),
    AdoptReview {
        chapter_number: i32,
        summary_id: String,
    },
    CheckpointCreation {
        key: Box<CheckpointKey>,
        save_point_id: String,
    },
    Redraft {
        chapter: i32,
        order: i32,
        source: Option<(String, i32)>,
    },
    AcceptedRevision(Box<super::AcceptedAuthoringRevision>),
    ContinuityBlock(Box<super::AuthoringArtifactGuard>),
    Handoff {
        chapter_number: i32,
        expected_plan: AuthoringHandoffPlan,
        pending_revision_operation: Option<String>,
        revision_source: Option<(String, String)>,
    },
    Checkpoint {
        sampled_reviews: Vec<(String, String)>,
        minimum_rounds: usize,
    },
}

impl Repository {
    pub(crate) async fn checkpoint_key(
        &self,
        project_id: &str,
        scope: &spindle_core::models::StandaloneCheckpoint,
    ) -> Result<CheckpointKey> {
        anyhow::ensure!(
            !scope.run_id.trim().is_empty()
                && scope.run_id.len() <= 128
                && scope.book_number > 0
                && scope.start_chapter > 0
                && scope.end_chapter >= scope.start_chapter,
            "invalid checkpoint run, book or chapter range"
        );
        let sampled_scene_ids = scope.sampled_scene_ids.clone().context("checkpoint client must support server-bound reports; upgrade spindle-harness and retry")?;
        anyhow::ensure!(
            !sampled_scene_ids.is_empty() && sampled_scene_ids.len() <= 3,
            "checkpoint must name between one and three sampled scenes"
        );
        let project_id = project_id.to_owned();
        let scope = scope.clone();
        self.inner
            .pool
            .read(move |conn| {
                Ok((|| {
                    let tx = conn.savepoint()?;
                    let image = BranchPreImage::capture(&tx, &project_id, Some(&scope.branch_id))?;
                    let database_digest = image.checkpoint_input_digest(&tx, &sampled_scene_ids)?;
                    Ok(CheckpointKey {
                        project_id,
                        branch_id: scope.branch_id,
                        run_id: scope.run_id,
                        book_number: scope.book_number,
                        start_chapter: scope.start_chapter,
                        end_chapter: scope.end_chapter,
                        input_digest: database_digest.clone(),
                        database_digest,
                        sampled_scene_ids,
                        source_files: Default::default(),
                    })
                })())
            })
            .await?
    }

    /// Source links read by the shallow scene-divergence check. Resolve paths
    /// on the pinned database snapshot, then read the files outside SQLite.
    pub(crate) async fn checkpoint_source_paths(&self, key: &CheckpointKey) -> Result<Vec<String>> {
        let key = key.clone();
        self.inner
            .pool
            .read(move |conn| {
                let mut stmt = conn.prepare_cached(
                    "SELECT DISTINCT link.source_path
                 FROM scene_source_link AS link JOIN scene ON scene.id = link.scene_id
                 WHERE link.project_id = ?1 AND scene.project_id = ?1
                   AND scene.branch_id = ?2 AND scene.book_number = ?3
                   AND scene.chapter_number BETWEEN ?4 AND ?5
                 ORDER BY link.source_path",
                )?;
                stmt.query_map(
                    rusqlite::params![
                        key.project_id,
                        key.branch_id,
                        key.book_number,
                        key.start_chapter,
                        key.end_chapter
                    ],
                    |row| row.get(0),
                )?
                .collect()
            })
            .await
    }

    pub(crate) async fn capture_checkpoint_pre_image(
        &self,
        key: &CheckpointKey,
    ) -> Result<BranchPreImage> {
        let key = key.clone();
        self.inner
            .pool
            .read(move |conn| {
                Ok((|| {
                    let tx = conn.savepoint()?;
                    key.capture_matching_image(&tx)?
                        .context("checkpoint inputs changed; reload the run before retrying")
                })())
            })
            .await?
    }

    pub(crate) async fn checkpoint_operation(
        &self,
        key: &CheckpointKey,
    ) -> Result<Option<CheckpointRecord>> {
        let key = key.clone();
        self.inner
            .pool
            .read(move |conn| key.read(conn).optional_inner())
            .await
    }

    /// A FULL commit keeps the reservation ahead of either filesystem write.
    /// Competing requests for this exact pre-image read the same durable ID.
    pub async fn begin_checkpoint(&self, key: &CheckpointKey) -> Result<CheckpointRecord> {
        let key = key.clone();
        let id = mint_id("save_point");
        self.inner
            .pool
            .write(move |conn| {
                Ok(full_commit(conn, |tx| {
                    tx.execute(
                        "INSERT INTO checkpoint_operation (
                             project_id, branch_id, run_id, book_number,
                             start_chapter, end_chapter, input_digest, save_point_id
                         ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)
                         ON CONFLICT (
                             project_id, branch_id, run_id, book_number,
                             start_chapter, end_chapter, input_digest
                         ) DO NOTHING",
                        rusqlite::params![
                            key.project_id,
                            key.branch_id,
                            key.run_id,
                            key.book_number,
                            key.start_chapter,
                            key.end_chapter,
                            key.input_digest,
                            id,
                        ],
                    )?;
                    Ok(key.read(tx)?)
                }))
            })
            .await?
    }

    /// Freeze the first report body. Retrying publication writes the exact
    /// same immutable report even after a crash between rename and DB commit.
    pub(crate) async fn stage_checkpoint_report(
        &self,
        key: &CheckpointKey,
        save_point_id: &str,
        report: Option<String>,
    ) -> Result<String> {
        let key = key.clone();
        let save_point_id = save_point_id.to_owned();
        self.inner
            .pool
            .write(move |conn| {
                Ok(full_commit(conn, |tx| {
                    anyhow::ensure!(
                        key.capture_matching_image(tx)?.is_some(),
                        "checkpoint inputs changed before report publication; reload the run before retrying"
                    );
                    let operation = key.read(tx)?;
                    anyhow::ensure!(operation.save_point_id == save_point_id, "checkpoint reservation changed");
                    if let Some(staged) = operation.report_json {
                        return Ok(staged);
                    }
                    Ok(tx.query_row(
                        "UPDATE checkpoint_operation SET report_json = ?1
                         WHERE save_point_id = ?2 RETURNING report_json",
                        rusqlite::params![report.context("checkpoint report inputs were not prepared")?, save_point_id],
                        |row| row.get(0),
                    )?)
                }))
            })
            .await?
    }

    // === Authoring-run event journal (ADR 0002, migration V0027) ===========
    //
    // Append-only: `append_run_event` + `list_run_events` are the entire API.
    // There is deliberately NO update or delete method — the journal is
    // immutable history (ADR D1). Cascade delete rides the run's own lifecycle.

    /// Append one event to a run's journal, assigning the next dense 1-based
    /// `seq` for that run, and return it (the SSE resume token — ADR D3.4).
    ///
    /// **Seq density under the connection discipline.** All writes serialize
    /// through the pool's single dedicated writer thread (see [`SqlitePool`]):
    /// no two `write` closures ever run concurrently. So computing
    /// `MAX(seq)+1` and inserting inside ONE closure is race-free — the read
    /// and the insert are one atomic unit on the sole writer. Concurrent
    /// `authoring_execute_next` calls for the same run are additionally
    /// serialized a layer up by the MCP per-project tool lock, but even without
    /// that lock the single-writer guarantee alone makes `seq` dense and
    /// unique. Because there is no genuine race, no UNIQUE-violation retry is
    /// warranted (the `UNIQUE(authoring_run_id, seq)` constraint remains as an
    /// integrity guard, not a contention path).
    pub async fn append_run_event(
        &self,
        run_id: &str,
        kind: &str,
        payload: serde_json::Value,
    ) -> Result<i64> {
        let run_id = run_id.to_string();
        let kind = kind.to_string();
        let payload_str =
            serde_json::to_string(&payload).context("serializing run-event payload")?;
        let id = mint_id("authoring_run_event");
        self.inner
            .pool
            .write(move |conn| {
                // Single-writer discipline: this MAX + INSERT is one atomic unit
                // on the sole writer thread, so the assigned seq is dense.
                let next_seq: i64 = conn.query_row(
                    "SELECT COALESCE(MAX(seq), 0) + 1 FROM authoring_run_event \
                     WHERE authoring_run_id = ?1",
                    [&run_id],
                    |row| row.get(0),
                )?;
                let now = timestamp_to_micros(chrono::Utc::now());
                conn.execute(
                    "INSERT INTO authoring_run_event \
                     (id, authoring_run_id, seq, kind, payload, created_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
                    rusqlite::params![id, run_id, next_seq, kind, payload_str, now],
                )?;
                Ok(next_seq)
            })
            .await
    }

    /// List a run's journal events in ascending `seq` order. `after_seq`
    /// replays only rows with `seq > after_seq` (the `Last-Event-ID`+1 resume
    /// path — ADR D4); `limit` caps the returned window.
    pub async fn list_run_events(
        &self,
        run_id: &str,
        after_seq: Option<i64>,
        limit: Option<usize>,
    ) -> Result<Vec<crate::sqlite::records::StoredRunEvent>> {
        let run_id = run_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let mut clauses = String::from("authoring_run_id = ?1");
                let mut binds: Vec<Box<dyn rusqlite::ToSql>> = vec![Box::new(run_id)];
                if let Some(after) = after_seq {
                    clauses.push_str(&format!(" AND seq > ?{}", binds.len() + 1));
                    binds.push(Box::new(after));
                }
                let mut sql = format!(
                    "SELECT {} FROM authoring_run_event WHERE {clauses} ORDER BY seq",
                    crate::sqlite::records::AUTHORING_RUN_EVENT_COLUMNS
                );
                if let Some(limit) = limit {
                    sql.push_str(&format!(" LIMIT {}", limit as i64));
                }
                let mut stmt = conn.prepare_cached(&sql)?;
                let bind_refs: Vec<&dyn rusqlite::ToSql> =
                    binds.iter().map(|b| b.as_ref()).collect();
                let rows = stmt
                    .query_map(bind_refs.as_slice(), |r| {
                        crate::sqlite::records::StoredRunEvent::try_from(r)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }
    pub async fn save_authoring_run(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
    ) -> Result<()> {
        let directives_json = serde_json::to_string(&run.editorial_directives)
            .context("serializing editorial directives")?;
        let created_at_micros = super::row::timestamp_to_micros(run.created_at);
        let updated_at_micros = super::row::timestamp_to_micros(run.updated_at);

        let mut scene_data = Vec::new();
        for sc in scenes {
            let char_ids_json =
                serde_json::to_string(&sc.character_ids).context("serializing character_ids")?;
            let research_tags_json =
                serde_json::to_string(&sc.research_tags).context("serializing research_tags")?;
            let diagnostics_json = sc
                .draft_diagnostics
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .context("serializing draft diagnostics")?;
            scene_data.push((sc, char_ids_json, research_tags_json, diagnostics_json));
        }

        self.inner
            .pool
            .write(move |conn| {
                let tx = conn.savepoint()?;

                // Upsert IN PLACE (ON CONFLICT DO UPDATE), NOT `INSERT OR
                // REPLACE`. `INSERT OR REPLACE` is a DELETE+INSERT of the run
                // row, which fires the `authoring_run_event` ON DELETE CASCADE
                // and would wipe the run's event journal (V0027) on every state
                // save. An in-place update leaves child rows untouched.
                // `created_at` is preserved from the existing row on conflict.
                tx.execute(
                    "INSERT INTO authoring_run (
                    id, project_id, active_branch_id, book_number, start_chapter, end_chapter,
                    checkpoint_interval, last_checkpoint_end_chapter, artifacts_dir,
                    editorial_directives, status, created_at, updated_at, mining_policy,
                    max_revise_attempts, checkpoint_policy, replan_policy, draft_mode
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                ON CONFLICT(id) DO UPDATE SET
                    project_id = excluded.project_id,
                    active_branch_id = excluded.active_branch_id,
                    book_number = excluded.book_number,
                    start_chapter = excluded.start_chapter,
                    end_chapter = excluded.end_chapter,
                    checkpoint_interval = excluded.checkpoint_interval,
                    last_checkpoint_end_chapter = excluded.last_checkpoint_end_chapter,
                    artifacts_dir = excluded.artifacts_dir,
                    editorial_directives = excluded.editorial_directives,
                    status = excluded.status,
                    updated_at = MAX(authoring_run.updated_at + 1, excluded.updated_at),
                    mining_policy = excluded.mining_policy,
                    max_revise_attempts = excluded.max_revise_attempts,
                    checkpoint_policy = excluded.checkpoint_policy,
                    replan_policy = excluded.replan_policy,
                    draft_mode = excluded.draft_mode",
                    rusqlite::params![
                        run.id,
                        run.project_id,
                        run.active_branch_id,
                        run.book_number,
                        run.start_chapter,
                        run.end_chapter,
                        run.checkpoint_interval,
                        run.last_checkpoint_end_chapter,
                        run.artifacts_dir,
                        directives_json,
                        run.status,
                        created_at_micros,
                        updated_at_micros,
                        run.mining_policy,
                        run.max_revise_attempts,
                        run.checkpoint_policy,
                        run.replan_policy,
                        run.draft_mode,
                    ],
                )?;

                tx.execute(
                    "DELETE FROM authoring_checkpoint WHERE authoring_run_id = ?1",
                    [&run.id],
                )?;
                tx.execute(
                    "DELETE FROM authoring_run_chapter WHERE authoring_run_id = ?1",
                    [&run.id],
                )?;

                for ch in chapters {
                    tx.execute(
                        "INSERT INTO authoring_run_chapter (
                        authoring_run_id, chapter_number, planned, synopsis, pov_character_id,
                        status, summary_saved, summary_artifact_path, replan_status, replan_detail
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                        rusqlite::params![
                            ch.authoring_run_id,
                            ch.chapter_number,
                            ch.planned as i32,
                            ch.synopsis,
                            ch.pov_character_id,
                            ch.status,
                            ch.summary_saved as i32,
                            ch.summary_artifact_path,
                            ch.replan_status,
                            ch.replan_detail,
                        ],
                    )?;
                }

                for (sc, char_ids_json, research_tags_json, diagnostics_json) in scene_data {
                    tx.execute(
                        "INSERT INTO authoring_run_scene (
                        authoring_run_id, chapter_number, scene_order, character_ids, location_id,
                        content_rating, tone, source_path, phase, scene_id, scene_artifact_path,
                        draft_diagnostics, blocked_reason, research_required, research_tags,
                        explicit_query, mine_status, mine_detail, verify_status, verify_detail,
                        revise_attempts, last_finding_fingerprint, replacement_for_revision
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
                        rusqlite::params![
                            sc.authoring_run_id,
                            sc.chapter_number,
                            sc.scene_order,
                            char_ids_json,
                            sc.location_id,
                            sc.content_rating,
                            sc.tone,
                            sc.source_path,
                            sc.phase,
                            sc.scene_id,
                            sc.scene_artifact_path,
                            diagnostics_json,
                            sc.blocked_reason,
                            sc.research_required.map(|required| required as i32),
                            research_tags_json,
                            sc.explicit_query,
                            sc.mine_status,
                            sc.mine_detail,
                            sc.verify_status,
                            sc.verify_detail,
                            sc.revise_attempts,
                            sc.last_finding_fingerprint,
                            sc.replacement_for_revision,
                        ],
                    )?;
                }

                for cp in checkpoints {
                    // Persist the pending-manual scene ids as a JSON array, or
                    // NULL when there are none (NULL reads back as the empty
                    // list — the no-fallback / pre-upgrade case). Ids only.
                    let pending_manual_json = if cp.pending_manual_scene_ids.is_empty() {
                        None
                    } else {
                        Some(
                            serde_json::to_string(&cp.pending_manual_scene_ids)
                                .expect("serializing pending_manual_scene_ids"),
                        )
                    };
                    tx.execute(
                        "INSERT INTO authoring_checkpoint (
                        authoring_run_id, start_chapter, end_chapter, save_point_id, status,
                        report_artifact_path, auto_outcome, pending_manual_scene_ids
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                        rusqlite::params![
                            cp.authoring_run_id,
                            cp.start_chapter,
                            cp.end_chapter,
                            cp.save_point_id,
                            cp.status,
                            cp.report_artifact_path,
                            cp.auto_outcome,
                            pending_manual_json,
                        ],
                    )?;
                }

                tx.commit()?;
                Ok(())
            })
            .await
    }

    /// Re-seed any non-completed authoring run's chapter and scene rows when a
    /// plan amendment rewrites an undrafted chapter inside the run's range.
    ///
    /// `scenes` carries `(original_scene_order, amended_scene)` in the new
    /// 1..=n spine order so surviving scenes preserve their existing run metadata
    /// (`tone`, `source_path`, and fallback `location_id` / `content_rating`),
    /// while newly inserted scenes (`None`) inherit fallback `location_id` /
    /// `content_rating` / `character_ids` from the chapter's existing run scenes
    /// when omitted on the plan scene.
    #[allow(clippy::too_many_arguments)]
    pub async fn reseed_authoring_runs_for_chapter_plan(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
        synopsis: &str,
        pov_character_id: Option<&str>,
        scenes: &[(Option<i32>, spindle_core::models::PlanChapterSceneInput)],
        plan_revision: i64,
    ) -> Result<usize> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let synopsis = synopsis.to_string();
        let pov_character_id = pov_character_id.map(str::to_string);
        let scenes = scenes.to_vec();
        let updated_at_micros = timestamp_to_micros(chrono::Utc::now());

        self.inner
            .pool
            .write(move |conn| {
                let tx = conn.savepoint()?;
                let current_revision: Option<i64> = tx
                    .query_row(
                        "SELECT COALESCE(plan_revision, 0) FROM chapter_plan
                         WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4",
                        rusqlite::params![&project_id, &branch_id, book_number, chapter_number],
                        |row| row.get(0),
                    )
                    .optional_inner()?;
                if current_revision != Some(plan_revision) {
                    return Ok(0);
                }
                let runs: Vec<String> = {
                    let mut stmt = tx.prepare_cached(
                        "SELECT id FROM authoring_run
                         WHERE project_id = ?1
                           AND active_branch_id = ?2
                           AND book_number = ?3
                           AND start_chapter <= ?4
                           AND end_chapter >= ?4
                           AND status != 'completed'",
                    )?;
                    let rows = stmt.query_map(
                        rusqlite::params![&project_id, &branch_id, book_number, chapter_number],
                        |row| row.get(0),
                    )?;
                    rows.collect::<rusqlite::Result<Vec<_>>>()?
                };

                let ch_sql = format!(
                    "SELECT {} FROM authoring_run_chapter WHERE authoring_run_id = ?1 AND chapter_number = ?2",
                    super::records::AUTHORING_RUN_CHAPTER_COLUMNS
                );
                let sc_sql = format!(
                    "SELECT {} FROM authoring_run_scene WHERE authoring_run_id = ?1 AND chapter_number = ?2 ORDER BY scene_order",
                    super::records::AUTHORING_RUN_SCENE_COLUMNS
                );

                let mut reseeded_runs = 0usize;
                for run_id in runs {
                    let ch_opt: Option<super::records::AuthoringRunChapter> = {
                        let mut stmt = tx.prepare_cached(&ch_sql)?;
                        stmt.query_row(rusqlite::params![&run_id, chapter_number], |r| {
                            super::records::AuthoringRunChapter::try_from(r)
                        })
                        .optional_inner()?
                    };
                    let Some(existing_ch) = ch_opt else {
                        continue;
                    };
                    if existing_ch.summary_saved {
                        continue;
                    }

                    let existing_scenes: Vec<super::records::AuthoringRunScene> = {
                        let mut stmt = tx.prepare_cached(&sc_sql)?;
                        let rows = stmt.query_map(rusqlite::params![&run_id, chapter_number], |r| {
                            super::records::AuthoringRunScene::try_from(r)
                        })?;
                        rows.collect::<rusqlite::Result<Vec<_>>>()?
                    };
                    if existing_scenes
                        .iter()
                        .any(|sc| sc.phase != "pending" || sc.scene_id.is_some())
                    {
                        continue;
                    }

                    let superseded_handoff_rev = existing_scenes.iter().find_map(|sc| {
                        let diag = sc.draft_diagnostics.as_ref()?;
                        diag.get("handoff_plan_revision")
                            .and_then(|v| v.as_i64())
                            .filter(|&rev| rev < plan_revision)
                            .or_else(|| {
                                diag.get("superseded_handoff_plan_revision")
                                    .and_then(|v| v.as_i64())
                            })
                    });
                    let mut reseeded_diagnostics = serde_json::Map::new();
                    if let Some(revision) = superseded_handoff_rev {
                        reseeded_diagnostics.insert(
                            "superseded_handoff_plan_revision".to_owned(),
                            revision.into(),
                        );
                    }

                    tx.execute(
                        "UPDATE authoring_run_chapter
                         SET planned = 1,
                             synopsis = ?1,
                             pov_character_id = ?2
                         WHERE authoring_run_id = ?3 AND chapter_number = ?4",
                        rusqlite::params![&synopsis, &pov_character_id, &run_id, chapter_number],
                    )?;

                    tx.execute(
                        "DELETE FROM authoring_run_scene WHERE authoring_run_id = ?1 AND chapter_number = ?2",
                        rusqlite::params![&run_id, chapter_number],
                    )?;

                    for (orig_order, plan_scene) in &scenes {
                        let prior = orig_order
                            .and_then(|ord| existing_scenes.iter().find(|s| s.scene_order == ord));
                        let mut diagnostics = reseeded_diagnostics.clone();
                        if let Some(plan) = prior
                            .and_then(|scene| scene.draft_diagnostics.as_ref())
                            .and_then(|diagnostics| diagnostics.get("handoff_plan"))
                        {
                            diagnostics.insert("handoff_plan".to_owned(), plan.clone());
                        }
                        let reseeded_diag_json = (!diagnostics.is_empty())
                            .then(|| serde_json::Value::Object(diagnostics).to_string());
                        let fallback = prior.or_else(|| existing_scenes.first());
                        let character_ids = if !plan_scene.character_ids.is_empty() {
                            plan_scene.character_ids.clone()
                        } else if let Some(fb) = fallback {
                            fb.character_ids.clone()
                        } else if let Some(pov) = pov_character_id.as_ref() {
                            vec![pov.clone()]
                        } else {
                            Vec::new()
                        };
                        let (planned_location, planned_rating) = planned_scene_location_and_rating(
                            plan_scene.location_id.as_deref(),
                            plan_scene.content_rating.as_ref(),
                            &plan_scene.summary,
                            &plan_scene.purpose,
                        );
                        let location_id = planned_location
                            .or_else(|| fallback.map(|s| s.location_id.clone()))
                            .unwrap_or_default();
                        let content_rating = planned_rating
                            .map(|r| r.as_str().to_string())
                            .or_else(|| fallback.map(|s| s.content_rating.clone()))
                            .unwrap_or_else(|| "general".to_string());
                        let tone = prior.and_then(|s| s.tone.clone());
                        let source_path = prior.and_then(|s| s.source_path.clone());
                        let char_ids_json = serde_json::to_string(&character_ids)
                            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                        let research_tags_json = serde_json::to_string(&plan_scene.research_tags)
                            .map_err(|e| rusqlite::Error::ToSqlConversionFailure(Box::new(e)))?;
                        // Reseeding detaches the old generation. The draft executor
                        // selects a new one after publishing it under the current plan.
                        tx.execute(
                            "INSERT INTO authoring_run_scene (
                                authoring_run_id, chapter_number, scene_order, character_ids, location_id,
                                content_rating, tone, source_path, phase, scene_id, scene_artifact_path,
                                draft_diagnostics, blocked_reason, research_required, research_tags,
                                explicit_query, mine_status, mine_detail, verify_status, verify_detail,
                                revise_attempts, last_finding_fingerprint
                            ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'pending', NULL, NULL, ?9, NULL, ?10, ?11, ?12, NULL, NULL, NULL, NULL, 0, NULL)",
                            rusqlite::params![
                                &run_id,
                                chapter_number,
                                plan_scene.scene_order,
                                char_ids_json,
                                location_id,
                                content_rating,
                                tone,
                                source_path,
                                reseeded_diag_json,
                                plan_scene.research_required.map(|required| required as i32),
                                research_tags_json,
                                plan_scene.explicit_query,
                            ],
                        )?;
                    }

                    tx.execute(
                        "UPDATE authoring_run SET updated_at = MAX(updated_at + 1, ?1) WHERE id = ?2",
                        rusqlite::params![updated_at_micros, &run_id],
                    )?;
                    reseeded_runs += 1;
                }

                tx.commit()?;

                Ok(reseeded_runs)
            })
            .await
    }

    /// Select a durably published report generation only while the prior
    /// checkpoint report is still current. The digest is in the new path.
    pub async fn publish_authoring_checkpoint_report(
        &self,
        run_id: &str,
        start_chapter: i32,
        end_chapter: i32,
        previous_path: &str,
        published_path: &str,
    ) -> Result<bool> {
        let run_id = run_id.to_owned();
        let previous_path = previous_path.to_owned();
        let published_path = published_path.to_owned();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner.pool.write(move |conn| {
            let tx = conn.savepoint()?;
            let changed = tx.execute(
                "UPDATE authoring_checkpoint SET report_artifact_path = ?1
                 WHERE authoring_run_id = ?2 AND start_chapter = ?3 AND end_chapter = ?4
                 AND report_artifact_path = ?5",
                rusqlite::params![published_path, run_id, start_chapter, end_chapter, previous_path],
            )?;
            if changed == 1 {
                tx.execute("UPDATE authoring_run SET updated_at = MAX(updated_at + 1, ?1) WHERE id = ?2",
                    rusqlite::params![now, run_id])?;
            }
            tx.commit()?;
            Ok(changed == 1)
        }).await
    }

    #[allow(clippy::type_complexity)]
    pub async fn get_authoring_run_with_plan_revisions(
        &self,
        run_id: &str,
    ) -> Result<
        Option<(
            super::records::AuthoringRun,
            Vec<super::records::AuthoringRunChapter>,
            Vec<super::records::AuthoringRunScene>,
            Vec<super::records::AuthoringCheckpoint>,
            i64,
            std::collections::BTreeMap<i32, i64>,
        )>,
    > {
        let run_id = run_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let run_sql = format!(
                    "SELECT {} FROM authoring_run WHERE id = ?1",
                    super::records::AUTHORING_RUN_COLUMNS
                );
                let mut run_stmt = conn.prepare_cached(&run_sql)?;
                let run_pair: Option<(super::records::AuthoringRun, i64)> = run_stmt
                    .query_row([&run_id], |r| {
                        Ok((
                            super::records::AuthoringRun::try_from(r)?,
                            r.get::<_, i64>(12)?,
                        ))
                    })
                    .optional_inner()?;
                let Some((run, raw_updated_at)) = run_pair else {
                    return Ok(None);
                };

                let ch_sql = format!(
                    "SELECT {} FROM authoring_run_chapter WHERE authoring_run_id = ?1 ORDER BY chapter_number",
                    super::records::AUTHORING_RUN_CHAPTER_COLUMNS
                );
                let mut ch_stmt = conn.prepare_cached(&ch_sql)?;
                let chapters = ch_stmt
                    .query_map([&run_id], |r| super::records::AuthoringRunChapter::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;

                let sc_sql = format!(
                    "SELECT {} FROM authoring_run_scene WHERE authoring_run_id = ?1 ORDER BY chapter_number, scene_order",
                    super::records::AUTHORING_RUN_SCENE_COLUMNS
                );
                let mut sc_stmt = conn.prepare_cached(&sc_sql)?;
                let scenes = sc_stmt
                    .query_map([&run_id], |r| super::records::AuthoringRunScene::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;

                let cp_sql = format!(
                    "SELECT {} FROM authoring_checkpoint WHERE authoring_run_id = ?1 ORDER BY start_chapter",
                    super::records::AUTHORING_CHECKPOINT_COLUMNS
                );
                let mut cp_stmt = conn.prepare_cached(&cp_sql)?;
                let checkpoints = cp_stmt
                    .query_map([&run_id], |r| super::records::AuthoringCheckpoint::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;

                let mut rev_stmt = conn.prepare_cached(
                    "SELECT chapter_number, COALESCE(plan_revision, 0)
                     FROM chapter_plan
                     WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3",
                )?;
                let plan_revisions = rev_stmt
                    .query_map(
                        rusqlite::params![&run.project_id, &run.active_branch_id, run.book_number],
                        |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i64>(1)?)),
                    )?
                    .collect::<rusqlite::Result<std::collections::BTreeMap<i32, i64>>>()?;

                Ok(Some((
                    run,
                    chapters,
                    scenes,
                    checkpoints,
                    raw_updated_at,
                    plan_revisions,
                )))
            })
            .await
    }

    pub async fn try_save_authoring_run_handoff(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
    ) -> Result<bool> {
        self.try_publish_authoring_run(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            None,
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn try_publish_authoring_run(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        artifact_guard: Option<super::AuthoringArtifactGuard>,
    ) -> Result<bool> {
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            artifact_guard.map(|guard| RunPublicationGuard::Artifact(Box::new(guard))),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn try_publish_authoring_review(
        &self,
        run: AuthoringRun,
        chapters: Vec<AuthoringRunChapter>,
        scenes: Vec<AuthoringRunScene>,
        checkpoints: Vec<AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        chapter_number: i32,
        summary_id: String,
    ) -> Result<bool> {
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            Some(RunPublicationGuard::AdoptReview {
                chapter_number,
                summary_id,
            }),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn try_publish_authoring_checkpoint(
        &self,
        run: AuthoringRun,
        chapters: Vec<AuthoringRunChapter>,
        scenes: Vec<AuthoringRunScene>,
        checkpoints: Vec<AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        key: CheckpointKey,
        save_point_id: String,
    ) -> Result<bool> {
        key.verify_source_files().await?;
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            Some(RunPublicationGuard::CheckpointCreation {
                key: Box::new(key),
                save_point_id,
            }),
        )
        .await
    }

    /// Publish an acknowledged revision and retire any competing host handoff together.
    #[allow(clippy::too_many_arguments)]
    pub async fn try_publish_accepted_authoring_revision(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        guard: super::AcceptedAuthoringRevision,
    ) -> Result<bool> {
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            Some(RunPublicationGuard::AcceptedRevision(Box::new(guard))),
        )
        .await
    }

    /// Persist a continuity diagnosis against the exact plan and artifact selection it read.
    #[allow(clippy::too_many_arguments)]
    pub async fn try_publish_authoring_continuity_block(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        guard: super::AuthoringArtifactGuard,
    ) -> Result<bool> {
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            Some(RunPublicationGuard::ContinuityBlock(Box::new(guard))),
        )
        .await
    }

    /// Publish checkpoint approval only while the sampled evidence still
    /// matches live prose, in the same write transaction as the checkpoint.
    #[allow(clippy::too_many_arguments)]
    pub async fn try_save_authoring_checkpoint_review(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        sampled_reviews: Vec<(String, String)>,
        minimum_rounds: usize,
    ) -> Result<bool> {
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            Some(RunPublicationGuard::Checkpoint {
                sampled_reviews,
                minimum_rounds,
            }),
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    pub async fn try_issue_authoring_run_handoff(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        handoff_plan: (i32, AuthoringHandoffPlan),
    ) -> Result<bool> {
        self.try_issue_authoring_revision_handoff(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            handoff_plan,
            None,
            None,
        )
        .await
    }

    /// A routed revision can be accepted after the host reads the run snapshot
    /// without changing the run revision. Check that receipt and the exact
    /// source read for this host offer in the handoff transaction.
    #[allow(clippy::too_many_arguments)]
    pub async fn try_issue_authoring_revision_handoff(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        (chapter_number, expected_plan): (i32, AuthoringHandoffPlan),
        pending_revision_operation: Option<String>,
        revision_source: Option<(String, String)>,
    ) -> Result<bool> {
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            Some(RunPublicationGuard::Handoff {
                chapter_number,
                expected_plan,
                pending_revision_operation,
                revision_source,
            }),
        )
        .await
    }

    /// Issue an explicit replacement against the exact manuscript placement
    /// observed by the operator, in the same transaction as the run change.
    #[allow(clippy::too_many_arguments)]
    pub async fn try_request_authoring_redraft(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        chapter: i32,
        order: i32,
        source: Option<(String, i32)>,
    ) -> Result<bool> {
        self.try_publish_authoring_run_checked(
            run,
            chapters,
            scenes,
            checkpoints,
            expected_run_updated_at,
            expected_plan_revisions,
            Some(RunPublicationGuard::Redraft {
                chapter,
                order,
                source,
            }),
        )
        .await
    }

    pub async fn list_authoring_scene_sources(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
    ) -> Result<Vec<records::AuthoringSceneSource>> {
        let (project_id, branch_id) = (project_id.to_owned(), branch_id.to_owned());
        self.inner.pool.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT s.id, s.chapter_number, s.scene_order, COALESCE(r.replacement_revision, 0), r.run_id
                 FROM scene s LEFT JOIN authoring_scene_revision r ON r.scene_id = s.id
                 WHERE s.project_id = ?1 AND s.branch_id = ?2 AND s.book_number = ?3",
            )?;
            stmt.query_map(rusqlite::params![project_id, branch_id, book_number], |row| {
                Ok(records::AuthoringSceneSource {
                    id: row.get(0)?,
                    chapter_number: row.get(1)?,
                    scene_order: row.get(2)?,
                    revision: row.get(3)?,
                    run_id: row.get(4)?,
                })
            })?.collect()
        }).await
    }

    #[allow(clippy::too_many_arguments)]
    async fn try_publish_authoring_run_checked(
        &self,
        run: super::records::AuthoringRun,
        chapters: Vec<super::records::AuthoringRunChapter>,
        scenes: Vec<super::records::AuthoringRunScene>,
        checkpoints: Vec<super::records::AuthoringCheckpoint>,
        expected_run_updated_at: i64,
        expected_plan_revisions: std::collections::BTreeMap<i32, i64>,
        guard: Option<RunPublicationGuard>,
    ) -> Result<bool> {
        let directives_json = serde_json::to_string(&run.editorial_directives)
            .context("serializing editorial directives")?;
        let created_at_micros = super::row::timestamp_to_micros(run.created_at);
        let updated_at_micros = super::row::timestamp_to_micros(run.updated_at);

        let mut scene_data = Vec::new();
        for sc in scenes {
            let char_ids_json =
                serde_json::to_string(&sc.character_ids).context("serializing character_ids")?;
            let research_tags_json =
                serde_json::to_string(&sc.research_tags).context("serializing research_tags")?;
            let diagnostics_json = sc
                .draft_diagnostics
                .as_ref()
                .map(serde_json::to_string)
                .transpose()
                .context("serializing draft diagnostics")?;
            scene_data.push((sc, char_ids_json, research_tags_json, diagnostics_json));
        }

        let durable_checkpoint =
            matches!(&guard, Some(RunPublicationGuard::CheckpointCreation { .. }));
        let publish = move |tx: &rusqlite::Connection| -> rusqlite::Result<bool> {
            let current_updated_at: Option<i64> = tx
                .query_row(
                    "SELECT updated_at FROM authoring_run WHERE id = ?1",
                    [&run.id],
                    |r| r.get(0),
                )
                .optional_inner()?;
            if current_updated_at != Some(expected_run_updated_at) {
                return Ok(false);
            }

            let current_plan_revisions: std::collections::BTreeMap<i32, i64> = {
                let mut stmt = tx.prepare_cached(
                    "SELECT chapter_number, COALESCE(plan_revision, 0)
                         FROM chapter_plan
                         WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3",
                )?;
                let rows = stmt.query_map(
                    rusqlite::params![&run.project_id, &run.active_branch_id, run.book_number],
                    |r| Ok((r.get::<_, i32>(0)?, r.get::<_, i64>(1)?)),
                )?;
                rows.collect::<rusqlite::Result<std::collections::BTreeMap<i32, i64>>>()?
            };
            if current_plan_revisions != expected_plan_revisions {
                return Ok(false);
            }

            if let Some(RunPublicationGuard::Handoff {
                chapter_number,
                expected_plan,
                pending_revision_operation,
                revision_source,
            }) = &guard
            {
                let (current_plan, _) = current_handoff_plan_in_conn(
                    tx,
                    &run.project_id,
                    &run.active_branch_id,
                    run.book_number,
                    *chapter_number,
                )?;
                if current_plan != *expected_plan {
                    return Ok(false);
                }
                if let Some(operation_id) = pending_revision_operation
                    && super::generation::read_draft_receipt(
                        tx,
                        &run.project_id,
                        &run.active_branch_id,
                        operation_id,
                    )
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?
                    .is_some()
                {
                    return Ok(false);
                }
                if let Some((scene_id, expected_revision)) = revision_source {
                    let (_, actual_revision) = super::scenes::read_draft_source_in_conn(
                        tx, scene_id,
                    )
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
                    if &actual_revision != expected_revision {
                        return Ok(false);
                    }
                }
            }

            if let Some(RunPublicationGuard::Redraft {
                chapter,
                order,
                source,
            }) = &guard
            {
                let active_branch: Option<String> = tx.query_row(
                    "SELECT active_branch_id FROM project WHERE id = ?1",
                    [&run.project_id],
                    |row| row.get(0),
                )?;
                if active_branch.as_deref() != Some(run.active_branch_id.as_str()) {
                    return Ok(false);
                }
                let current = tx
                    .query_row(
                        "SELECT s.id, COALESCE(r.replacement_revision, 0)
                     FROM scene s LEFT JOIN authoring_scene_revision r ON r.scene_id = s.id
                     WHERE s.project_id = ?1 AND s.branch_id = ?2 AND s.book_number = ?3
                       AND s.chapter_number = ?4 AND s.scene_order = ?5",
                        rusqlite::params![
                            run.project_id,
                            run.active_branch_id,
                            run.book_number,
                            chapter,
                            order
                        ],
                        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i32>(1)?)),
                    )
                    .optional_inner()?;
                if &current != source {
                    return Ok(false);
                }
            }

            if let Some(RunPublicationGuard::AdoptReview {
                chapter_number,
                summary_id,
            }) = &guard
            {
                let reviewed_source: Option<String> = tx
                    .query_row(
                        "SELECT s.reviewed_prose_digest
                         FROM chapter_summary s JOIN project p ON p.id = s.project_id
                         WHERE s.project_id = ?1 AND s.branch_id = ?2 AND s.book_number = ?3
                           AND s.chapter_number = ?4 AND s.id = ?5
                           AND s.branch_id = COALESCE(p.active_branch_id, (
                               SELECT id FROM bible_branch WHERE project_id = p.id AND name = 'main'))
                           AND EXISTS (
                               SELECT 1 FROM authoring_run_scene
                               WHERE authoring_run_id = ?6 AND chapter_number = ?4)
                           AND NOT EXISTS (
                               SELECT 1 FROM authoring_run_scene
                               WHERE authoring_run_id = ?6 AND chapter_number = ?4
                                 AND (phase != 'beats_annotated' OR replacement_for_revision IS NOT NULL))",
                        rusqlite::params![
                            run.project_id,
                            run.active_branch_id,
                            run.book_number,
                            chapter_number,
                            summary_id,
                            run.id,
                        ],
                        |row| row.get(0),
                    )
                    .optional_inner()?
                    .flatten();
                let Some(reviewed_source) = reviewed_source else {
                    return Ok(false);
                };
                let current = super::authoring_recovery::chapter_review_source(
                    tx,
                    &run.project_id,
                    &run.active_branch_id,
                    run.book_number,
                    *chapter_number,
                )?;
                if current.as_deref() != Some(reviewed_source.as_str()) {
                    return Ok(false);
                }
            }

            if let Some(RunPublicationGuard::Artifact(artifact_guard)) = &guard {
                artifact_guard
                    .verify_in_tx(tx)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
            }

            if let Some(RunPublicationGuard::CheckpointCreation { key, save_point_id }) = &guard {
                if key.run_id != run.id
                    || key.project_id != run.project_id
                    || key.branch_id != run.active_branch_id
                    || key.book_number != run.book_number
                    || !checkpoints.iter().any(|checkpoint| {
                        checkpoint.authoring_run_id == run.id
                            && checkpoint.start_chapter == key.start_chapter
                            && checkpoint.end_chapter == key.end_chapter
                            && checkpoint.save_point_id == *save_point_id
                            && checkpoint.report_artifact_path.is_some()
                    })
                {
                    return Ok(false);
                }
                let operation = key.read(tx)?;
                let registered: bool = tx.query_row(
                    "SELECT EXISTS(SELECT 1 FROM save_point
                         WHERE id = ?1 AND project_id = ?2 AND branch_id = ?3)",
                    rusqlite::params![save_point_id, key.project_id, key.branch_id],
                    |row| row.get(0),
                )?;
                let current = key
                    .capture_matching_image(tx)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
                if !registered
                    || operation.save_point_id != *save_point_id
                    || operation.report_json.is_none()
                    || current.is_none()
                {
                    return Ok(false);
                }
            }

            if let Some(RunPublicationGuard::AcceptedRevision(accepted)) = &guard {
                let target = &accepted.artifact.target;
                if target.run_id != run.id
                    || target.project_id != run.project_id
                    || target.branch_id != run.active_branch_id
                    || target.book_number != run.book_number
                {
                    return Ok(false);
                }
                let Some((scene, _, _, diagnostics_json)) =
                    scene_data.iter_mut().find(|(scene, ..)| {
                        scene.chapter_number == target.chapter_number
                            && scene.scene_order == target.scene_order
                    })
                else {
                    return Ok(false);
                };
                if scene.phase != "draft_saved"
                    || scene.revise_attempts != accepted.attempt
                    || scene.scene_id.as_deref() != Some(accepted.artifact.scene_id.as_str())
                {
                    return Ok(false);
                }
                let retired = accepted
                    .verify_in_tx(tx)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
                if retired {
                    let diagnostics = scene
                        .draft_diagnostics
                        .as_mut()
                        .and_then(serde_json::Value::as_object_mut)
                        .ok_or(rusqlite::Error::InvalidQuery)?;
                    for field in [
                        "handoff_plan_revision",
                        "handoff_plan",
                        "handoff_draft_plan",
                        "superseded_handoff_plan_revision",
                    ] {
                        diagnostics.remove(field);
                    }
                    diagnostics.insert(
                        "host_revision_handoff".into(),
                        serde_json::to_value(HostRevisionHandoff::Retired).map_err(|error| {
                            rusqlite::Error::ToSqlConversionFailure(error.into())
                        })?,
                    );
                    *diagnostics_json = Some(
                        serde_json::to_string(&scene.draft_diagnostics).map_err(|error| {
                            rusqlite::Error::ToSqlConversionFailure(error.into())
                        })?,
                    );
                }
            }

            if let Some(RunPublicationGuard::ContinuityBlock(artifact_guard)) = &guard {
                artifact_guard
                    .verify_continuity_block_in_tx(tx)
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
            }

            if let Some(RunPublicationGuard::Checkpoint {
                sampled_reviews,
                minimum_rounds,
            }) = guard
            {
                for (scene_id, fingerprint) in sampled_reviews {
                    let review = Self::current_dual_persona_review_in_conn(
                        tx,
                        &run.active_branch_id,
                        &scene_id,
                        minimum_rounds,
                    )?;
                    if !review.is_some_and(|row| row.scene_revision_fingerprint == fingerprint) {
                        return Ok(false);
                    }
                }
            }

            tx.execute(
                    "INSERT INTO authoring_run (
                    id, project_id, active_branch_id, book_number, start_chapter, end_chapter,
                    checkpoint_interval, last_checkpoint_end_chapter, artifacts_dir,
                    editorial_directives, status, created_at, updated_at, mining_policy,
                    max_revise_attempts, checkpoint_policy, replan_policy, draft_mode
                ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18)
                ON CONFLICT(id) DO UPDATE SET
                    project_id = excluded.project_id,
                    active_branch_id = excluded.active_branch_id,
                    book_number = excluded.book_number,
                    start_chapter = excluded.start_chapter,
                    end_chapter = excluded.end_chapter,
                    checkpoint_interval = excluded.checkpoint_interval,
                    last_checkpoint_end_chapter = excluded.last_checkpoint_end_chapter,
                    artifacts_dir = excluded.artifacts_dir,
                    editorial_directives = excluded.editorial_directives,
                    status = excluded.status,
                    updated_at = MAX(authoring_run.updated_at + 1, excluded.updated_at),
                    mining_policy = excluded.mining_policy,
                    max_revise_attempts = excluded.max_revise_attempts,
                    checkpoint_policy = excluded.checkpoint_policy,
                    replan_policy = excluded.replan_policy,
                    draft_mode = excluded.draft_mode",
                    rusqlite::params![
                        run.id,
                        run.project_id,
                        run.active_branch_id,
                        run.book_number,
                        run.start_chapter,
                        run.end_chapter,
                        run.checkpoint_interval,
                        run.last_checkpoint_end_chapter,
                        run.artifacts_dir,
                        directives_json,
                        run.status,
                        created_at_micros,
                        updated_at_micros,
                        run.mining_policy,
                        run.max_revise_attempts,
                        run.checkpoint_policy,
                        run.replan_policy,
                        run.draft_mode,
                    ],
                )?;

            tx.execute(
                "DELETE FROM authoring_checkpoint WHERE authoring_run_id = ?1",
                [&run.id],
            )?;
            tx.execute(
                "DELETE FROM authoring_run_chapter WHERE authoring_run_id = ?1",
                [&run.id],
            )?;

            for ch in chapters {
                tx.execute(
                    "INSERT INTO authoring_run_chapter (
                        authoring_run_id, chapter_number, planned, synopsis, pov_character_id,
                        status, summary_saved, summary_artifact_path, replan_status, replan_detail
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10)",
                    rusqlite::params![
                        ch.authoring_run_id,
                        ch.chapter_number,
                        ch.planned as i32,
                        ch.synopsis,
                        ch.pov_character_id,
                        ch.status,
                        ch.summary_saved as i32,
                        ch.summary_artifact_path,
                        ch.replan_status,
                        ch.replan_detail,
                    ],
                )?;
            }

            for (sc, char_ids_json, research_tags_json, diagnostics_json) in scene_data {
                tx.execute(
                        "INSERT INTO authoring_run_scene (
                        authoring_run_id, chapter_number, scene_order, character_ids, location_id,
                        content_rating, tone, source_path, phase, scene_id, scene_artifact_path,
                        draft_diagnostics, blocked_reason, research_required, research_tags,
                        explicit_query, mine_status, mine_detail, verify_status, verify_detail,
                        revise_attempts, last_finding_fingerprint, replacement_for_revision
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17, ?18, ?19, ?20, ?21, ?22, ?23)",
                        rusqlite::params![
                            sc.authoring_run_id,
                            sc.chapter_number,
                            sc.scene_order,
                            char_ids_json,
                            sc.location_id,
                            sc.content_rating,
                            sc.tone,
                            sc.source_path,
                            sc.phase,
                            sc.scene_id,
                            sc.scene_artifact_path,
                            diagnostics_json,
                            sc.blocked_reason,
                            sc.research_required.map(|required| required as i32),
                            research_tags_json,
                            sc.explicit_query,
                            sc.mine_status,
                            sc.mine_detail,
                            sc.verify_status,
                            sc.verify_detail,
                            sc.revise_attempts,
                            sc.last_finding_fingerprint,
                            sc.replacement_for_revision,
                        ],
                    )?;
            }

            for cp in checkpoints {
                let pending_manual_json = if cp.pending_manual_scene_ids.is_empty() {
                    None
                } else {
                    Some(
                        serde_json::to_string(&cp.pending_manual_scene_ids)
                            .expect("serializing pending_manual_scene_ids"),
                    )
                };
                tx.execute(
                    "INSERT INTO authoring_checkpoint (
                        authoring_run_id, start_chapter, end_chapter, save_point_id, status,
                        report_artifact_path, auto_outcome, pending_manual_scene_ids
                    ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8)",
                    rusqlite::params![
                        cp.authoring_run_id,
                        cp.start_chapter,
                        cp.end_chapter,
                        cp.save_point_id,
                        cp.status,
                        cp.report_artifact_path,
                        cp.auto_outcome,
                        pending_manual_json,
                    ],
                )?;
            }

            Ok(true)
        };
        self.inner
            .pool
            .write(move |conn| {
                if durable_checkpoint {
                    return Ok(full_commit(conn, |tx| Ok(publish(tx)?)));
                }
                let tx = conn.savepoint()?;
                let result = publish(&tx)?;
                tx.commit()?;
                Ok(Ok(result))
            })
            .await?
    }

    pub async fn get_authoring_run(
        &self,
        run_id: &str,
    ) -> Result<
        Option<(
            super::records::AuthoringRun,
            Vec<super::records::AuthoringRunChapter>,
            Vec<super::records::AuthoringRunScene>,
            Vec<super::records::AuthoringCheckpoint>,
        )>,
    > {
        let Some((run, chapters, scenes, checkpoints, _, _)) =
            self.get_authoring_run_with_plan_revisions(run_id).await?
        else {
            return Ok(None);
        };
        Ok(Some((run, chapters, scenes, checkpoints)))
    }

    pub async fn find_latest_authoring_run_id(&self, project_id: &str) -> Result<Option<String>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| find_latest_authoring_run_id_in_conn(conn, &project_id))
            .await
    }

    pub async fn authoring_handoff_plan(
        &self,
        target: &AuthoringWriteTarget,
    ) -> Result<AuthoringHandoffPlan> {
        let target = target.clone();
        self.inner
            .pool
            .read(move |conn| {
                let (plan, _) = current_handoff_plan_in_conn(
                    conn,
                    &target.project_id,
                    &target.branch_id,
                    target.book_number,
                    target.chapter_number,
                )?;
                Ok(plan)
            })
            .await
    }

    pub(crate) async fn validate_draft_handoff(
        &self,
        branch_id: &str,
        input: &SaveSceneDraftInput,
    ) -> Result<()> {
        if let Some(draft) = AuthoringDraftWrite::current() {
            draft
                .target
                .validate_save_input(&input.project_id, branch_id, input)?;
            self.inner
                .pool
                .read(move |conn| {
                    Ok(draft
                        .target
                        .validate_in_tx(conn)
                        .and_then(|()| draft.target.verify_replacement_source(conn))
                        .and_then(|()| {
                            draft.validate_host_revision_handoff_in_tx(conn).map(|_| ())
                        }))
                })
                .await?
        } else {
            self.check_active_run_scene_handoff_plan_revision(
                &input.project_id,
                branch_id,
                input.book_number,
                input.chapter_number,
                input.scene_order,
            )
            .await
        }
    }

    pub async fn check_active_run_scene_handoff_plan_revision(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
        scene_order: i32,
    ) -> Result<()> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                Ok(check_active_run_scene_handoff_plan_revision_in_conn(
                    conn,
                    &project_id,
                    &branch_id,
                    book_number,
                    chapter_number,
                    scene_order,
                ))
            })
            .await?
    }
}

impl CanonTransaction<'_> {
    pub(super) fn validate_run_target_in_tx(&self, target: &AuthoringWriteTarget) -> Result<()> {
        target.validate_in_tx(self.raw_tx())
    }
}

impl AuthoringWriteTarget {
    pub(super) fn validate_save_input(
        &self,
        project_id: &str,
        branch_id: &str,
        input: &SaveSceneDraftInput,
    ) -> Result<()> {
        anyhow::ensure!(
            self.project_id == project_id
                && self.branch_id == branch_id
                && self.book_number == input.book_number
                && self.chapter_number == input.chapter_number
                && self.scene_order == input.scene_order,
            "draft placement does not match the selected authoring run or active branch"
        );
        Ok(())
    }

    pub(crate) fn validate_in_tx(&self, conn: &rusqlite::Connection) -> Result<()> {
        self.validate_in_tx_with_handoff_check(conn, true)
    }

    pub(super) fn validate_in_tx_with_handoff_check(
        &self,
        conn: &rusqlite::Connection,
        check_host_handoff: bool,
    ) -> Result<()> {
        let current = conn
            .query_row(
                "SELECT ars.phase, ars.scene_id, ars.draft_diagnostics,
                        CASE WHEN cp.id IS NOT NULL THEN COALESCE(cp.plan_revision, 0) END,
                        ars.scene_id IS NULL OR s.id IS NOT NULL,
                        cp.scenes, ars.content_rating, cp.id, ars.replacement_for_revision
                 FROM authoring_run ar
                 JOIN project p ON p.id = ar.project_id AND p.active_branch_id = ar.active_branch_id
                 JOIN authoring_run_scene ars ON ars.authoring_run_id = ar.id
                 LEFT JOIN chapter_plan cp ON cp.project_id = ar.project_id
                     AND cp.branch_id = ar.active_branch_id AND cp.book_number = ar.book_number
                     AND cp.chapter_number = ars.chapter_number
                 LEFT JOIN scene s ON s.id = ars.scene_id AND s.project_id = ar.project_id
                     AND s.branch_id = ar.active_branch_id AND s.book_number = ar.book_number
                     AND s.chapter_number = ars.chapter_number AND s.scene_order = ars.scene_order
                 WHERE ar.id = ?1 AND ar.project_id = ?2 AND ar.active_branch_id = ?3
                 AND ar.book_number = ?4 AND ars.chapter_number = ?5 AND ars.scene_order = ?6
                 AND ar.status IN ('active', 'blocked')",
                rusqlite::params![
                    self.run_id,
                    self.project_id,
                    self.branch_id,
                    self.book_number,
                    self.chapter_number,
                    self.scene_order
                ],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, Option<String>>(1)?,
                        row.get::<_, Option<String>>(2)?,
                        row.get::<_, Option<i64>>(3)?,
                        row.get::<_, bool>(4)?,
                        row::opt_json::<Vec<StoredPlannedScene>>(row, 5)?,
                        row.get::<_, String>(6)?,
                        row.get::<_, Option<String>>(7)?,
                        row.get::<_, Option<i32>>(8)?,
                    ))
                },
            )
            .optional_inner()?;
        let (phase, scene_id, diagnostics, current_revision, scene_matches_slot, plan_scenes, run_rating, plan_id, replacement) = current
            .context("authoring run, active branch, book, or scene placement changed; reopen the run before retrying")?;
        anyhow::ensure!(
            phase == self.expected_phase
                && scene_id == self.expected_scene_id
                && scene_matches_slot
                && replacement == self.replacement_for_revision,
            "authoring scene phase or identity changed; reopen the run before retrying"
        );
        let current_plan = AuthoringHandoffPlan::from(plan_id);
        if check_host_handoff && let Some(diagnostics) = diagnostics {
            check_scene_handoff_plan_revision(
                &diagnostics,
                &current_plan,
                current_revision,
                self.chapter_number,
                self.scene_order,
            )?;
        }
        anyhow::ensure!(
            current_revision == self.plan_revision,
            "authoring scene plan revision changed; call authoring_execute_next before retrying"
        );
        anyhow::ensure!(
            self.handoff_plan
                .as_ref()
                .is_none_or(|plan| plan == &current_plan),
            "authoring chapter plan identity changed. Call authoring_execute_next before retrying"
        );
        self.verify_draft_plan_in_tx(conn)?;
        if let Some(plan_scenes) = plan_scenes {
            let mut matching = plan_scenes
                .iter()
                .filter(|scene| scene.scene_order == self.scene_order);
            let planned = matching.next().with_context(|| format!(
                "chapter {} scene {} is missing from the current plan. Start a new run from the revised plan",
                self.chapter_number, self.scene_order,
            ))?;
            anyhow::ensure!(
                matching.next().is_none(),
                "chapter {} scene {} appears more than once in the current plan. Correct the plan before saving",
                self.chapter_number,
                self.scene_order,
            );
            let (_, planned_rating) = planned_scene_location_and_rating(
                planned.location_id.as_deref(),
                planned.content_rating.as_ref(),
                &planned.summary,
                &planned.purpose,
            );
            let planned_rating = planned_rating.with_context(|| format!(
                "chapter {} scene {} has no content rating in the current plan. Correct the plan before saving",
                self.chapter_number, self.scene_order,
            ))?;
            anyhow::ensure!(
                planned_rating.as_str().eq_ignore_ascii_case(&run_rating),
                "authoring scene rating differs from the chapter plan. Start a new run from the revised plan"
            );
        }
        Ok(())
    }
}

pub(crate) fn check_active_run_scene_handoff_plan_revision_in_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    book_number: i32,
    chapter_number: i32,
    scene_order: i32,
) -> Result<()> {
    let (current_plan, current_plan_revision) =
        current_handoff_plan_in_conn(conn, project_id, branch_id, book_number, chapter_number)?;

    let mut stmt = conn.prepare_cached(
        "SELECT s.draft_diagnostics
         FROM authoring_run r
         JOIN authoring_run_scene s ON s.authoring_run_id = r.id
         WHERE r.project_id = ?1
           AND r.active_branch_id = ?2
           AND r.book_number = ?3
           AND r.status IN ('active', 'blocked')
           AND s.chapter_number = ?4
           AND s.scene_order = ?5
         ORDER BY r.updated_at DESC",
    )?;
    let diag_rows = stmt
        .query_map(
            rusqlite::params![
                project_id,
                branch_id,
                book_number,
                chapter_number,
                scene_order
            ],
            |r| r.get::<_, Option<String>>(0),
        )?
        .collect::<rusqlite::Result<Vec<_>>>()?;

    for diagnostics in diag_rows.into_iter().flatten() {
        check_scene_handoff_plan_revision(
            &diagnostics,
            &current_plan,
            current_plan_revision,
            chapter_number,
            scene_order,
        )?;
    }
    Ok(())
}

fn current_handoff_plan_in_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    book_number: i32,
    chapter_number: i32,
) -> rusqlite::Result<(AuthoringHandoffPlan, Option<i64>)> {
    let current: Option<(String, i64)> = conn
        .query_row(
            "SELECT id, COALESCE(plan_revision, 0) FROM chapter_plan
         WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4",
            rusqlite::params![project_id, branch_id, book_number, chapter_number],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional_inner()?;
    Ok(match current {
        Some((id, revision)) => (AuthoringHandoffPlan::ChapterPlan(id), Some(revision)),
        None => (AuthoringHandoffPlan::RunManifest, None),
    })
}

fn check_scene_handoff_plan_revision(
    diagnostics: &str,
    current_plan: &AuthoringHandoffPlan,
    current_plan_revision: Option<i64>,
    chapter_number: i32,
    scene_order: i32,
) -> Result<()> {
    let Ok(diagnostics) = serde_json::from_str::<serde_json::Value>(diagnostics) else {
        return Ok(());
    };
    if let Some(stale_rev) = diagnostics
        .get("superseded_handoff_plan_revision")
        .and_then(|value| value.as_i64())
    {
        let cur_rev = current_plan_revision.unwrap_or_else(|| stale_rev.saturating_add(1));
        anyhow::bail!(
            "stale host draft handoff for chapter {chapter_number} scene {scene_order}: handoff was issued at plan_revision {stale_rev}, which was superseded by plan_revision {cur_rev}; call authoring_execute_next again before saving a draft"
        );
    }
    if let Some(handoff_rev) = diagnostics
        .get("handoff_plan_revision")
        .and_then(|value| value.as_i64())
    {
        match current_plan_revision {
            Some(cur_rev) if handoff_rev != cur_rev => anyhow::bail!(
                "stale host draft handoff for chapter {chapter_number} scene {scene_order}: handoff was issued at plan_revision {handoff_rev}, but current chapter_plan.plan_revision is {cur_rev}; call authoring_execute_next again before saving a draft"
            ),
            None => anyhow::bail!(
                "stale host draft handoff for chapter {chapter_number} scene {scene_order}: handoff was issued at plan_revision {handoff_rev}, but the chapter plan is missing; call authoring_execute_next again before saving a draft"
            ),
            _ => {}
        }
    }
    if let Some(plan) = diagnostics.get("handoff_plan") {
        let issued_plan = serde_json::from_value::<AuthoringHandoffPlan>(plan.clone())
            .context("invalid host draft handoff plan identity")?;
        anyhow::ensure!(
            issued_plan == *current_plan,
            "stale host draft handoff for chapter {chapter_number} scene {scene_order}: chapter plan identity changed. Call authoring_execute_next before saving a draft"
        );
    }
    Ok(())
}

pub(super) fn find_latest_authoring_run_id_in_conn(
    conn: &rusqlite::Connection,
    project_id: &str,
) -> rusqlite::Result<Option<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM authoring_run WHERE project_id = ?1 ORDER BY updated_at DESC LIMIT 1",
    )?;
    stmt.query_row([project_id], |row| row.get(0))
        .optional_inner()
}
