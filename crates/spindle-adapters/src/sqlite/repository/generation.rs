use super::*;
use crate::ai::{
    HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID, HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID,
    RequestContext,
};
use crate::sqlite::records::{GENERATION_RECEIPT_COLUMNS, StoredGenerationReceipt};
use sha2::{Digest, Sha256};
use std::collections::HashSet;

#[derive(Debug, Clone, Default, PartialEq, Eq, serde::Serialize)]
pub(crate) struct GenerationScope {
    pub project_id: Option<String>,
    pub run_id: Option<String>,
    pub scene_id: Option<String>,
    pub non_draft_template: Option<String>,
}

impl From<&RequestContext> for GenerationScope {
    fn from(context: &RequestContext) -> Self {
        Self {
            project_id: context.project_id.clone(),
            run_id: context.run_id.clone(),
            scene_id: context.scene_id.clone(),
            non_draft_template: context.prompt_template_id.clone().filter(|template| {
                matches!(
                    template.as_str(),
                    HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID
                        | HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID
                )
            }),
        }
    }
}

impl From<&StoredGenerationReceipt> for GenerationScope {
    fn from(receipt: &StoredGenerationReceipt) -> Self {
        Self {
            project_id: receipt.project_id.clone(),
            run_id: receipt.run_id.clone(),
            scene_id: receipt.scene_id.clone(),
            non_draft_template: receipt.non_draft_template.clone(),
        }
    }
}

// A live dispatch renews its hold while waiting for the provider. If its
// process dies, pruning can collect the abandoned hold after five minutes.
const GENERATION_DISPATCH_LEASE: chrono::Duration = chrono::Duration::minutes(5);
const GENERATION_DISPATCH_RENEWAL: std::time::Duration = std::time::Duration::from_secs(60);

pub(crate) enum GenerationParent {
    Continuation(GenerationDispatchHold),
    Revision(GenerationDispatchHold),
    ExactOutput(String),
}

#[derive(Clone)]
struct GenerationAdmission {
    id: String,
    parent_id: String,
    parent_expires_at: row::Timestamp,
    ancestry_digest: [u8; 32],
}

pub(crate) struct GenerationDispatchHold {
    admission: GenerationAdmission,
    pool: SqlitePool,
    renewal: tokio::task::JoinHandle<()>,
    consumed: bool,
}

impl Drop for GenerationDispatchHold {
    fn drop(&mut self) {
        self.renewal.abort();
        if self.consumed {
            return;
        }
        if let Ok(runtime) = tokio::runtime::Handle::try_current() {
            let pool = self.pool.clone();
            let id = self.admission.id.clone();
            runtime.spawn(async move {
                if let Err(error) = pool
                    .write(move |conn| {
                        conn.execute("DELETE FROM generation_dispatch_hold WHERE id = ?1", [id])
                    })
                    .await
                {
                    tracing::warn!(%error, "generation dispatch hold awaits lease cleanup");
                }
            });
        }
    }
}

impl Repository {
    /// Persist an unlinked generation receipt. Existing callers may supply
    /// their own ID and timestamps.
    #[allow(clippy::too_many_arguments)]
    pub async fn insert_generation_receipt(
        &self,
        id: &str,
        project_id: Option<&str>,
        branch_id: Option<&str>,
        route: &str,
        agent_id: &str,
        rating: Option<&str>,
        explicit_capable: bool,
        output_sha256: &str,
        output_text: &str,
        created_at: chrono::DateTime<chrono::Utc>,
        expires_at: chrono::DateTime<chrono::Utc>,
    ) -> Result<()> {
        self.persist_generation_receipt(
            StoredGenerationReceipt {
                id: id.to_owned(),
                project_id: project_id.map(str::to_owned),
                branch_id: branch_id.map(str::to_owned),
                route: route.to_owned(),
                agent_id: agent_id.to_owned(),
                rating: rating.map(str::to_owned),
                explicit_capable,
                output_sha256: output_sha256.to_owned(),
                output_text: output_text.to_owned(),
                created_at,
                expires_at,
                claimed_scene_key: None,
                parent_generation_id: None,
                parent_is_revision: false,
                run_id: None,
                scene_id: None,
                non_draft_template: None,
                model_call_ids: Vec::new(),
            },
            None,
        )
        .await
    }

