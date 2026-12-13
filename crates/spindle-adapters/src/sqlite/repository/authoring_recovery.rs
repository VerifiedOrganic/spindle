use super::*;
use spindle_core::models::{
    CommitSceneChangesOutput, ContentRating, HostDraftWriteReceipt, HostRevisionHandoff,
    SelectedDraftSave,
};

/// The run snapshot observed before an authoring operation dispatches work.
#[derive(Debug, Clone)]
pub struct AuthoringWriteTarget {
    pub run_id: String,
    pub project_id: String,
    pub branch_id: String,
    pub book_number: i32,
    pub chapter_number: i32,
    pub scene_order: i32,
    pub expected_phase: String,
    pub expected_scene_id: Option<String>,
    pub replacement_for_revision: Option<i32>,
    pub plan_revision: Option<i64>,
    pub handoff_plan: Option<spindle_core::models::AuthoringHandoffPlan>,
    pub draft_plan: Option<spindle_core::models::AuthoringDraftPlan>,
}

#[derive(Clone)]
pub struct AuthoringDraftWrite {
    pub target: AuthoringWriteTarget,
    /// A fresh operation ID bound to the digest of its complete input package.
    pub revision: String,
    pub staged_path: Option<String>,
    pub host: Option<HostDraftSnapshot>,
    pub manuscript_to_keep: Option<AuthoringManuscriptToKeep>,
}

/// Selection and authority observed before a host starts a manuscript write.
#[derive(Clone)]
pub struct HostDraftSnapshot {
    pub selected_path: Option<String>,
    /// Fallback for generations selected before SQLite tracked the save operation.
    pub legacy_selection: Option<LegacyDraftSelection>,
    pub handoff_id: Option<String>,
}

impl HostDraftSnapshot {
    const REVISION_HANDOFF_PREFIX: &str = "host-revision-v1.";

    /// Make a fresh, opaque reply ID for the exact current manuscript.
    pub fn new_revision_handoff_id(source_revision: &str) -> String {
        format!(
            "{}{}.{source_revision}",
            Self::REVISION_HANDOFF_PREFIX,
            ulid::Ulid::new()
        )
    }

    /// Bind new IDs to the digest while keeping older opaque IDs readable.
    pub fn revision_handoff_source(id: &str) -> Option<&str> {
        let (_, source_revision) = id
            .strip_prefix(Self::REVISION_HANDOFF_PREFIX)?
            .split_once('.')?;
        Some(source_revision)
    }

    /// Reject stale replies before writing their files, then check the
    /// current SQLite handoff again whenever selection or prose may change.
    pub fn verify_reply(
        &self,
        handoff: Option<&HostRevisionHandoff>,
        replacing: bool,
    ) -> Result<()> {
        if replacing && handoff == Some(&HostRevisionHandoff::Publishing) {
            anyhow::bail!(
                "the replacement manuscript has been saved; call authoring_execute_next to recover its publication"
            );
        }
        if replacing || handoff.is_some() || self.handoff_id.is_some() {
            anyhow::ensure!(
                matches!((handoff, &self.handoff_id), (Some(HostRevisionHandoff::Issued(expected)), Some(actual)) if expected == actual),
                "{}",
                if replacing {
                    "stale host replacement handoff; call authoring_execute_next for the current handoff_id and send it with fresh prose"
                } else {
                    "stale host draft handoff. Call authoring_execute_next for the current handoff_id and recovery instructions"
                }
            );
        }
        Ok(())
    }
}

#[derive(Clone)]
pub enum LegacyDraftSelection {
    PreparedRevision(String),
    MissingLogicalPath,
    Unreadable,
}

struct SelectedDraft {
    path: Option<String>,
    save: Option<SelectedDraftSave>,
    handoff: Option<HostRevisionHandoff>,
    requires_revision_offer: bool,
    publishing_source_revision: Option<String>,
    host_receipt: Option<HostDraftWriteReceipt>,
}

/// The manuscript observed by a keep-existing repair before it writes a new package.
#[derive(Clone)]
pub struct AuthoringManuscriptToKeep {
    scene_id: String,
    source_revision: String,
    selected_path: Option<String>,
}

/// Identity of the manuscript revision a published package belongs to.
#[derive(Debug, Clone)]
pub struct AuthoringArtifactGuard {
    pub target: AuthoringWriteTarget,
    pub scene_id: String,
    pub revision: Option<String>,
    /// A continuity consumer must see this generation selected in SQLite.
    pub selected_path: Option<String>,
}

/// Guard for publishing an accepted revision from the exact selected, sealed package.
#[derive(Debug, Clone)]
pub struct AcceptedAuthoringRevision {
    pub artifact: AuthoringArtifactGuard,
    pub attempt: i32,
    pub operation_id: String,
    pub request_digest: String,
}

