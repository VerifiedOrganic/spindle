//! Entity extraction is checkpointed by a completed source slice. A mention is
//! not a checkpoint: one completed slice can produce zero or many mentions.
use super::*;
use crate::ai::ContentPolicyRefusal;
use rusqlite::{Connection, Transaction, TransactionBehavior};
use std::collections::BTreeMap;
use std::fs::File;

pub(crate) struct ImportSegmentKey {
    pub project_id: String,
    pub session_id: String,
    pub segment_id: String,
    pub document_id: String,
    pub source_sha256: String,
    pub start: i64,
    pub end: i64,
}

pub(crate) struct SegmentOutput {
    pub candidates: Vec<(
        CreateImportEntityMentionParams,
        Option<CreateImportReviewItemParams>,
    )>,
    pub warning: Option<ContentPolicyRefusal>,
}

pub(crate) struct ExtractionState {
    pub session: ImportSession,
    pub mentions: Vec<ImportEntityMention>,
    pub reviews: Vec<ImportReviewItem>,
    pub completed: Vec<String>,
    pub changed: Vec<String>,
}

impl Repository {
    /// Serialize extraction for a session across processes, including the
    /// provider round trip. Do not hold the SQLite writer during that call.
    /// Keep the inode in runtime/ so a new opener cannot bypass a waiter.
    pub(crate) async fn claim_extraction(&self, session: &str) -> Result<Arc<File>> {
        let parent = self
            .pool()
            .db_path()
            .parent()
            .filter(|dir| !dir.as_os_str().is_empty())
            .unwrap_or_else(|| self.data_dir());
        let dir = crate::workspace::runtime_dir(parent);
        let digest = crate::sqlite::import::sha256_hex(session.as_bytes());
        let lock = tokio::task::spawn_blocking(move || -> Result<_> {
            std::fs::create_dir_all(&dir)?;
            let lock = File::options()
                .create(true)
                .read(true)
                .write(true)
                .truncate(false)
                .open(dir.join(format!("import-{digest}.lock")))?;
            Ok(lock)
        })
        .await??;
        // A duplicate must leave the blocking pool available to the owner
        // (for example to resolve a provider address). Dropping this future
        // cancels the wait without leaving a worker stuck on an OS lock.
        loop {
            match lock.try_lock() {
                Ok(()) => return Ok(Arc::new(lock)),
                Err(std::fs::TryLockError::WouldBlock) => {
                    tokio::time::sleep(std::time::Duration::from_millis(25)).await;
                }
                Err(std::fs::TryLockError::Error(err)) => {
                    return Err(err).context("acquiring import extraction lock");
                }
            }
        }
    }

    pub(crate) async fn extraction_state(&self, session_id: &str) -> Result<ExtractionState> {
        let id = session_id.to_owned();
        self.pool()
            .read(move |conn| {
                if conn.is_autocommit() {
                    let tx = conn.transaction()?;
                    let state = read_state(&tx, &id)?;
                    tx.commit()?;
                    Ok(state)
                } else {
                    read_state(conn, &id)
                }
            })
            .await
    }

    pub(crate) async fn finish_extraction_segment(
        &self,
        claim: Arc<File>,
        key: ImportSegmentKey,
        output: SegmentOutput,
    ) -> Result<()> {
        self.pool()
            .write(move |conn| {
                // If the future is cancelled the queued writer still owns its
                // share of the claim until the transaction is resolved.
                let _claim = claim;
                Ok((|| -> Result<()> {
                    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
                    finish_segment_in_tx(&tx, &key, output)?;
                    tx.commit()?;
                    Ok(())
                })())
            })
            .await?
    }
}