    /// Hold the parent and its ancestry before the first provider request.
    /// The hold preserves metadata for this dispatch, without extending the grant.
    pub(crate) async fn hold_generation_parent(
        &self,
        parent_id: &str,
    ) -> Result<(GenerationDispatchHold, StoredGenerationReceipt)> {
        let (id, parent_id) = (Ulid::new().to_string(), parent_id.to_owned());
        let (hold_id, source_id) = (id.clone(), parent_id.clone());
        let (source, ancestry_digest) = self
            .with_transaction(move |tx| {
                let conn = tx.raw_tx();
                let lineage = read_generation_lineage(conn, &source_id)?;
                let ancestry_digest = generation_lineage_digest(&lineage)?;
                let source = lineage
                    .into_iter()
                    .next()
                    .context("generation lineage has no source")?;
                ensure_live_generation(&source)?;
                let lease = timestamp_to_micros(chrono::Utc::now() + GENERATION_DISPATCH_LEASE);
                conn.execute(
                "INSERT INTO generation_dispatch_hold (id, parent_generation_id, lease_expires_at)
                 VALUES (?1, ?2, ?3)",
                rusqlite::params![hold_id, source_id, lease],
            )?;
                Ok((source, ancestry_digest))
            })
            .await?;
        let pool = self.inner.pool.clone();
        let renewal_id = id.clone();
        let renewal_pool = pool.clone();
        let renewal = tokio::spawn(async move {
            loop {
                tokio::time::sleep(GENERATION_DISPATCH_RENEWAL).await;
                let id = renewal_id.clone();
                let renewed = renewal_pool
                    .write(move |conn| {
                        let lease =
                            timestamp_to_micros(chrono::Utc::now() + GENERATION_DISPATCH_LEASE);
                        conn.execute(
                        "UPDATE generation_dispatch_hold SET lease_expires_at = ?2 WHERE id = ?1",
                        rusqlite::params![id, lease],
                    )
                    })
                    .await;
                match renewed {
                    Ok(0) => break,
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(%error, "failed to renew generation dispatch hold")
                    }
                }
            }
        });
        Ok((
            GenerationDispatchHold {
                admission: GenerationAdmission {
                    id,
                    parent_id,
                    parent_expires_at: source.expires_at,
                    ancestry_digest,
                },
                pool,
                renewal,
                consumed: false,
            },
            source,
        ))
    }

    pub(crate) async fn persist_generation_receipt(
        &self,
        mut receipt: StoredGenerationReceipt,
        mut parent: Option<GenerationParent>,
    ) -> Result<()> {
        let (hold, is_revision, exact_output) = match parent.as_mut() {
            Some(GenerationParent::Continuation(hold)) => (Some(hold), false, None),
            Some(GenerationParent::Revision(hold)) => (Some(hold), true, None),
            Some(GenerationParent::ExactOutput(hash)) => (None, false, Some(hash.clone())),
            None => (None, false, None),
        };
        let reservation = hold.as_ref().map(|hold| hold.admission.clone());
        self.with_transaction(move |tx| {
            let conn = tx.raw_tx();
            let mut revalidate = None;
            receipt.parent_generation_id = if let Some(admission) = reservation {
                let consumed = conn.execute(
                    "DELETE FROM generation_dispatch_hold WHERE id = ?1 AND parent_generation_id = ?2",
                    rusqlite::params![admission.id, admission.parent_id],
                )?;
                let source_id = admission.parent_id.clone();
                if consumed == 0 {
                    let conflicting_hold: bool = conn.query_row(
                        "SELECT EXISTS (SELECT 1 FROM generation_dispatch_hold WHERE id = ?1)",
                        [&admission.id],
                        |row| row.get(0),
                    )?;
                    anyhow::ensure!(!conflicting_hold, "generation dispatch hold names a different source");
                    revalidate = Some(admission);
                }
                Some(source_id)
            } else if let Some(hash) = exact_output {
                find_exact_generation_parent(conn, &receipt, &hash)?
            } else {
                None
            };
            receipt.parent_is_revision = is_revision;
            if let Some(parent_id) = receipt.parent_generation_id.as_deref() {
                let lineage = read_generation_lineage(conn, parent_id)?;
                let parent = &lineage[0];
                if let Some(admission) = revalidate {
                    // Collection can remove the lease before the source grant
                    // expires. Only the same live ancestry can replace it.
                    anyhow::ensure!(
                        parent.expires_at.min(admission.parent_expires_at) > chrono::Utc::now(),
                        "generation dispatch lost its hold and the original source has expired",
                    );
                    anyhow::ensure!(
                        generation_lineage_digest(&lineage)? == admission.ancestry_digest,
                        "generation ancestry changed after dispatch admission",
                    );
                }
                ensure_same_lineage_scope(&receipt, parent)?;
            }
            let inserted = conn.execute(
                "INSERT INTO generation_receipt
                 (id, project_id, branch_id, route, agent_id, rating,
                  explicit_capable, output_sha256, output_text, created_at, expires_at,
                  parent_generation_id, run_id, scene_id, non_draft_template, model_call_ids, parent_is_revision)
                 VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16, ?17)
                 ON CONFLICT(id) DO UPDATE SET
                   project_id = excluded.project_id,
                   branch_id = excluded.branch_id,
                   route = excluded.route,
                   agent_id = excluded.agent_id,
                   rating = excluded.rating,
                   explicit_capable = excluded.explicit_capable,
                   output_sha256 = excluded.output_sha256,
                   output_text = excluded.output_text,
                   created_at = excluded.created_at,
                   expires_at = excluded.expires_at
                 WHERE generation_receipt.parent_generation_id IS NULL
                   AND excluded.parent_generation_id IS NULL
                   AND NOT EXISTS (
                       SELECT 1 FROM generation_dispatch_hold
                        WHERE parent_generation_id = generation_receipt.id
                   )",
                rusqlite::params![
                    receipt.id,
                    receipt.project_id,
                    receipt.branch_id,
                    receipt.route,
                    receipt.agent_id,
                    receipt.rating,
                    receipt.explicit_capable as i64,
                    receipt.output_sha256,
                    receipt.output_text,
                    timestamp_to_micros(receipt.created_at),
                    timestamp_to_micros(receipt.expires_at),
                    receipt.parent_generation_id,
                    receipt.run_id,
                    receipt.scene_id,
                    receipt.non_draft_template,
                    serde_json::to_string(&receipt.model_call_ids)?,
                    receipt.parent_is_revision,
                ],
            )?;
            anyhow::ensure!(inserted == 1, "generation receipt changed while being published");
            Ok(())
        }).await?;
        if let Some(hold) = hold {
            hold.consumed = true;
        }
        Ok(())
    }

    /// Expired receipts are no longer usable as grants. Keep the metadata of
    /// expired ancestors for live descendants and provider calls already admitted.
    pub async fn get_generation_receipt(
        &self,
        id: &str,
    ) -> Result<Option<StoredGenerationReceipt>> {
        let id = id.to_owned();
        self.with_transaction(move |tx| {
            let conn = tx.raw_tx();
            let now = timestamp_to_micros(chrono::Utc::now());
            conn.execute(
                "DELETE FROM generation_dispatch_hold WHERE lease_expires_at <= ?1",
                [now],
            )?;
            conn.execute(
                "WITH RECURSIVE live_ancestors(id) AS (
                    SELECT parent_generation_id FROM generation_receipt
                    WHERE expires_at > ?1 AND parent_generation_id IS NOT NULL
                    UNION
                    SELECT parent_generation_id FROM generation_dispatch_hold
                    UNION
                    SELECT r.parent_generation_id
                    FROM generation_receipt r JOIN live_ancestors a ON r.id = a.id
                    WHERE r.parent_generation_id IS NOT NULL
                 )
                 DELETE FROM generation_receipt WHERE expires_at <= ?1
                   AND id NOT IN (SELECT id FROM live_ancestors)",
                [now],
            )?;
            Ok(read_generation_receipt(conn, &id)?
                .filter(|receipt| timestamp_to_micros(receipt.expires_at) > now))
        })
        .await
    }
}