impl AcceptedAuthoringRevision {
    pub(super) fn verify_in_tx(&self, tx: &rusqlite::Connection) -> Result<bool> {
        let target = &self.artifact.target;
        anyhow::ensure!(
            self.artifact.selected_path.is_some() && self.artifact.revision.is_some(),
            "accepted revision is missing its staged generation or manuscript identity"
        );
        self.artifact.verify_manuscript_and_selection_in_tx(tx)?;
        let receipt = super::generation::read_draft_receipt(
            tx,
            &target.project_id,
            &target.branch_id,
            &self.operation_id,
        )?
        .context("accepted revision save receipt disappeared; reload before retrying")?;
        let (scene, source_digest) =
            super::scenes::read_draft_source_in_conn(tx, &self.artifact.scene_id)?;
        anyhow::ensure!(
            receipt.output.scene_id == scene.id
                && receipt.request_digest == self.request_digest
                && receipt.source_revision_after == source_digest
                && scene
                    .draft_origin
                    .as_deref()
                    .is_some_and(|origin| origin.starts_with("agent:")),
            "accepted revision no longer matches the manuscript or its routed save receipt"
        );
        let (spent, diagnostics): (i32, Option<serde_json::Value>) = tx.query_row(
            "SELECT revise_attempts, draft_diagnostics FROM authoring_run_scene
             WHERE authoring_run_id = ?1 AND chapter_number = ?2 AND scene_order = ?3",
            rusqlite::params![target.run_id, target.chapter_number, target.scene_order],
            |row| Ok((row.get(0)?, row::opt_json(row, 1)?)),
        )?;
        anyhow::ensure!(
            spent.checked_add(1) == Some(self.attempt),
            "accepted revision attempt changed; reload before retrying"
        );
        target.validate_in_tx_with_handoff_check(tx, false)?;
        Ok(diagnostics.is_some_and(|diag| {
            [
                "handoff_plan_revision",
                "handoff_plan",
                "handoff_draft_plan",
                "superseded_handoff_plan_revision",
            ]
            .iter()
            .any(|field| diag.get(field).is_some_and(|value| !value.is_null()))
        }))
    }
}

tokio::task_local! {
    static AUTHORING_DRAFT_WRITE: AuthoringDraftWrite;
}

impl AuthoringDraftWrite {
    /// Carry the explicit target into the existing draft service. The SQLite
    /// writer copies it before crossing to its own thread.
    pub async fn scope<F: std::future::Future>(self, draft: F) -> F::Output {
        AUTHORING_DRAFT_WRITE.scope(self, draft).await
    }

    pub(super) fn current() -> Option<Self> {
        AUTHORING_DRAFT_WRITE.try_with(Clone::clone).ok()
    }

    pub(super) fn verify_kept_manuscript(
        &self,
        conn: &rusqlite::Connection,
        existing: Option<&Scene>,
        full_text: &str,
        content_rating: &ContentRating,
    ) -> Result<()> {
        let Some(expected) = &self.manuscript_to_keep else {
            return Ok(());
        };
        let scene = existing
            .filter(|scene| scene.id == expected.scene_id && scene.full_text == full_text)
            .context("saved manuscript changed while keeping existing text. Reopen the run before retrying")?;
        let saved_rating = serde_json::from_value(serde_json::Value::String(
            scene.content_rating.clone(),
        ))
        .context(
            "the saved manuscript rating is invalid. Review it before retrying _keep_existing_",
        )?;
        anyhow::ensure!(
            super::planning::rating_rank(&saved_rating)
                <= super::planning::rating_rank(content_rating),
            "_keep_existing_ cannot lower the saved manuscript rating ({}). Reconcile the manuscript and run ratings before retrying",
            scene.content_rating,
        );
        let (_, actual_source) = super::scenes::read_draft_source_in_conn(conn, &scene.id)?;
        anyhow::ensure!(
            actual_source == expected.source_revision,
            "saved manuscript changed while keeping existing text. Reopen the run before retrying"
        );
        self.target.validate_in_tx(conn)?;
        anyhow::ensure!(
            self.target.selected_artifact(conn)? == expected.selected_path,
            "selected authoring scene artifact changed; reopen the run before retrying"
        );
        Ok(())
    }

    pub(super) fn validate_host_revision_handoff_in_tx(
        &self,
        conn: &rusqlite::Connection,
    ) -> Result<bool> {
        if self.host.is_none() && self.staged_path.is_none() {
            return Ok(false);
        }
        let SelectedDraft {
            path,
            save,
            handoff,
            requires_revision_offer,
            publishing_source_revision,
            ..
        } = self.target.selected_draft_in_tx(conn)?;
        let Some(host) = &self.host else {
            anyhow::ensure!(
                handoff != Some(HostRevisionHandoff::Publishing),
                "a saved host draft is awaiting publication; use _keep_existing_ with its continuity package"
            );
            return Ok(false);
        };
        anyhow::ensure!(
            path == host.selected_path,
            "selected authoring scene artifact changed; reopen the run before retrying"
        );
        match (save, &host.legacy_selection) {
            (Some(SelectedDraftSave::PreparedRevision(operation)), _) => {
                self.target.check_selected_draft_receipt(conn, &operation)?;
            }
            (None, Some(LegacyDraftSelection::PreparedRevision(operation))) => {
                self.target.check_selected_draft_receipt(conn, operation)?;
            }
            (None, Some(legacy)) => self.target.check_missing_legacy_draft(conn, legacy)?,
            _ => (),
        }
        let keeping = self.manuscript_to_keep.is_some();
        let bound_source = match handoff.as_ref() {
            Some(HostRevisionHandoff::Issued(id)) => HostDraftSnapshot::revision_handoff_source(id),
            _ => None,
        };
        if let Some(manuscript) = self.manuscript_to_keep.as_ref()
            && handoff == Some(HostRevisionHandoff::Publishing)
        {
            let expected_source = publishing_source_revision.as_deref().context(
                "the interrupted host save has no verified manuscript revision. Review the current manuscript before recovering or redrafting",
            )?;
            verify_host_source_in_tx(
                conn,
                Some(&manuscript.scene_id),
                expected_source,
                "saved host manuscript changed after the interrupted write. Review the current manuscript before recovering or redrafting",
            )?;
            let (revision, owner) = authoring_manuscript_revision(conn, &manuscript.scene_id)?
                .context("the interrupted host save has no accepted manuscript write")?;
            let accepted_digest = revision.rsplit_once('.').map(|(_, digest)| digest);
            let recovery_digest = self.revision.rsplit_once('.').map(|(_, digest)| digest);
            anyhow::ensure!(
                owner.as_deref() == Some(self.target.run_id.as_str())
                    && accepted_digest.is_some()
                    && accepted_digest == recovery_digest,
                "recovery package does not match the accepted host save. Re-submit its original metadata and continuity package with _keep_existing_"
            );
        } else if !keeping || bound_source.is_some() || host.handoff_id.is_some() {
            host.verify_reply(
                handoff.as_ref(),
                self.target.replacement_for_revision.is_some(),
            )?;
            if let Some(expected_source) = bound_source {
                verify_host_source_in_tx(
                    conn,
                    self.target.expected_scene_id.as_deref(),
                    expected_source,
                    "host revision source changed. Call authoring_execute_next for a fresh handoff and revise the current manuscript",
                )?;
            } else {
                anyhow::ensure!(
                    keeping || !requires_revision_offer,
                    "host revision requires a handoff bound to the saved scene. Call authoring_execute_next before sending revised prose"
                );
            }
        }
        Ok(handoff.is_some())
    }