fn read_state(conn: &Connection, id: &str) -> rusqlite::Result<ExtractionState> {
    let session = conn.query_row(
        &format!("SELECT {IMPORT_SESSION_COLUMNS} FROM import_session WHERE id=?1"),
        [id],
        |r| ImportSession::try_from(r),
    )?;
    let mentions = conn
        .prepare_cached(&format!(
            "SELECT {IMPORT_ENTITY_MENTION_COLUMNS} FROM import_entity_mention
         WHERE session_id=?1 ORDER BY created_at, rowid"
        ))?
        .query_map([id], |r| ImportEntityMention::try_from(r))?
        .collect::<rusqlite::Result<_>>()?;
    let reviews = conn
        .prepare_cached(&format!(
            "SELECT {IMPORT_REVIEW_ITEM_COLUMNS} FROM import_review_item
         WHERE session_id=?1 ORDER BY created_at, rowid"
        ))?
        .query_map([id], |r| ImportReviewItem::try_from(r))?
        .collect::<rusqlite::Result<_>>()?;
    let completed = conn
        .prepare_cached(
            "SELECT segment_id FROM current_import_extraction
         WHERE session_id=?1 ORDER BY segment_id",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    // An earlier output has an identified owner. Do not treat it as
    // unmarked legacy work if the source was subsequently replaced.
    let changed = conn
        .prepare_cached(
            "SELECT segment_id FROM import_segment_completion
         WHERE session_id=?1 AND pass_name='entity_extraction'
         EXCEPT SELECT segment_id FROM current_import_extraction WHERE session_id=?1",
        )?
        .query_map([id], |r| r.get(0))?
        .collect::<rusqlite::Result<_>>()?;
    Ok(ExtractionState {
        session,
        mentions,
        reviews,
        completed,
        changed,
    })
}

fn finish_segment_in_tx(
    tx: &Transaction<'_>,
    key: &ImportSegmentKey,
    output: SegmentOutput,
) -> Result<()> {
    let current: bool = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM import_segment s
           JOIN import_source_document d ON d.id=s.source_document_id AND d.session_id=s.session_id
           JOIN import_session i ON i.id=s.session_id
           WHERE s.id=?1 AND s.session_id=?2 AND s.segment_type='scene'
           AND i.project_id=?3 AND d.id=?4 AND d.normalized_sha256=?5
           AND s.start_offset=?6 AND s.end_offset=?7)",
        rusqlite::params![
            key.segment_id,
            key.session_id,
            key.project_id,
            key.document_id,
            key.source_sha256,
            key.start,
            key.end
        ],
        |row| row.get(0),
    )?;
    anyhow::ensure!(
        current,
        "import source changed during extraction, retry the current session"
    );
    let previous = tx.query_row(
        "SELECT EXISTS(SELECT 1 FROM current_import_extraction
                  WHERE session_id=?1 AND segment_id=?2),
                EXISTS(SELECT 1 FROM import_segment_completion
                  WHERE session_id=?1 AND pass_name='entity_extraction' AND segment_id=?2)",
        [&key.session_id, &key.segment_id],
        |r| Ok((r.get::<_, bool>(0)?, r.get::<_, bool>(1)?)),
    )?;
    if previous.0 {
        return Ok(());
    }
    anyhow::ensure!(
        !previous.1,
        "import source revision changed during extraction"
    );
    let reviews_changed = reconcile_segment_rows(tx, key, output)?;
    let now = timestamp_to_micros(chrono::Utc::now());
    tx.execute(
        "INSERT INTO import_segment_completion
            (session_id,pass_name,segment_id,source_document_id,source_sha256,start_offset,end_offset,completed_at)
         VALUES (?1,'entity_extraction',?2,?3,?4,?5,?6,?7)",
        rusqlite::params![
            key.session_id,key.segment_id,key.document_id,key.source_sha256,
            key.start,key.end,now,
        ],
    )?;
    let (docs, scenes, finished, reviews, open) = tx.query_row(
        "SELECT (SELECT count(*) FROM import_source_document WHERE session_id=?1),
                (SELECT count(*) FROM import_segment WHERE session_id=?1 AND segment_type='scene'),
                (SELECT count(*) FROM current_import_extraction WHERE session_id=?1),
                count(*),count(*) FILTER (WHERE status='open')
           FROM import_review_item WHERE session_id=?1",
        [&key.session_id],
        |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?, r.get(3)?, r.get(4)?)),
    )?;
    let progress =
        crate::sqlite::import_service::import_progress(docs, docs, scenes, finished, reviews, open);
    let wrote_extraction_progress = tx.execute(
        "UPDATE import_session SET active_pass='entity_extraction',progress=?1,
                session_status=?2,updated_at=?3 WHERE id=?4
            AND active_pass IN ('structural_analysis','entity_extraction')
            AND session_status!='hydrated' AND hydration_report IS NULL",
        rusqlite::params![
            serde_json::to_string(&progress)?,
            if open > 0 { "review_needed" } else { "running" },
            now,
            key.session_id
        ],
    )?;
    if wrote_extraction_progress == 0 && reviews_changed {
        // A later pass owns the session state, but its review counts must
        // still reflect work committed by this extraction transaction.
        tx.execute(
            "UPDATE import_session
             SET progress=json_set(progress, '$.total_review_items', ?2, '$.open_review_items', ?3),
                 updated_at=?4 WHERE id=?1",
            rusqlite::params![key.session_id, reviews, open, now],
        )?;
    }
    Ok(())
}