/// An older client can inherit a unique, live exact match. Resolve the
/// fallback under the same writer transaction that publishes the new receipt.
fn find_exact_generation_parent(
    conn: &rusqlite::Connection,
    receipt: &StoredGenerationReceipt,
    output_sha256: &str,
) -> Result<Option<String>> {
    let mut stmt = conn.prepare_cached(
        "SELECT id FROM generation_receipt
         WHERE route = ?1 AND agent_id = ?2 AND rating IS ?3 AND output_sha256 = ?4
           AND project_id IS ?5 AND run_id IS ?6 AND scene_id IS ?7
           AND non_draft_template IS ?8 AND expires_at > ?9
         LIMIT 2",
    )?;
    let mut matches = stmt.query(rusqlite::params![
        receipt.route,
        receipt.agent_id,
        receipt.rating,
        output_sha256,
        receipt.project_id,
        receipt.run_id,
        receipt.scene_id,
        receipt.non_draft_template,
        timestamp_to_micros(chrono::Utc::now()),
    ])?;
    let first = matches.next()?.map(|row| row.get(0)).transpose()?;
    Ok(if matches.next()?.is_none() {
        first
    } else {
        None
    })
}

fn read_generation_receipt(
    conn: &rusqlite::Connection,
    id: &str,
) -> Result<Option<StoredGenerationReceipt>> {
    let sql = format!("SELECT {GENERATION_RECEIPT_COLUMNS} FROM generation_receipt WHERE id = ?1");
    Ok(conn
        .prepare_cached(&sql)?
        .query_row([id], |row| StoredGenerationReceipt::try_from(row))
        .optional_inner()?)
}