    /// Check receipts against the manuscript as it stood before this write.
    pub(super) fn prepare_in_tx(&self, tx: &rusqlite::Connection) -> Result<()> {
        self.target.validate_in_tx(tx)?;
        anyhow::ensure!(
            self.target.replacement_for_revision.is_none() || self.staged_path.is_some(),
            "replacement draft must be bound to its selected package before saving"
        );
        if self.validate_host_revision_handoff_in_tx(tx)? {
            tx.execute(
                "UPDATE authoring_run_scene SET draft_diagnostics = json_set(
                     json_remove(draft_diagnostics, '$.handoff_plan_revision', '$.handoff_plan', '$.handoff_draft_plan',
                                 '$.superseded_handoff_plan_revision', '$.host_publishing_source_revision',
                                 '$.host_draft_write_receipt'),
                     '$.host_revision_handoff', json(?1))
                 WHERE authoring_run_id = ?2 AND chapter_number = ?3 AND scene_order = ?4",
                rusqlite::params![
                    serde_json::to_string(&HostRevisionHandoff::Publishing)?,
                    self.target.run_id,
                    self.target.chapter_number,
                    self.target.scene_order
                ],
            )?;
            // Invalidate full-run snapshots taken before this authority was consumed.
            tx.execute(
                "UPDATE authoring_run SET updated_at = MAX(updated_at + 1, ?1) WHERE id = ?2",
                rusqlite::params![timestamp_to_micros(chrono::Utc::now()), self.target.run_id],
            )?;
        }
        Ok(())
    }

    pub(super) fn bind_in_tx(
        &self,
        tx: &rusqlite::Connection,
        scene_id: &str,
        prose_changed: bool,
        created: bool,
    ) -> Result<Vec<String>> {
        self.target.validate_in_tx(tx)?;
        if let Some(path) = self.staged_path.as_deref() {
            self.target.verify_selected_artifact(tx, path)?;
        }
        validate_placement(tx, &self.target, scene_id)?;
        let stamped = tx.execute(
            "INSERT INTO authoring_scene_revision (scene_id, revision, run_id) VALUES (?1, ?2, ?3)
             ON CONFLICT(scene_id) DO UPDATE SET revision = excluded.revision, run_id = excluded.run_id",
            rusqlite::params![scene_id, self.revision, self.target.run_id],
        )?;
        anyhow::ensure!(stamped == 1, "could not stamp the manuscript write");
        let displaced_arc_ids = if prose_changed
            && (self.host.is_some() || self.target.replacement_for_revision.is_some())
        {
            self.detach_summary_in_tx(tx)?
        } else {
            Vec::new()
        };
        if self.host.is_some()
            && self.target.selected_draft_in_tx(tx)?.handoff
                == Some(HostRevisionHandoff::Publishing)
        {
            let (_, source_revision) = super::scenes::read_draft_source_in_conn(tx, scene_id)?;
            let receipt = HostDraftWriteReceipt {
                revision: self.revision.clone(),
                created,
                displaced_arc_ids: displaced_arc_ids.clone(),
            };
            tx.execute(
                "UPDATE authoring_run_scene SET draft_diagnostics =
                     json_set(draft_diagnostics, '$.host_publishing_source_revision', ?1,
                              '$.host_draft_write_receipt', json(?2))
                 WHERE authoring_run_id = ?3 AND chapter_number = ?4 AND scene_order = ?5",
                rusqlite::params![
                    source_revision,
                    serde_json::to_string(&receipt)?,
                    self.target.run_id,
                    self.target.chapter_number,
                    self.target.scene_order
                ],
            )?;
        }
        Ok(displaced_arc_ids)
    }

    fn detach_summary_in_tx(&self, tx: &rusqlite::Connection) -> Result<Vec<String>> {
        // Remove only the old local summary, in the same transaction as its
        // replacement manuscript. A later review of that prose must survive
        // publication of the run. Never expose the discarded review's text.
        let removed = tx.query_row(
            &format!("DELETE FROM chapter_summary
                WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4
                  AND suppresses_inherited IS NULL
                RETURNING {CHAPTER_SUMMARY_COLUMNS}"),
            rusqlite::params![
                self.target.project_id, self.target.branch_id, self.target.book_number, self.target.chapter_number,
            ],
            |row| ChapterSummary::try_from(row),
        ).optional_inner()?;
        let Some(summary) = removed else {
            return Ok(Vec::new());
        };
        // Keep the local chapter's precedence after discarding its stale
        // contents. A fresh ID prevents mistaking the shadow for a receipt.
        let now = timestamp_to_micros(chrono::Utc::now());
        tx.execute(
            "INSERT INTO chapter_summary (
                 id, project_id, branch_id, book_number, chapter_number, summary,
                 key_events, character_changes, relationship_shifts, arc_advances,
                 promise_events, created_at, updated_at, suppresses_inherited)
             SELECT ?1, ?2, ?3, ?4, ?5, '', '[]', '[]', '[]', '[]', '[]', ?6, ?6, 1
             FROM bible_branch WHERE id = ?3 AND parent_branch_id IS NOT NULL",
            rusqlite::params![
                mint_id("chapter_summary"),
                self.target.project_id,
                self.target.branch_id,
                self.target.book_number,
                self.target.chapter_number,
                now,
            ],
        )?;
        super::plans::refresh_book_digest_in_conn(
            tx,
            &self.target.project_id,
            &self.target.branch_id,
            self.target.book_number,
            now,
        )?;
        super::plans::recompute_pacing_for_book_in_conn(
            tx,
            &self.target.project_id,
            &self.target.branch_id,
            self.target.book_number,
        )?;
        Ok(summary.recorded_arc_ids())
    }
}