/// Old builds committed each mention before its matching review. Keep IDs
/// referenced by decisions and clusters, fill in missing outputs, and stop
/// instead of deleting unrecognised legacy work.
fn reconcile_segment_rows(
    tx: &Transaction<'_>,
    key: &ImportSegmentKey,
    output: SegmentOutput,
) -> Result<bool> {
    let mut legacy = tx
        .prepare_cached(&format!(
            "SELECT {IMPORT_ENTITY_MENTION_COLUMNS} FROM import_entity_mention
         WHERE session_id=?1 AND segment_id=?2"
        ))?
        .query_map([&key.session_id, &key.segment_id], |r| {
            ImportEntityMention::try_from(r)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let reviews = tx
        .prepare_cached(&format!(
            "SELECT {IMPORT_REVIEW_ITEM_COLUMNS} FROM import_review_item
         WHERE session_id=?1 AND pass_name='entity_extraction'
         AND EXISTS (SELECT 1 FROM json_each(related_segment_ids) WHERE value=?2)
         ORDER BY created_at, rowid"
        ))?
        .query_map([&key.session_id, &key.segment_id], |r| {
            ImportReviewItem::try_from(r)
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut reviews_changed = reconcile_fallback_warnings(tx, key, &reviews, output.warning)?;
    for (mention, review) in output.candidates {
        let id = if let Some(i) = legacy.iter().position(|old| {
            old.entity_kind == mention.entity_kind
                && old.normalized_name == mention.normalized_name
                && old.surface_form == mention.surface_form
        }) {
            legacy.swap_remove(i).id
        } else {
            let id = mint_id("import_entity_mention");
            insert_mention(tx, &id, &mention)?;
            id
        };
        if let Some(mut review) = review
            && !reviews
                .iter()
                .any(|item| item.related_entity_ids.contains(&id))
        {
            review.related_entity_ids.push(id);
            insert_review(tx, &mint_id("import_review_item"), &review)?;
            reviews_changed = true;
        }
    }
    anyhow::ensure!(
        legacy.is_empty(),
        "segment {} has conflicting unmarked import mentions. Preserve this session and import the revised source separately",
        key.segment_id
    );
    Ok(reviews_changed)
}

const FALLBACK_REVIEW_TITLE: &str = "Model refused entity extraction (content policy)";
const FALLBACK_DESCRIPTION_PREFIX: &str = "The import model (";
const FALLBACK_DESCRIPTION_SUFFIX: &str = ") refused this segment on content-policy grounds; local extraction still ran. Route import to an explicit-cleared agent (see `route_import_to_explicit`) to avoid this. Detail: ";

const DUPLICATE_FALLBACK_NOTE: &str = "Automatically skipped as a duplicate fallback warning for the same provider endpoint and scene.";

#[derive(Default)]
struct FallbackReviewGroup<'a> {
    untouched: Vec<&'a str>,
    has_decision: bool,
}

fn legacy_fallback_endpoint<'a>(review: &'a ImportReviewItem, segment_id: &str) -> Option<&'a str> {
    if review.item_kind != "entity"
        || review.severity != "warning"
        || review.title != FALLBACK_REVIEW_TITLE
        || !matches!(review.related_segment_ids.as_slice(), [id] if id == segment_id)
        || !review.related_entity_ids.is_empty()
        || review.confidence.is_some()
    {
        return None;
    }
    // The shipped warning recorded its endpoint before the provider's
    // free-form detail. Keep descriptions with uncertain provenance intact.
    let (endpoint, _) = review
        .description
        .strip_prefix(FALLBACK_DESCRIPTION_PREFIX)?
        .split_once(FALLBACK_DESCRIPTION_SUFFIX)?;
    let url = reqwest::Url::parse(endpoint).ok()?;
    (matches!(url.scheme(), "http" | "https") && url.host_str().is_some()).then_some(endpoint)
}

fn reconcile_fallback_warnings(
    tx: &Transaction<'_>,
    key: &ImportSegmentKey,
    reviews: &[ImportReviewItem],
    refusal: Option<ContentPolicyRefusal>,
) -> Result<bool> {
    let mut groups = BTreeMap::<&str, FallbackReviewGroup<'_>>::new();
    for review in reviews {
        let Some(endpoint) = legacy_fallback_endpoint(review, &key.segment_id) else {
            continue;
        };
        // An earlier automatic skip records redundant work. It cannot
        // stand in for the remaining open warning on another recovery.
        if review.status == "skipped"
            && review.resolver_notes.as_deref() == Some(DUPLICATE_FALLBACK_NOTE)
        {
            continue;
        }
        let group = groups.entry(endpoint).or_default();
        if review.status == "open"
            && review.proposed_correction.is_none()
            && review.resolver_notes.is_none()
            && review.created_at == review.updated_at
        {
            group.untouched.push(&review.id);
        } else {
            group.has_decision = true;
        }
    }

    let mut changed = false;
    let now = timestamp_to_micros(chrono::Utc::now());
    for group in groups.values() {
        // Preserve every author edit. If there is none, the oldest untouched
        // row remains open. Hydration can still resolve every historical ID.
        for id in group
            .untouched
            .iter()
            .skip(usize::from(!group.has_decision))
        {
            tx.execute(
                "UPDATE import_review_item SET status='skipped', resolver_notes=?2, updated_at=?3
                 WHERE id=?1",
                rusqlite::params![id, DUPLICATE_FALLBACK_NOTE, now],
            )?;
            changed = true;
        }
    }

    if let Some(refusal) = refusal
        && !groups.contains_key(refusal.endpoint.as_str())
    {
        insert_review(
            tx,
            &mint_id("import_review_item"),
            &CreateImportReviewItemParams {
                session_id: key.session_id.clone(),
                pass_name: "entity_extraction".into(),
                item_kind: "entity".into(),
                severity: "warning".into(),
                status: "open".into(),
                title: FALLBACK_REVIEW_TITLE.into(),
                description: format!(
                    "{FALLBACK_DESCRIPTION_PREFIX}{}{FALLBACK_DESCRIPTION_SUFFIX}{}",
                    refusal.endpoint, refusal.detail
                ),
                related_segment_ids: vec![key.segment_id.clone()],
                related_entity_ids: Vec::new(),
                confidence: None,
                proposed_correction: None,
                resolver_notes: None,
            },
        )?;
        changed = true;
    }
    Ok(changed)
}