pub(super) fn ensure_live_generation(receipt: &StoredGenerationReceipt) -> Result<()> {
    anyhow::ensure!(
        receipt.expires_at > chrono::Utc::now(),
        "generation_id {:?} was not found or has expired",
        receipt.id,
    );
    Ok(())
}

fn ensure_same_lineage_scope(
    child: &StoredGenerationReceipt,
    parent: &StoredGenerationReceipt,
) -> Result<()> {
    let compatible = if child.parent_is_revision {
        // A revision can use the current cleared agent and narrow a
        // formerly unplaced source to its claimed project and scene.
        child.route == "draft"
            && child.non_draft_template.is_none()
            && parent.non_draft_template.is_none()
            && child.run_id == parent.run_id
            && parent
                .project_id
                .as_ref()
                .is_none_or(|id| child.project_id.as_ref() == Some(id))
            && parent
                .scene_id
                .as_ref()
                .is_none_or(|id| child.scene_id.as_ref() == Some(id))
    } else {
        child.agent_id == parent.agent_id
            && GenerationScope::from(child) == GenerationScope::from(parent)
    };
    anyhow::ensure!(
        child.route == parent.route && child.rating == parent.rating && compatible,
        "parent_generation_id {:?} has a different generation scope",
        parent.id,
    );
    Ok(())
}