fn verify_host_source_in_tx(
    conn: &rusqlite::Connection,
    scene_id: Option<&str>,
    expected_source: &str,
    message: &str,
) -> Result<()> {
    let scene_id = scene_id.with_context(|| message.to_owned())?;
    let (_, actual_source) = super::scenes::read_draft_source_in_conn(conn, scene_id)
        .with_context(|| message.to_owned())?;
    anyhow::ensure!(actual_source == expected_source, "{message}");
    Ok(())
}

impl AuthoringWriteTarget {
    pub(super) fn verify_draft_plan_in_tx(&self, conn: &rusqlite::Connection) -> Result<()> {
        use spindle_core::models::AuthoringDraftPlan;
        let Some(expected) = &self.draft_plan else {
            return Ok(());
        };
        let lineage =
            resolve_branch_lineage_in_conn(conn, Some(&self.project_id), &self.branch_id)?;
        let sql = format!(
            "SELECT {} FROM chapter_plan
             WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4",
            records::CHAPTER_PLAN_COLUMNS,
        );
        let mut stmt = conn.prepare_cached(&sql)?;
        for branch in lineage {
            if let Some(plan) = stmt
                .query_row(
                    rusqlite::params![
                        self.project_id,
                        branch,
                        self.book_number,
                        self.chapter_number
                    ],
                    |row| records::ChapterPlan::try_from(row),
                )
                .optional_inner()?
            {
                anyhow::ensure!(
                    plan.draft_plan_identity()? == *expected,
                    "authoring draft plan changed. Reload the run before retrying"
                );
                return Ok(());
            }
        }
        anyhow::ensure!(
            *expected == AuthoringDraftPlan::RunManifest,
            "authoring draft plan changed. Reload the run before retrying"
        );
        Ok(())
    }

    pub(super) fn verify_replacement_source(&self, conn: &rusqlite::Connection) -> Result<()> {
        if let Some(source_revision) = self.replacement_for_revision {
            let scene_id = self
                .expected_scene_id
                .as_deref()
                .context("replacement has no source scene; reopen the run before retrying")?;
            anyhow::ensure!(
                manuscript_replacement_revision(conn, scene_id)? == Some(source_revision),
                "replacement source changed; call authoring_execute_next to recover a completed replacement, or inspect the current manuscript and call authoring_resolve_block with target_phase=redraft"
            );
        }
        Ok(())
    }

    fn check_selected_draft_receipt(
        &self,
        conn: &rusqlite::Connection,
        operation: &str,
    ) -> Result<()> {
        let Some(receipt) = super::generation::read_draft_receipt(
            conn,
            &self.project_id,
            &self.branch_id,
            operation,
        )?
        else {
            return Ok(());
        };
        let scene_id = &receipt.output.scene_id;
        anyhow::ensure!(
            self.expected_scene_id.as_ref() == Some(scene_id),
            "the selected draft's receipt names a different scene; restore the selected package and review the current manuscript before retrying"
        );
        let (_, source_revision) = super::scenes::read_draft_source_in_conn(conn, scene_id)?;
        anyhow::ensure!(
            receipt.source_revision_after == source_revision,
            "the selected agent revision was accepted and the manuscript changed afterwards; restore the selected package and review the current manuscript before retrying"
        );
        anyhow::bail!(
            "this scene has an accepted agent revision; restore its package and call authoring_execute_next to recover it before saving"
        );
    }

