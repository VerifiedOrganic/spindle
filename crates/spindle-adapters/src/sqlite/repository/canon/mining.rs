use super::*;
use crate::sqlite::records::{CANON_DELTA_COLUMNS, StoredCanonDelta};
use sha2::{Digest, Sha256};

/// The branch that owns the suggestions may inherit the source scene.
pub(crate) struct MiningScope {
    pub(crate) scene: Scene,
    pub(crate) branch_id: String,
}

impl MiningScope {
    pub(in crate::sqlite::repository) fn load(
        conn: &rusqlite::Connection,
        project_id: &str,
        scene_id: &str,
    ) -> Result<Self> {
        let scene = conn
            .query_row(
                &format!("SELECT {SCENE_COLUMNS} FROM scene WHERE id = ?1 AND project_id = ?2"),
                [scene_id, project_id],
                |row| Scene::try_from(row),
            )
            .optional_inner()?
            .ok_or_else(|| anyhow!("scene {scene_id} does not belong to project {project_id}"))?;
        let branch_id: String = conn.query_row(
            "SELECT b.id FROM project p JOIN bible_branch b ON b.project_id = p.id
             WHERE p.id = ?1 AND (b.id = p.active_branch_id
                OR (p.active_branch_id IS NULL AND b.name = 'main'))",
            [project_id],
            |row| row.get(0),
        )?;

        // Do a single slot lookup per ancestor instead of loading an entire manuscript.
        let mut slot = conn.prepare_cached(
            "SELECT id FROM scene WHERE project_id = ?1 AND branch_id = ?2
               AND book_number = ?3 AND chapter_number = ?4 AND scene_order = ?5",
        )?;
        for branch in resolve_branch_lineage_in_conn(conn, Some(project_id), &branch_id)? {
            let resolved: Option<String> = slot
                .query_row(
                    rusqlite::params![
                        project_id,
                        branch,
                        scene.book_number,
                        scene.chapter_number,
                        scene.scene_order
                    ],
                    |row| row.get(0),
                )
                .optional_inner()?;
            if let Some(id) = resolved {
                if id == scene_id {
                    return Ok(Self { scene, branch_id });
                }
                break;
            }
        }
        anyhow::bail!("scene {scene_id} is not visible on the active branch")
    }

    fn source_fingerprint(scene: &Scene) -> Result<String> {
        // The tuple is a versioned storage format. Its framing keeps prose and
        // metadata separate even when the text contains arbitrary delimiters.
        let source = serde_json::to_vec(&(
            1,
            &scene.id,
            &scene.project_id,
            &scene.branch_id,
            &scene.book_id,
            &scene.chapter_id,
            scene.book_number,
            scene.chapter_number,
            scene.scene_order,
            scene.created_at.timestamp_micros(),
            scene.updated_at.timestamp_micros(),
            &scene.content_rating,
            &scene.full_text,
        ))?;
        Ok(format!("{:x}", Sha256::digest(source)))
    }

    fn check_current(&self, conn: &rusqlite::Connection) -> Result<()> {
        let scene = &self.scene;
        let current = Self::load(conn, &scene.project_id, &scene.id)?;
        let source = &current.scene;
        anyhow::ensure!(
            self.branch_id == current.branch_id
                && scene.branch_id == source.branch_id
                && scene.book_id == source.book_id
                && scene.chapter_id == source.chapter_id
                && scene.updated_at == source.updated_at
                && scene.created_at == source.created_at
                && scene.book_number == source.book_number
                && scene.chapter_number == source.chapter_number
                && scene.scene_order == source.scene_order
                && scene.content_rating == source.content_rating
                && scene.full_text == source.full_text,
            "scene or active branch changed during canon mining, retry with the current scene"
        );
        Ok(())
    }

    fn replace_pending_deltas_in_tx(
        &self,
        conn: &rusqlite::Transaction<'_>,
        proposals: Vec<StageCanonDeltaParams>,
    ) -> Result<(usize, Vec<StoredCanonDelta>)> {
        self.check_current(conn)?;
        let scene = &self.scene;
        let count = conn.execute(
            "UPDATE canon_delta SET status = 'superseded', updated_at = ?1
             WHERE project_id = ?2 AND branch_id = ?3 AND scene_id = ?4 AND status = 'staged'",
            rusqlite::params![
                timestamp_to_micros(chrono::Utc::now()),
                scene.project_id,
                self.branch_id,
                scene.id
            ],
        )?;
        let mut staged = Vec::with_capacity(proposals.len());
        if proposals.is_empty() {
            return Ok((count, staged));
        }
        let fingerprint = Self::source_fingerprint(scene)?;
        for proposal in proposals {
            anyhow::ensure!(
                proposal.project_id == scene.project_id
                    && proposal.branch_id == self.branch_id
                    && proposal.scene_id == scene.id,
                "proposal does not match the mined scene"
            );
            staged.push(insert_delta(conn, proposal, Some(&fingerprint))?);
        }
        Ok((count, staged))
    }
}