fn read_generation_lineage(
    conn: &rusqlite::Connection,
    id: &str,
) -> Result<Vec<StoredGenerationReceipt>> {
    let mut lineage = Vec::new();
    let mut seen = HashSet::new();
    let mut next = Some(id.to_owned());
    while let Some(id) = next {
        anyhow::ensure!(
            seen.insert(id.clone()),
            "generation lineage contains a cycle at {id:?}"
        );
        let receipt = read_generation_receipt(conn, &id)?
            .with_context(|| format!("generation_id {id:?} was not found or has expired"))?;
        if let Some(child) = lineage.last() {
            ensure_same_lineage_scope(child, &receipt)?;
        }
        next = receipt.parent_generation_id.clone();
        lineage.push(receipt);
    }
    Ok(lineage)
}

fn generation_lineage_digest(lineage: &[StoredGenerationReceipt]) -> Result<[u8; 32]> {
    // A scene claim can change while a provider is running. Bind the admission
    // to the ancestry used for the request and check grant expiry separately.
    let mut digest = Sha256::new();
    for receipt in lineage {
        serde_json::to_writer(
            &mut digest,
            &(
                &receipt.id,
                GenerationScope::from(receipt),
                &receipt.branch_id,
                &receipt.route,
                &receipt.agent_id,
                &receipt.rating,
                receipt.explicit_capable,
                &receipt.output_sha256,
                &receipt.output_text,
                receipt.created_at,
                &receipt.parent_generation_id,
                receipt.parent_is_revision,
                &receipt.model_call_ids,
            ),
        )?;
    }
    Ok(digest.finalize().into())
}

use spindle_core::models::{DraftSaveReceipt, SaveSceneDraftInput, SaveSceneDraftOperation};

pub(super) fn read_draft_receipt(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    operation_id: &str,
) -> Result<Option<DraftSaveReceipt>> {
    let json: Option<String> = conn
        .query_row(
            "SELECT receipt_json FROM draft_save_receipt
             WHERE project_id = ?1 AND branch_id = ?2 AND operation_id = ?3",
            rusqlite::params![project_id, branch_id, operation_id],
            |row| row.get(0),
        )
        .optional_inner()?;
    json.map(|raw| serde_json::from_str(&raw).context("stored draft save receipt is corrupt"))
        .transpose()
}

impl Repository {
    pub(crate) async fn draft_save_receipt(
        &self,
        project_id: &str,
        branch_id: &str,
        operation_id: &str,
    ) -> Result<Option<DraftSaveReceipt>> {
        let (project_id, branch_id, operation_id) = (
            project_id.to_owned(),
            branch_id.to_owned(),
            operation_id.to_owned(),
        );
        self.inner
            .pool
            .read(move |conn| {
                Ok(read_draft_receipt(
                    conn,
                    &project_id,
                    &branch_id,
                    &operation_id,
                ))
            })
            .await?
    }
}