    fn check_missing_legacy_draft(
        &self,
        conn: &rusqlite::Connection,
        legacy: &LegacyDraftSelection,
    ) -> Result<()> {
        let Some(scene_id) = self.expected_scene_id.as_deref() else {
            return Ok(());
        };
        let (_, source_revision) = super::scenes::read_draft_source_in_conn(conn, scene_id)?;
        let (has_receipt, matches_source): (bool, bool) = conn.query_row(
            "SELECT COUNT(*) > 0,
                    COALESCE(MAX(json_extract(receipt_json, '$.source_revision_after') = ?4), 0)
             FROM draft_save_receipt
             WHERE project_id = ?1 AND branch_id = ?2
               AND json_extract(receipt_json, '$.output.scene_id') = ?3",
            rusqlite::params![self.project_id, self.branch_id, scene_id, source_revision],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?;
        anyhow::ensure!(
            !matches_source,
            "the selected legacy draft package is unavailable and a save receipt matches the live manuscript; restore the selected package and review the current manuscript before retrying"
        );
        // A legacy logical path can be rebuilt. An unreadable immutable
        // generation could itself be the accepted save. Even a provenance
        // edit changes its digest without changing the run's write stamp.
        anyhow::ensure!(
            !has_receipt || !matches!(legacy, LegacyDraftSelection::Unreadable),
            "cannot identify the selected legacy draft from the available save receipts; restore the selected package and review the current manuscript before retrying"
        );
        Ok(())
    }

    fn select_draft_in_tx(
        &self,
        conn: &rusqlite::Connection,
        expected_run_revision: i64,
        previous_path: Option<&str>,
        published_path: &str,
        save: SelectedDraftSave,
    ) -> Result<i64> {
        self.validate_in_tx(conn)?;
        self.verify_replacement_source(conn)?;
        let current: i64 = conn.query_row(
            "SELECT updated_at FROM authoring_run WHERE id = ?1",
            [&self.run_id],
            |row| row.get(0),
        )?;
        let selected = self.selected_draft_in_tx(conn)?;
        anyhow::ensure!(
            current == expected_run_revision && selected.path.as_deref() == previous_path,
            "authoring run changed while selecting a completed draft package; reopen the run before retrying"
        );
        anyhow::ensure!(
            selected.handoff != Some(HostRevisionHandoff::Publishing),
            "a saved host draft is awaiting publication; use _keep_existing_ with its continuity package"
        );
        if selected.path.as_deref() == Some(published_path) && selected.save.as_ref() == Some(&save)
        {
            return Ok(current);
        }
        conn.execute(
            "UPDATE authoring_run_scene SET scene_artifact_path = ?1,
                draft_diagnostics = json_set(COALESCE(draft_diagnostics, '{}'),
                                             '$.selected_draft_save', json(?2))
             WHERE authoring_run_id = ?3 AND chapter_number = ?4 AND scene_order = ?5",
            rusqlite::params![
                published_path,
                serde_json::to_string(&save)?,
                self.run_id,
                self.chapter_number,
                self.scene_order
            ],
        )?;
        let revision = timestamp_to_micros(chrono::Utc::now()).max(current + 1);
        conn.execute(
            "UPDATE authoring_run SET updated_at = ?1 WHERE id = ?2",
            rusqlite::params![revision, self.run_id],
        )?;
        Ok(revision)
    }

    fn selected_draft_in_tx(&self, conn: &rusqlite::Connection) -> Result<SelectedDraft> {
        Ok(conn.query_row(
            "SELECT scene_artifact_path, draft_diagnostics -> '$.selected_draft_save',
                    draft_diagnostics -> '$.host_revision_handoff',
                    COALESCE(phase = 'draft_saved' AND verify_status = 'findings', 0),
                    json_extract(draft_diagnostics, '$.host_publishing_source_revision'),
                    draft_diagnostics -> '$.host_draft_write_receipt'
             FROM authoring_run_scene
             WHERE authoring_run_id = ?1 AND chapter_number = ?2 AND scene_order = ?3",
            rusqlite::params![self.run_id, self.chapter_number, self.scene_order],
            |row| {
                Ok(SelectedDraft {
                    path: row.get(0)?,
                    save: row::opt_json(row, 1)?,
                    handoff: row::opt_json(row, 2)?,
                    requires_revision_offer: row.get(3)?,
                    publishing_source_revision: row.get(4)?,
                    host_receipt: row::opt_json(row, 5)?,
                })
            },
        )?)
    }

    fn selected_artifact(&self, conn: &rusqlite::Connection) -> Result<Option<String>> {
        Ok(conn.query_row(
            "SELECT scene_artifact_path FROM authoring_run_scene
             WHERE authoring_run_id = ?1 AND chapter_number = ?2 AND scene_order = ?3",
            rusqlite::params![self.run_id, self.chapter_number, self.scene_order],
            |row| row.get(0),
        )?)
    }

    fn verify_selected_artifact(&self, conn: &rusqlite::Connection, path: &str) -> Result<()> {
        anyhow::ensure!(
            self.selected_artifact(conn)?.as_deref() == Some(path),
            "selected authoring scene artifact changed; reopen the run before retrying"
        );
        Ok(())
    }

    fn manuscript_to_keep(
        &self,
        conn: &rusqlite::Connection,
        selected_path: Option<String>,
    ) -> Result<(String, AuthoringManuscriptToKeep)> {
        self.validate_in_tx(conn)?;
        anyhow::ensure!(
            self.selected_artifact(conn)? == selected_path,
            "selected authoring scene artifact changed; reopen the run before retrying"
        );
        let scene_id: String = conn
            .query_row(
                "SELECT id FROM scene
             WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3
               AND chapter_number = ?4 AND scene_order = ?5",
                rusqlite::params![
                    self.project_id,
                    self.branch_id,
                    self.book_number,
                    self.chapter_number,
                    self.scene_order
                ],
                |row| row.get(0),
            )
            .optional_inner()?
            .with_context(|| {
                format!(
                    "scene {}.{} has no saved scene text to keep; provide full_text",
                    self.chapter_number, self.scene_order
                )
            })?;
        anyhow::ensure!(
            self.expected_scene_id
                .as_ref()
                .is_none_or(|id| id == &scene_id),
            "saved manuscript no longer matches the authoring scene; reopen the run before retrying"
        );
        let (scene, source_revision) = super::scenes::read_draft_source_in_conn(conn, &scene_id)?;
        Ok((
            scene.full_text,
            AuthoringManuscriptToKeep {
                scene_id,
                source_revision,
                selected_path,
            },
        ))
    }
}

fn validate_placement(
    conn: &rusqlite::Connection,
    target: &AuthoringWriteTarget,
    scene_id: &str,
) -> Result<()> {
    let actual: bool = conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM scene WHERE id = ?1 AND project_id = ?2 AND branch_id = ?3
         AND book_number = ?4 AND chapter_number = ?5 AND scene_order = ?6)",
        rusqlite::params![
            scene_id,
            target.project_id,
            target.branch_id,
            target.book_number,
            target.chapter_number,
            target.scene_order
        ],
        |row| row.get(0),
    )?;
    anyhow::ensure!(
        actual,
        "saved manuscript does not belong to the authoring run placement"
    );
    Ok(())
}