impl Repository {
    pub(crate) async fn capture_mining_scope(
        &self,
        project_id: &str,
        scene_id: &str,
    ) -> Result<MiningScope> {
        let project_id = project_id.to_owned();
        let scene_id = scene_id.to_owned();
        self.inner
            .pool
            .read(move |conn| {
                let tx = conn.savepoint()?;
                let scope = MiningScope::load(&tx, &project_id, &scene_id);
                tx.commit()?;
                Ok(scope)
            })
            .await?
    }

    pub(crate) async fn validate_canon_delta_source(&self, delta: &StoredCanonDelta) -> Result<()> {
        let (id, project, branch, scene, staged_at) = (
            delta.id.clone(),
            delta.project_id.clone(),
            delta.branch_id.clone(),
            delta.scene_id.clone(),
            delta.created_at,
        );
        self.inner.pool.read(move |conn| {
            let tx = conn.savepoint()?;
            let result = (|| -> Result<()> {
                let scope = MiningScope::load(&tx, &project, &scene)?;
                let fingerprint: Option<String> = tx.query_row(
                    "SELECT source_fingerprint FROM canon_delta WHERE id = ?1", [&id], |row| row.get(0),
                )?;
                let source_matches = match fingerprint {
                    Some(fingerprint) => fingerprint == MiningScope::source_fingerprint(&scope.scene)?,
                    // Pre-V66 rows contain only the staging timestamp.
                    None => scope.scene.updated_at <= staged_at,
                };
                anyhow::ensure!(scope.branch_id == branch && source_matches,
                    "the mined scene or active branch has changed, re-mine before applying this proposal");
                Ok(())
            })();
            tx.commit()?;
            Ok(result)
        }).await?
    }

    pub(crate) async fn replace_pending_deltas(
        &self,
        scope: MiningScope,
        proposals: Vec<StageCanonDeltaParams>,
    ) -> Result<(usize, Vec<StoredCanonDelta>)> {
        self.inner
            .pool
            .write(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                let result = scope.replace_pending_deltas_in_tx(&tx, proposals);
                if result.is_ok() {
                    tx.commit()?;
                }
                Ok(result)
            })
            .await?
    }
}

pub(super) fn insert_delta(
    conn: &rusqlite::Connection,
    params: StageCanonDeltaParams,
    fingerprint: Option<&str>,
) -> Result<StoredCanonDelta> {
    let StageCanonDeltaParams {
        project_id,
        branch_id,
        scene_id,
        authoring_run_id,
        delta_class,
        target_id,
        payload,
        evidence,
        confidence,
    } = params;

    if !spindle_core::models::is_canon_delta_class(&delta_class) {
        return Err(anyhow!(
            "unknown canon delta class '{delta_class}' (not in CANON_DELTA_CLASSES)"
        ));
    }
    if evidence.trim().is_empty() {
        return Err(anyhow!(
            "canon delta evidence is mandatory — a delta with no quotable evidence is not stageable"
        ));
    }
    let evidence_chars = evidence.chars().count();
    if evidence_chars > 300 {
        return Err(anyhow!(
            "canon delta evidence must be ≤300 chars (got {evidence_chars})"
        ));
    }
    if !matches!(confidence.as_str(), "high" | "medium" | "low") {
        return Err(anyhow!(
            "canon delta confidence must be one of high|medium|low (got '{confidence}')"
        ));
    }

    let fingerprint = match fingerprint {
        Some(fingerprint) => fingerprint.to_owned(),
        None => {
            let source = conn.query_row(
                &format!("SELECT {SCENE_COLUMNS} FROM scene WHERE id = ?1"),
                [&scene_id],
                |row| Scene::try_from(row),
            )?;
            MiningScope::source_fingerprint(&source)?
        }
    };
    let payload_str = serde_json::to_string(&payload).context("serializing canon delta payload")?;
    let id = mint_id("canon_delta");
    let now = timestamp_to_micros(chrono::Utc::now());
    conn.execute(
        "INSERT INTO canon_delta \
         (id, project_id, branch_id, scene_id, authoring_run_id, delta_class, \
          target_id, payload, evidence, confidence, status, decided_at, decided_by, \
          created_at, updated_at, source_fingerprint) \
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, 'staged', NULL, NULL, \
                 ?11, ?12, ?13)",
        rusqlite::params![
            &id,
            &project_id,
            &branch_id,
            &scene_id,
            &authoring_run_id,
            &delta_class,
            &target_id,
            &payload_str,
            &evidence,
            &confidence,
            now,
            now,
            &fingerprint,
        ],
    )?;

    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {CANON_DELTA_COLUMNS} FROM canon_delta WHERE id = ?1"
    ))?;
    Ok(stmt.query_row([&id], |row| StoredCanonDelta::try_from(row))?)
}