impl CanonTransaction<'_> {
    pub(crate) fn attribute_draft_generation(
        &self,
        generation_id: &str,
        scene: &Scene,
        scene_key: &str,
        expected_run: Option<&str>,
    ) -> Result<()> {
        let conn = self.raw_tx();
        let lineage = read_generation_lineage(conn, generation_id)?;
        let leaf = &lineage[0];
        ensure_live_generation(leaf)?;
        anyhow::ensure!(
            leaf.route == "draft" && leaf.non_draft_template.is_none(),
            "generation_id {generation_id:?} does not identify a scene draft",
        );
        // Composite commits resolve the trimmed run ID, but existing
        // generation receipts can carry the caller's original spelling.
        let trimmed_run = expected_run.map(str::trim).filter(|run| !run.is_empty());
        let expected_run = expected_run.or_else(|| {
            self.authoring_draft
                .as_ref()
                .map(|draft| draft.target.run_id.as_str())
        });
        anyhow::ensure!(
            leaf.project_id
                .as_ref()
                .is_none_or(|project| project == &scene.project_id)
                && leaf.scene_id.as_ref().is_none_or(|id| id == &scene.id)
                && leaf.run_id.as_deref().is_none_or(|run| {
                    expected_run.is_none_or(|expected| run == expected || trimmed_run == Some(run))
                }),
            "generation_id {generation_id:?} has a different scene scope",
        );

        let linked = lineage.len() > 1;
        let mut seen = HashSet::new();
        for receipt in lineage {
            anyhow::ensure!(
                receipt
                    .branch_id
                    .as_ref()
                    .is_none_or(|branch| branch == &scene.branch_id),
                "generation_id {:?} has a different branch scope",
                receipt.id,
            );
            if (linked || receipt.claimed_scene_key.is_some())
                && receipt.claimed_scene_key.as_deref() != Some(scene_key)
            {
                claim_generation_receipt_in_tx(conn, &receipt.id, scene_key)?;
            }
            for call_id in receipt.model_call_ids {
                if !seen.insert(call_id.clone()) {
                    continue;
                }
                let updated = conn.execute(
                    "UPDATE model_call
                     SET scene_id = ?1,
                         project_id = COALESCE(project_id, ?3),
                         payload = json_set(payload, '$.scene_id', ?1,
                                            '$.project_id', COALESCE(project_id, ?3))
                     WHERE id = ?2 AND route = 'draft'
                       AND COALESCE(prompt_template_id, '') NOT IN (?6, ?7)
                       AND (project_id = ?3 OR project_id IS NULL)
                       AND (scene_id = ?1 OR scene_id IS NULL)
                       AND run_id IS ?4
                       AND json_extract(payload, '$.model_name') = ?5
                       AND (project_id IS ?8 OR (?8 IS NULL AND scene_id = ?1))",
                    rusqlite::params![
                        scene.id,
                        call_id,
                        scene.project_id,
                        receipt.run_id,
                        receipt.agent_id,
                        HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID,
                        HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID,
                        receipt.project_id,
                    ],
                )?;
                anyhow::ensure!(
                    !linked || updated == 1,
                    "model call {call_id:?} is missing or has a different generation scope",
                );
            }
        }
        Ok(())
    }

    pub(crate) fn replay_draft_save(
        &self,
        project_id: &str,
        operation: &SaveSceneDraftOperation,
    ) -> Result<Option<DraftSaveReceipt>> {
        read_draft_receipt(
            self.raw_tx(),
            project_id,
            &operation.branch_id,
            &operation.id,
        )
    }

    pub(crate) fn record_draft_save(
        &self,
        project_id: &str,
        operation: &SaveSceneDraftOperation,
        receipt: &DraftSaveReceipt,
    ) -> Result<()> {
        self.raw_tx().execute(
            "INSERT INTO draft_save_receipt (project_id, branch_id, operation_id, receipt_json)
             VALUES (?1, ?2, ?3, ?4)",
            rusqlite::params![
                project_id,
                operation.branch_id,
                operation.id,
                serde_json::to_string(receipt)?,
            ],
        )?;
        Ok(())
    }

    pub(crate) fn check_revision_grant(
        &self,
        input: &SaveSceneDraftInput,
        branch_id: &str,
    ) -> Result<()> {
        let Some(generation_id) = input
            .generation_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        else {
            return Ok(());
        };
        let now = timestamp_to_micros(chrono::Utc::now());
        let valid: bool = self.raw_tx().query_row(
            "SELECT EXISTS (
                 SELECT 1 FROM generation_receipt
                 WHERE id = ?1 AND expires_at > ?2 AND route = 'draft'
                   AND (project_id IS NULL OR project_id = ?3)
                   AND (branch_id IS NULL OR branch_id = ?4)
                   AND (rating IS NULL OR rating = ?5)
             )",
            rusqlite::params![
                generation_id,
                now,
                input.project_id,
                branch_id,
                input.content_rating.as_str()
            ],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            valid,
            "revision generation grant expired, was not found, or has a different scope; restore valid authorization or explicitly redraft"
        );
        Ok(())
    }
}
