use super::*;
use crate::sqlite::records::SCENE_REVISION_FINGERPRINT_PREFIX;

pub(super) fn scene_material_fingerprint(
    summary: &str,
    full_text: &str,
    rating: &str,
    tone: Option<&str>,
) -> String {
    use sha2::{Digest, Sha256};

    let mut hasher = Sha256::new();
    hasher.update(b"spindle-scene-revision:");
    hasher.update(SCENE_REVISION_FINGERPRINT_PREFIX.as_bytes());
    hasher.update([u8::from(tone.is_some())]);
    for field in [summary, full_text, rating, tone.unwrap_or_default()] {
        // Summary and prose can contain newlines, so every field needs a
        // length prefix. Tagged digests cannot match legacy review rows.
        hasher.update((field.len() as u64).to_be_bytes());
        hasher.update(field.as_bytes());
    }
    format!("{SCENE_REVISION_FINGERPRINT_PREFIX}{:x}", hasher.finalize())
}

impl Repository {
    // =========================================================================
    // Reviews + validator findings + progression events + scene beat annotations
    // =========================================================================

    pub async fn upsert_dual_persona_review(
        &self,
        params: UpsertDualPersonaReviewParams,
    ) -> Result<DualPersonaReview> {
        let stored_rounds: Vec<StoredDualPersonaReviewRound> = params
            .review_rounds
            .iter()
            .cloned()
            .map(Into::into)
            .collect();
        let rounds_json = serde_json::to_string(&serde_json::json!({ "rounds": stored_rounds }))?;
        let id = mint_id("dual_persona_review");
        let now = timestamp_to_micros(chrono::Utc::now());
        let project_id = params.project_id.clone();
        let branch_id = params.branch_id.clone();
        let scene_id = params.scene_id.clone();
        let fingerprint = params.scene_revision_fingerprint;
        let rounds_completed = params.rounds_completed as i64;
        let status = params.status;

        self.inner
            .pool
            .write({
                let branch_id = branch_id.clone();
                let scene_id = scene_id.clone();
                move |conn| {
                    let tx = conn.transaction()?;
                    let sql = format!("SELECT {SCENE_COLUMNS} FROM scene WHERE id = ?1");
                    let scene = tx.query_row(&sql, rusqlite::params![&scene_id], |row| {
                        crate::sqlite::records::Scene::try_from(row)
                    })?;
                    // Persist only while this job still matches live prose.
                    // A different fingerprint on the row is not enough to
                    // decide: a new job MUST replace an old one after an
                    // edit, but a late finish from the old job must not
                    // replace the new one. The live scene is the tie-break.
                    if Repository::scene_revision_fingerprint(&scene) != fingerprint {
                        tx.commit()?;
                        return Ok(());
                    }
                    tx.execute(
                        "DELETE FROM dual_persona_review WHERE branch_id = ?1 AND scene_id = ?2",
                        rusqlite::params![&branch_id, &scene_id],
                    )?;
                    tx.execute(
                        "INSERT INTO dual_persona_review (id, project_id, branch_id, scene_id, \
                         scene_revision_fingerprint, rounds_completed, status, review_rounds, \
                         created_at, updated_at) \
                         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?9)",
                        rusqlite::params![
                            &id,
                            &project_id,
                            &branch_id,
                            &scene_id,
                            &fingerprint,
                            rounds_completed,
                            &status,
                            &rounds_json,
                            now,
                        ],
                    )?;
                    tx.commit()?;
                    Ok(())
                }
            })
            .await?;
        self.get_dual_persona_review(&branch_id, &scene_id)
            .await?
            .ok_or_else(|| anyhow!("dual_persona_review vanished after upsert"))
    }

    /// Stable identity over the exact fields consumed by scene review.
    pub(crate) fn scene_revision_fingerprint(scene: &Scene) -> String {
        scene_material_fingerprint(
            &scene.summary,
            &scene.full_text,
            &scene.content_rating,
            scene.tone.as_deref(),
        )
    }

    pub async fn get_dual_persona_review(
        &self,
        branch_id: &str,
        scene_id: &str,
    ) -> Result<Option<DualPersonaReview>> {
        let branch_id = branch_id.to_string();
        let scene_id = scene_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {DUAL_PERSONA_REVIEW_COLUMNS} FROM dual_persona_review \
                     WHERE branch_id = ?1 AND scene_id = ?2 LIMIT 1"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row(rusqlite::params![&branch_id, &scene_id], |r| {
                    DualPersonaReview::try_from(r)
                })
                .optional_inner()
            })
            .await
    }

    /// Read the review and its live scene in a single SQLite snapshot.
    pub async fn get_current_dual_persona_review(
        &self,
        branch_id: &str,
        scene_id: &str,
        minimum_rounds: usize,
    ) -> Result<Option<DualPersonaReview>> {
        let branch_id = branch_id.to_string();
        let scene_id = scene_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let tx = conn.savepoint()?;
                Self::current_dual_persona_review_in_conn(
                    &tx,
                    &branch_id,
                    &scene_id,
                    minimum_rounds,
                )
            })
            .await
    }

    pub(super) fn current_dual_persona_review_in_conn(
        conn: &rusqlite::Connection,
        branch_id: &str,
        scene_id: &str,
        minimum_rounds: usize,
    ) -> rusqlite::Result<Option<DualPersonaReview>> {
        let review_sql = format!(
            "SELECT {DUAL_PERSONA_REVIEW_COLUMNS} FROM dual_persona_review
             WHERE branch_id = ?1 AND scene_id = ?2 AND status = 'current' AND rounds_completed >= ?3"
        );
        let Some(review) = conn
            .prepare_cached(&review_sql)?
            .query_row(
                rusqlite::params![branch_id, scene_id, minimum_rounds],
                |row| DualPersonaReview::try_from(row),
            )
            .optional_inner()?
        else {
            return Ok(None);
        };
        let scene_sql =
            format!("SELECT {SCENE_COLUMNS} FROM scene WHERE branch_id = ?1 AND id = ?2");
        let scene = conn
            .prepare_cached(&scene_sql)?
            .query_row(rusqlite::params![branch_id, scene_id], |row| {
                Scene::try_from(row)
            })
            .optional_inner()?;
        Ok(scene
            .filter(|scene| {
                Self::scene_revision_fingerprint(scene) == review.scene_revision_fingerprint
            })
            .filter(|_| {
                review
                    .review_rounds
                    .get("rounds")
                    .and_then(|rounds| rounds.as_array())
                    .is_some_and(|rounds| rounds.len() >= minimum_rounds)
            })
            .map(|_| review))
    }

    pub async fn list_dual_persona_reviews_by_project(
        &self,
        project_id: &str,
    ) -> Result<Vec<DualPersonaReview>> {
        let branch_id = self.active_branch_id(project_id).await?;
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {DUAL_PERSONA_REVIEW_COLUMNS} FROM dual_persona_review \
                     WHERE project_id = ?1 AND branch_id = ?2 \
                     ORDER BY updated_at DESC"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map(rusqlite::params![&project_id, &branch_id], |r| {
                        DualPersonaReview::try_from(r)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn list_all_dual_persona_reviews(
        &self,
        project_id: &str,
    ) -> Result<Vec<DualPersonaReview>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {DUAL_PERSONA_REVIEW_COLUMNS} FROM dual_persona_review \
                     WHERE project_id = ?1 ORDER BY updated_at DESC"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map([&project_id], |r| DualPersonaReview::try_from(r))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }
}