fn manuscript_replacement_revision(
    conn: &rusqlite::Connection,
    scene_id: &str,
) -> Result<Option<i32>> {
    Ok(conn
        .query_row(
            "SELECT COALESCE(r.replacement_revision, 0)
         FROM scene s LEFT JOIN authoring_scene_revision r ON r.scene_id = s.id
         WHERE s.id = ?1",
            [scene_id],
            |row| row.get(0),
        )
        .optional_inner()?)
}

fn authoring_manuscript_revision(
    conn: &rusqlite::Connection,
    scene_id: &str,
) -> Result<Option<(String, Option<String>)>> {
    Ok(conn
        .query_row(
            "SELECT revision, run_id FROM authoring_scene_revision WHERE scene_id = ?1",
            [scene_id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .optional_inner()?)
}

fn verify_authoring_manuscript_revision(
    conn: &rusqlite::Connection,
    run_id: &str,
    scene_id: &str,
    expected: Option<&str>,
) -> Result<()> {
    let actual = authoring_manuscript_revision(conn, scene_id)?;
    let matches = match (expected, actual) {
        (Some(expected), Some((revision, Some(owner)))) => expected == revision && run_id == owner,
        // A pre-migration package may still be read if no manuscript placement
        // write has happened since the revision trigger was installed.
        (None, None) => true,
        _ => false,
    };
    anyhow::ensure!(
        matches,
        "saved manuscript revision differs from the selected continuity package; re-save with authoring_save_scene_draft using _keep_existing_ and the verified package"
    );
    Ok(())
}

/// Scene IDs, order, and exact prose identify a chapter review. Draft metadata,
/// continuity publication, and rating diagnostics do not change its prose.
pub(super) fn chapter_review_source(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    book_number: i32,
    chapter_number: i32,
) -> rusqlite::Result<Option<String>> {
    use sha2::{Digest, Sha256};

    let mut stmt = conn.prepare_cached(
        "SELECT id, scene_order, full_text FROM scene
         WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3 AND chapter_number = ?4
         ORDER BY scene_order, id",
    )?;
    let mut rows = stmt.query(rusqlite::params![
        project_id,
        branch_id,
        book_number,
        chapter_number
    ])?;
    let mut digest = Sha256::new();
    digest.update(b"chapter-review-prose-v1");
    let mut has_prose = false;
    while let Some(row) = rows.next()? {
        let id: String = row.get(0)?;
        let order: i32 = row.get(1)?;
        let text: String = row.get(2)?;
        digest.update(order.to_be_bytes());
        for value in [id, text] {
            digest.update((value.len() as u64).to_be_bytes());
            digest.update(value.as_bytes());
        }
        has_prose = true;
    }
    Ok(has_prose.then(|| format!("{:x}", digest.finalize())))
}

#[derive(Debug)]
pub struct AuthoringSummarySnapshot {
    pub chapter_number: i32,
    /// The row ID and whether its saved manuscript proof still matches.
    /// Legacy and generated summaries have no review proof.
    pub author_review: Option<(String, bool)>,
}

impl Repository {
    pub async fn authoring_summary_snapshot(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        start_chapter: i32,
        end_chapter: i32,
    ) -> Result<Vec<AuthoringSummarySnapshot>> {
        let (project_id, branch_id) = (project_id.to_owned(), branch_id.to_owned());
        self.inner
            .pool
            .read(move |conn| {
                let mut stmt = conn.prepare_cached(
                    "SELECT chapter_number, id, reviewed_prose_digest FROM chapter_summary
                 WHERE project_id = ?1 AND branch_id = ?2 AND book_number = ?3
                   AND suppresses_inherited IS NULL
                   AND chapter_number BETWEEN ?4 AND ?5",
                )?;
                let mut rows = stmt.query(rusqlite::params![
                    project_id,
                    branch_id,
                    book_number,
                    start_chapter,
                    end_chapter
                ])?;
                let mut summaries = Vec::new();
                while let Some(row) = rows.next()? {
                    let chapter_number = row.get(0)?;
                    let source: Option<String> = row.get(2)?;
                    let author_review = if let Some(source) = source {
                        let current = chapter_review_source(
                            conn,
                            &project_id,
                            &branch_id,
                            book_number,
                            chapter_number,
                        )?;
                        Some((row.get(1)?, current.as_deref() == Some(source.as_str())))
                    } else {
                        None
                    };
                    summaries.push(AuthoringSummarySnapshot {
                        chapter_number,
                        author_review,
                    });
                }
                Ok(summaries)
            })
            .await
    }

    /// Read prose and revision together, from the run's exact manuscript placement.
    pub async fn authoring_manuscript_to_keep(
        &self,
        target: AuthoringWriteTarget,
        selected_path: Option<String>,
    ) -> Result<(String, AuthoringManuscriptToKeep)> {
        self.inner
            .pool
            .read(move |conn| Ok(target.manuscript_to_keep(conn, selected_path)))
            .await?
    }

    /// An ordinary host retry already owns the manuscript if it matches the
    /// original package and the accepted scene stamp. Publication can reuse
    /// that write without spending its generation or repeating draft effects.
    pub async fn recover_ordinary_host_draft(
        &self,
        write: AuthoringDraftWrite,
    ) -> Result<Option<(Scene, HostDraftWriteReceipt)>> {
        let Some(manuscript) = write.manuscript_to_keep.as_ref() else {
            return Ok(None);
        };
        if write.target.replacement_for_revision.is_some() {
            return Ok(None);
        }
        let scene_id = manuscript.scene_id.clone();
        self.inner
            .pool
            .read(move |conn| {
                Ok((|| -> Result<_> {
                    write.target.validate_in_tx(conn)?;
                    let selected = write.target.selected_draft_in_tx(conn)?;
                    let Some(receipt) = selected
                        .host_receipt
                        .filter(|_| selected.handoff == Some(HostRevisionHandoff::Publishing))
                    else {
                        return Ok(None);
                    };
                    write.validate_host_revision_handoff_in_tx(conn)?;
                    verify_authoring_manuscript_revision(
                        conn,
                        &write.target.run_id,
                        &scene_id,
                        Some(&receipt.revision),
                    )?;
                    Ok(Some((
                        super::scenes::read_draft_source_in_conn(conn, &scene_id)?.0,
                        receipt,
                    )))
                })())
            })
            .await?
    }

    /// Record the already published provider package before invoking the
    /// manuscript writer, including when that writer is never able to return.
    pub async fn select_generated_authoring_draft(
        &self,
        target: AuthoringWriteTarget,
        expected_run_revision: i64,
        previous_path: Option<String>,
        published_path: String,
        revision_operation: Option<String>,
    ) -> Result<i64> {
        let save = revision_operation.map_or(
            SelectedDraftSave::Ordinary,
            SelectedDraftSave::PreparedRevision,
        );
        self.with_transaction(move |tx| {
            target.select_draft_in_tx(
                tx.raw_tx(),
                expected_run_revision,
                previous_path.as_deref(),
                &published_path,
                save,
            )
        })
        .await
    }

    /// Select only after checking authority against the *previous* package.
    /// The manuscript writer checks the returned selection and handoff again.
    pub async fn select_host_replacement(
        &self,
        mut draft: AuthoringDraftWrite,
        expected_run_revision: i64,
        published_path: String,
    ) -> Result<AuthoringDraftWrite> {
        self.with_transaction(move |tx| {
            let conn = tx.raw_tx();
            anyhow::ensure!(
                draft.target.replacement_for_revision.is_some()
                    && draft.manuscript_to_keep.is_none(),
                "a host replacement must identify a source and supply fresh prose"
            );
            draft.validate_host_revision_handoff_in_tx(conn)?;
            let host = draft.host.as_mut().context("missing replacement handoff")?;
            draft.target.select_draft_in_tx(
                conn,
                expected_run_revision,
                host.selected_path.as_deref(),
                &published_path,
                SelectedDraftSave::Ordinary,
            )?;
            host.selected_path = Some(published_path.clone());
            draft.staged_path = Some(published_path);
            Ok(draft)
        })
        .await
    }

    pub async fn verify_authoring_manuscript_revision(
        &self,
        run_id: &str,
        scene_id: &str,
        revision: Option<&str>,
    ) -> Result<()> {
        let (run_id, scene_id, revision) = (
            run_id.to_owned(),
            scene_id.to_owned(),
            revision.map(str::to_owned),
        );
        self.inner
            .pool
            .read(move |conn| {
                Ok(verify_authoring_manuscript_revision(
                    conn,
                    &run_id,
                    &scene_id,
                    revision.as_deref(),
                ))
            })
            .await?
    }
}

impl AuthoringArtifactGuard {
    pub(crate) fn verify_in_tx(&self, tx: &rusqlite::Connection) -> Result<()> {
        self.target.validate_in_tx(tx)?;
        self.verify_manuscript_and_selection_in_tx(tx)
    }

    fn verify_manuscript_and_selection_in_tx(&self, tx: &rusqlite::Connection) -> Result<()> {
        validate_placement(tx, &self.target, &self.scene_id)?;
        if let Some(source_revision) = self.target.replacement_for_revision {
            anyhow::ensure!(
                self.target.expected_scene_id.as_deref() == Some(self.scene_id.as_str())
                    && self.revision.is_some()
                    && manuscript_replacement_revision(tx, &self.scene_id)?
                        .is_some_and(|revision| revision > source_revision),
                "replacement has no verified manuscript write; call authoring_execute_next or explicitly redraft"
            );
        }
        verify_authoring_manuscript_revision(
            tx,
            &self.target.run_id,
            &self.scene_id,
            self.revision.as_deref(),
        )?;
        if let Some(path) = self.selected_path.as_deref() {
            self.target.verify_selected_artifact(tx, path)?;
        }
        Ok(())
    }

    pub(crate) fn verify_continuity_block_in_tx(&self, tx: &rusqlite::Connection) -> Result<()> {
        if self.selected_path.is_some() {
            return self.verify_in_tx(tx);
        }
        // An independently adopted manuscript can lack a generation entirely.
        self.target.validate_in_tx(tx)?;
        validate_placement(tx, &self.target, &self.scene_id)?;
        anyhow::ensure!(
            self.target.selected_artifact(tx)?.is_none(),
            "selected authoring scene artifact changed; reopen the run before retrying"
        );
        Ok(())
    }

    pub(crate) fn continuity_receipt(
        &self,
        tx: &rusqlite::Connection,
    ) -> Result<Option<(CommitSceneChangesOutput, bool)>> {
        self.verify_in_tx(tx)?;
        let path = self
            .selected_path
            .as_deref()
            .context("continuity receipt requires a selected artifact")?;
        let raw: Option<(String, bool)> = tx.query_row(
            "SELECT output_json, finalized FROM authoring_continuity_receipt
             WHERE run_id = ?1 AND branch_id = ?2 AND scene_id = ?3 AND revision = ?4 AND artifact_path = ?5",
            rusqlite::params![self.target.run_id, self.target.branch_id, self.scene_id,
                self.revision.as_deref().unwrap_or_default(), path],
            |row| Ok((row.get(0)?, row.get(1)?)),
        ).optional_inner()?;
        raw.map(|(raw, finalized)| {
            Ok((
                serde_json::from_str(&raw).context("decode authoring continuity receipt")?,
                finalized,
            ))
        })
        .transpose()
    }

    pub(crate) fn record_continuity_receipt(
        &self,
        tx: &rusqlite::Connection,
        output: &CommitSceneChangesOutput,
    ) -> Result<()> {
        let path = self
            .selected_path
            .as_deref()
            .context("continuity receipt requires a selected artifact")?;
        tx.execute(
            "INSERT INTO authoring_continuity_receipt (run_id, branch_id, scene_id, revision, artifact_path, output_json)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![self.target.run_id, self.target.branch_id, self.scene_id,
                self.revision.as_deref().unwrap_or_default(), path, serde_json::to_string(output)?],
        )?;
        Ok(())
    }
}

impl Repository {
    /// Serialize post-commit validation for one receipt across server
    /// processes. The OS releases this lock even if a process exits mid-step.
    pub(crate) async fn lock_authoring_continuity_receipt(
        &self,
        guard: &AuthoringArtifactGuard,
    ) -> Result<std::fs::File> {
        use sha2::{Digest, Sha256};
        let key = serde_json::to_vec(&(
            &guard.target.run_id,
            &guard.target.branch_id,
            &guard.scene_id,
            &guard.revision,
            &guard.selected_path,
        ))?;
        let directory =
            crate::workspace::runtime_dir(self.data_dir()).join("authoring-receipt-locks");
        tokio::task::spawn_blocking(move || -> Result<_> {
            std::fs::create_dir_all(&directory)?;
            let path = directory.join(format!("{:x}.lock", Sha256::digest(key)));
            let file = std::fs::OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .open(path)?;
            file.lock()?;
            Ok(file)
        })
        .await?
    }

    pub(crate) async fn finish_authoring_continuity_receipt(
        &self,
        guard: super::AuthoringArtifactGuard,
        output: &CommitSceneChangesOutput,
    ) -> Result<()> {
        let output_json = serde_json::to_string(output)?;
        self.with_transaction(move |tx| {
            let conn = tx.raw_tx();
            guard.verify_in_tx(conn)?;
            let path = guard
                .selected_path
                .as_deref()
                .context("continuity receipt requires a selected artifact")?;
            conn.execute(
                "UPDATE authoring_continuity_receipt SET output_json = ?6, finalized = 1
                 WHERE run_id = ?1 AND branch_id = ?2 AND scene_id = ?3
                   AND revision = ?4 AND artifact_path = ?5 AND finalized = 0",
                rusqlite::params![
                    guard.target.run_id,
                    guard.target.branch_id,
                    guard.scene_id,
                    guard.revision.as_deref().unwrap_or_default(),
                    path,
                    output_json
                ],
            )?;
            Ok(())
        })
        .await
    }
}
