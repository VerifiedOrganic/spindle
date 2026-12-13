//! Branch snapshot capture and rewind. The manifest defines ownership independently
//! of the foreign keys, which can link entities from different branches.
use super::*;
use base64::prelude::{BASE64_STANDARD, Engine as _};
use rusqlite::types::Value as SqlValue;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior, params};
use serde_json::Map;
use std::borrow::Cow;
use std::collections::{BTreeMap, BTreeSet};

mod implicit_refs;
mod search;
use search::RewindSearchDocument;

type SnapshotRow = Map<String, Value>;
type RowsByTable = BTreeMap<String, Vec<SnapshotRow>>;
type RowKey = Vec<String>;
const STATE_RESTORE_ORDER: &str = "$state_restore_order";

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub enum SnapshotVersion {
    #[default]
    Legacy,
    Current,
}

impl SnapshotVersion {
    fn number(self) -> u32 {
        match self {
            Self::Legacy => 1,
            Self::Current => 2,
        }
    }

    pub(crate) fn format(self) -> &'static str {
        match self {
            Self::Legacy => "spindle-save-point-v1",
            Self::Current => "spindle-save-point-v2",
        }
    }
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct BranchRestoreSnapshot {
    pub version: SnapshotVersion,
    pub rows_by_table: RowsByTable,
}

#[derive(Clone, Copy)]
pub(crate) enum Owner {
    ProjectBranch,
    Branch,
    Parent {
        table: &'static str,
        column: &'static str,
    },
}

#[derive(Clone, Copy)]
pub(crate) struct RestoreTable {
    pub(crate) name: &'static str,
    pub(crate) owner: Owner,
    // A non-identity column in the table's immediate unique index. SQLite
    // checks uniqueness per statement, even when foreign keys are deferred.
    parking_column: Option<&'static str>,
}

impl RestoreTable {
    const fn scoped(name: &'static str, parking_column: Option<&'static str>) -> Self {
        Self {
            name,
            owner: Owner::ProjectBranch,
            parking_column,
        }
    }

    const fn branch(name: &'static str, parking_column: Option<&'static str>) -> Self {
        Self {
            name,
            owner: Owner::Branch,
            parking_column,
        }
    }

    const fn attached(name: &'static str, table: &'static str, column: &'static str) -> Self {
        Self {
            name,
            owner: Owner::Parent { table, column },
            parking_column: Some(column),
        }
    }
}

// v2 ownership contract. Parents precede their owned dependents. Branch
// edges and authored evidence keep their own branch, even when they refer
// to an entity inherited from another branch.
pub(crate) const BRANCH_RESTORE_MANIFEST: &[RestoreTable] = &[
    RestoreTable::scoped("character", Some("normalized_name")),
    RestoreTable::scoped("location", None),
    RestoreTable::scoped("scene", Some("scene_order")),
    RestoreTable::scoped("timeline_event", Some("title")),
    RestoreTable::scoped("canonical_fact", None),
    RestoreTable::scoped("character_arc", None),
    RestoreTable::scoped("knowledge_fact", Some("normalized_fact")),
    RestoreTable::attached("character_voice_profile", "character", "character_id"),
    RestoreTable::attached("character_emotional_profile", "character", "character_id"),
    RestoreTable::attached("character_birth", "character", "character_id"),
    RestoreTable::attached("scene_clock", "scene", "scene_id"),
    RestoreTable::attached("scene_source_link", "scene", "scene_id"),
    RestoreTable::attached(
        "timeline_event_clock",
        "timeline_event",
        "timeline_event_id",
    ),
    RestoreTable::scoped("character_state", None),
    RestoreTable::scoped("future_knowledge", None),
    RestoreTable::scoped("temporal_intervention", None),
    RestoreTable::scoped("progression_event", None),
    RestoreTable::scoped("pacing_tracker", Some("character_arc_id")),
    RestoreTable::scoped("chapter_plan", Some("chapter_number")),
    RestoreTable::scoped("chapter_summary", Some("chapter_number")),
    RestoreTable::scoped("pacing_curve", Some("book_number")),
    RestoreTable::scoped("pacing_config", None),
    RestoreTable::scoped("narrative_promise", None),
    RestoreTable::scoped("plot_line", Some("normalized_name")),
    RestoreTable::scoped("conflict", Some("normalized_name")),
    RestoreTable::scoped("theme", None),
    RestoreTable::scoped("motif", Some("normalized_name")),
    RestoreTable::scoped("faction", Some("normalized_name")),
    RestoreTable::scoped("religion", Some("normalized_name")),
    RestoreTable::scoped("economy", Some("normalized_name")),
    RestoreTable::scoped("term", Some("normalized_term")),
    RestoreTable::scoped("system_overlay", Some("normalized_name")),
    RestoreTable::scoped("world_state", Some("location_id")),
    RestoreTable::scoped("world_rule", Some("rule_name")),
    RestoreTable::scoped("scene_version", Some("version_number")),
    RestoreTable::scoped("scene_beat_annotation", Some("scene_id")),
    RestoreTable::scoped("dual_persona_review", Some("scene_id")),
    RestoreTable::scoped("revision_marker", Some("marker_type")),
    RestoreTable::branch("book_outline", Some("book_id")),
    RestoreTable::branch("chapter_outline", Some("chapter_id")),
    RestoreTable::branch("relates_to", None),
    RestoreTable::branch("relationship_scene_delta", None),
    RestoreTable::scoped("knows", None),
    RestoreTable::scoped("research_usage", None),
    RestoreTable::scoped("project_quantity_scheme", None),
    RestoreTable::scoped("quantity_state", None),
    RestoreTable::scoped("book_digest", Some("book_number")),
    RestoreTable::scoped("voice_anchor", None),
];

pub(crate) const PRE_VOICE_ORIGIN_MANIFEST_VERSION: u64 = 1;
pub(crate) const PRE_CHAPTER_OUTLINE_ORIGIN_MANIFEST_VERSION: u64 = 2;
pub(crate) const DEPENDENCY_MANIFEST_VERSION: u64 = 3;

#[derive(Debug, Clone, PartialEq)]
pub(crate) struct BranchPreImage {
    pub(crate) project_id: String,
    pub(crate) branch_id: String,
    pub(crate) branch_name: String,
    selection_updated_at: i64,
    pub(crate) snapshot: BranchRestoreSnapshot,
}

#[derive(Clone)]
pub(crate) struct SavePointPublication {
    pub(crate) id: String,
    pub(crate) name: String,
    pub(crate) description: Option<String>,
    pub(crate) relative_path: String,
    pub(crate) sha256: String,
    pub(crate) records: usize,
    pub(crate) created_at: i64,
}

impl Repository {
    /// Pin the active branch and all its authored rows to one SQLite read view.
    pub(crate) async fn capture_branch_pre_image(
        &self,
        project_id: &str,
        expected_branch: Option<&str>,
        desired: Option<&BranchRestoreSnapshot>,
    ) -> Result<BranchPreImage> {
        let project_id = project_id.to_string();
        let expected_branch = expected_branch.map(str::to_owned);
        let desired = desired.cloned();
        self.inner
            .pool
            .read(move |conn| {
                Ok((|| {
                    let tx = conn.transaction()?;
                    let pre_image =
                        BranchPreImage::capture(&tx, &project_id, expected_branch.as_deref())?;
                    if let Some(desired) = desired {
                        BranchRestoreTransaction {
                            conn: &tx,
                            pre_image: &pre_image,
                        }
                        .preflight_restore_in_tx(&pre_image.branch_id, &desired)?;
                    }
                    tx.commit()?;
                    Ok(pre_image)
                })())
            })
            .await?
    }

    /// Check an already registered checkpoint against the snapshot schema,
    /// independently of later changes to the branch's live rows.
    pub(crate) async fn verify_published_snapshot_rows(
        &self,
        project_id: &str,
        branch_id: &str,
        snapshot: BranchRestoreSnapshot,
    ) -> Result<()> {
        let project_id = project_id.to_owned();
        let branch_id = branch_id.to_owned();
        self.pool()
            .read(move |conn| {
                Ok((|| {
                    anyhow::ensure!(
                        snapshot.rows_by_table.len() == BRANCH_RESTORE_MANIFEST.len(),
                        "snapshot table set differs from its branch dependency manifest"
                    );
                    // The manifest orders parents before attachments. Check a
                    // registered file against its own parents, since a later edit
                    // may already have removed the live ones.
                    let mut parents = BTreeMap::<&str, BTreeSet<RowKey>>::new();
                    for table in BRANCH_RESTORE_MANIFEST {
                        let rows = snapshot.rows_by_table.get(table.name).with_context(|| {
                            format!("snapshot is missing the {} section", table.name)
                        })?;
                        if rows.is_empty() {
                            continue;
                        }
                        let columns = load_columns(conn, table.name)?;
                        let mut indexed = index_rows(&columns, rows)?;
                        take_state_restore_order(table.name, snapshot.version, &mut indexed)?;
                        for row in indexed.values() {
                            validate_snapshot_ownership(
                                conn, &project_id, &branch_id, *table, row,
                                |owner, key| parents.get(owner).is_some_and(|ids| ids.contains(key)),
                            )?;
                            validate_snapshot_values(snapshot.version, &columns, row)
                                .with_context(|| format!("invalid {} snapshot row", table.name))?;
                        }
                        if BRANCH_RESTORE_MANIFEST.iter().any(|child| {
                            matches!(child.owner, Owner::Parent { table: owner, .. } if owner == table.name)
                        }) {
                            parents.insert(table.name, indexed.into_keys().collect());
                        }
                    }
                    Ok(())
                })())
            })
            .await?
    }

    /// The file must already have been synced and verified. A separate FULL
    /// commit makes the backup usable after interruption before the rewind.
    pub(crate) async fn register_save_point_publication(
        &self,
        pre_image: &BranchPreImage,
        publication: &SavePointPublication,
    ) -> Result<()> {
        let pre_image = pre_image.clone();
        let publication = publication.clone();
        self.inner.pool.write(move |conn| {
            Ok(full_commit(conn, |tx| {
                pre_image.verify_current(tx)?;
                tx.execute(
                    "INSERT INTO save_point
                     (id, project_id, branch_id, name, description, snapshot_file_path, snapshot_format,
                      snapshot_record_count, snapshot_created_at, snapshot_sha256, created_at)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?9)
                     ON CONFLICT(id) DO NOTHING",
                    params![
                        publication.id, pre_image.project_id, pre_image.branch_id, publication.name,
                        publication.description, publication.relative_path, SnapshotVersion::Current.format(),
                        i64::try_from(publication.records)?, publication.created_at, publication.sha256,
                    ],
                )?;
                publication.verify_registered(tx, &pre_image)
            }))
        }).await?
    }

    /// Rewind only the requested branch. Unrepresented legacy sections preserve
    /// their live content with surviving owners.
    pub async fn restore_branch_snapshot(
        &self,
        project_id: &str,
        branch_id: &str,
        snapshot: &BranchRestoreSnapshot,
    ) -> Result<()> {
        let pre_image = self
            .capture_branch_pre_image(project_id, Some(branch_id), Some(snapshot))
            .await?;
        self.apply_branch_restore(&pre_image, snapshot, None)
            .await
            .map(|_| ())
    }

    pub(crate) async fn apply_branch_restore(
        &self,
        pre_image: &BranchPreImage,
        snapshot: &BranchRestoreSnapshot,
        backup: Option<&SavePointPublication>,
    ) -> Result<Vec<RewindSearchDocument>> {
        let pre_image = pre_image.clone();
        let snapshot = snapshot.clone();
        let backup = backup.cloned();
        let data_dir = self.data_dir().to_path_buf();
        self.inner
            .pool
            .write(move |conn| {
                Ok(full_commit(conn, |tx| {
                    pre_image.verify_current(tx)?;
                    if let Some(backup) = backup {
                        backup.verify_registered(tx, &pre_image)?;
                        let bytes = std::fs::read(data_dir.join(&backup.relative_path))
                            .context("cannot read the published pre-restore backup")?;
                        anyhow::ensure!(
                            crate::sqlite::import::sha256_hex(&bytes) == backup.sha256,
                            "pre-restore backup {} changed before rewind",
                            backup.id
                        );
                    }
                    let plan = BranchRestoreTransaction {
                        conn: tx,
                        pre_image: &pre_image,
                    }
                    .preflight_restore_in_tx(&pre_image.branch_id, &snapshot)?;
                    let journal_before = super::canon_events::branch_owned_promise_journal_ids(
                        tx,
                        &pre_image.project_id,
                        &pre_image.branch_id,
                    )?;
                    plan.apply(tx)?.invalidate_handoffs(
                        tx,
                        &pre_image.project_id,
                        &pre_image.branch_id,
                    )?;
                    super::canon_events::restore_promise_journal_mirrors_in_tx(
                        tx,
                        &pre_image.project_id,
                        &pre_image.branch_id,
                        &journal_before,
                    )?;
                    plan.invalidate_search_index(tx, &pre_image.project_id, &pre_image.branch_id)
                }))
            })
            .await?
    }
}

impl SavePointPublication {
    fn verify_registered(&self, conn: &Connection, pre_image: &BranchPreImage) -> Result<()> {
        let published: bool = conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM save_point
             WHERE id = ?1 AND project_id = ?2 AND branch_id = ?3
               AND name = ?4 AND description IS ?5 AND snapshot_file_path = ?6
               AND snapshot_format = ?7 AND snapshot_record_count = ?8 AND snapshot_sha256 = ?9)",
            params![
                self.id,
                pre_image.project_id,
                pre_image.branch_id,
                self.name,
                self.description,
                self.relative_path,
                SnapshotVersion::Current.format(),
                i64::try_from(self.records)?,
                self.sha256,
            ],
            |row| row.get(0),
        )?;
        anyhow::ensure!(
            published,
            "save point {} is not registered to this branch pre-image",
            self.id
        );
        Ok(())
    }
}

pub(super) fn full_commit<T>(
    conn: &mut Connection,
    write: impl FnOnce(&Transaction<'_>) -> Result<T>,
) -> Result<T> {
    let previous: u32 = conn.pragma_query_value(None, "synchronous", |row| row.get(0))?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    let result: Result<T> = (|| {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let result = write(&tx)?;
        tx.commit()?;
        Ok(result)
    })();
    let reset = conn.pragma_update(None, "synchronous", previous);
    if let Err(error) = reset {
        tracing::warn!(%error, "could not reset SQLite synchronization after save point transaction");
    }
    result
}

impl BranchPreImage {
    pub(super) fn capture(
        conn: &Connection,
        project_id: &str,
        expected_branch: Option<&str>,
    ) -> Result<Self> {
        let (branch_id, branch_name, selection_updated_at): (String, String, i64) = conn
            .query_row(
                "SELECT branch.id, branch.name, project.updated_at
                 FROM project JOIN bible_branch AS branch ON branch.id = project.active_branch_id
                 WHERE project.id = ?1 AND branch.project_id = project.id",
                [project_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
            )
            .optional()?
            .with_context(|| format!("project {project_id} has no active branch"))?;
        anyhow::ensure!(
            expected_branch.is_none_or(|expected| expected == branch_id),
            "active branch changed while preparing the save point for project {project_id}; select the original branch and retry"
        );
        let rows_by_table = capture_branch_rows(conn, project_id, &branch_id)?;
        Ok(Self {
            project_id: project_id.into(),
            branch_id,
            branch_name,
            selection_updated_at,
            snapshot: BranchRestoreSnapshot {
                version: SnapshotVersion::Current,
                rows_by_table,
            },
        })
    }

    /// Bind the restore payload and the report's effective lineage without
    /// putting inherited rows into the child branch's restore payload.
    pub(super) fn checkpoint_input_digest(
        &self,
        conn: &Connection,
        sampled_scene_ids: &[String],
    ) -> Result<String> {
        use sha2::{Digest, Sha256};
        let mut hash = Sha256::new();
        hash.update(serde_json::to_vec(&(
            "checkpoint-input-v2",
            SnapshotVersion::Current.format(),
            PRE_CHAPTER_OUTLINE_ORIGIN_MANIFEST_VERSION,
            &self.project_id,
            &self.branch_id,
            &self.branch_name,
            sampled_scene_ids,
            checkpoint_digest_rows(&self.snapshot.rows_by_table),
        ))?);
        let lineage =
            resolve_branch_lineage_in_conn(conn, Some(&self.project_id), &self.branch_id)?;
        for ancestor in lineage.iter().skip(1) {
            let rows = capture_branch_rows(conn, &self.project_id, ancestor)?;
            hash.update(serde_json::to_vec(&(
                ancestor,
                checkpoint_digest_rows(&rows),
            ))?);
        }
        let referenced_events =
            checkpoint_external_timeline_events(conn, &self.project_id, &lineage)?;
        if !referenced_events.is_empty() {
            hash.update(serde_json::to_vec(&(
                "timeline_intervention_endpoints",
                referenced_events,
            ))?);
        }
        // Shared authoring rows read by the shallow audit. Derived validator
        // caches and checkpoint/run bookkeeping do not change the generation.
        for (table, filter) in [
            ("project", "id = ?1"),
            ("book", "project_id = ?1"),
            (
                "chapter",
                "book_id IN (SELECT id FROM book WHERE project_id = ?1)",
            ),
            ("project_calendar", "project_id = ?1"),
            ("research_source", "project_id = ?1"),
            ("research_note", "project_id = ?1"),
            ("research_claim", "project_id = ?1"),
            ("anti_slop_suppression", "project_id = ?1"),
        ] {
            let columns = load_columns(conn, table)?;
            let mut rows = read_rows(conn, table, &columns, filter, [&self.project_id])?;
            if table == "project" {
                for row in &mut rows {
                    row.remove("updated_at");
                }
            }
            let mut serialized = rows
                .iter()
                .map(serde_json::to_vec)
                .collect::<serde_json::Result<Vec<_>>>()?;
            serialized.sort_unstable();
            hash.update(serde_json::to_vec(&(table, serialized.len()))?);
            for row in serialized {
                hash.update(row);
            }
        }
        Ok(format!("{:x}", hash.finalize()))
    }

    fn verify_current(&self, conn: &Connection) -> Result<()> {
        let current = Self::capture(conn, &self.project_id, Some(&self.branch_id))?;
        anyhow::ensure!(
            current == *self,
            "branch {} changed while preparing the save point; retry to capture its current state",
            self.branch_id
        );
        Ok(())
    }
}

/// Reproduce only the link that V0077 could establish at migration time.
/// SQL stores these JSON objects as text. Never derive an old cue's rating,
/// revision or field mask from the current manuscript.
fn migrated_cue_source(table: &str, row: &SnapshotRow) -> Value {
    let link = if table == "character_voice_profile" {
        "established_in_scene_id"
    } else {
        "scene_id"
    };
    match row.get(link).and_then(Value::as_str) {
        Some(id) => Value::String(serde_json::json!({"scene_id":id}).to_string()),
        None => Value::Null,
    }
}

const CUE_TABLES: [&str; 3] = ["character_state", "character_voice_profile", "voice_anchor"];

fn populate_legacy_cue(table: &str, row: &mut SnapshotRow) {
    if !row.contains_key("drafting_source") {
        row.insert("drafting_source".into(), migrated_cue_source(table, row));
    }
    if table == "character_state" {
        row.entry("authored_fields").or_insert(Value::Null);
    }
}

impl BranchRestoreSnapshot {
    /// V2 snapshots capture whole tables with uniform columns. Both state
    /// columns arrived together. Reject partial or mixed rows before upgrade.
    pub(crate) fn upgrade_drafting_cues(&mut self) -> Result<()> {
        for table in CUE_TABLES {
            let Some(rows) = self.rows_by_table.get_mut(table) else {
                continue;
            };
            let Some(first) = rows.first() else {
                continue;
            };
            let has_source = first.contains_key("drafting_source");
            for row in rows {
                anyhow::ensure!(
                    row.contains_key("drafting_source") == has_source
                        && (table != "character_state"
                            || row.contains_key("authored_fields") == has_source),
                    "{table} snapshot rows use incomplete or mixed drafting cue columns"
                );
                if !has_source {
                    populate_legacy_cue(table, row);
                }
            }
        }
        Ok(())
    }
}

/// Link-only values and SQL null defaults added by V0077 leave checkpoint
/// identity unchanged. A retained source or a real authored mask still
/// contributes to the digest, including an explicitly empty mask.
fn cue_digest_rows<'a>(table: &str, rows: &'a [SnapshotRow]) -> Cow<'a, [SnapshotRow]> {
    let mut normalized = Cow::Borrowed(rows);
    for (index, row) in rows.iter().enumerate() {
        if let Some(source) = row.get("drafting_source")
            && *source == migrated_cue_source(table, row)
        {
            normalized.to_mut()[index].remove("drafting_source");
        }
        if table == "character_state" && row.get("authored_fields") == Some(&Value::Null) {
            normalized.to_mut()[index].remove("authored_fields");
        }
    }
    normalized
}

// Keep the digest of older checkpoints when newly tracked provenance is
// unknown. Recorded provenance participates in the digest.
fn checkpoint_digest_rows(rows_by_table: &RowsByTable) -> BTreeMap<&str, Cow<'_, [SnapshotRow]>> {
    const OUTLINE_PROVENANCE: [&str; 2] = ["origin", "guidance_source_rating"];
    rows_by_table
        .iter()
        .map(|(table, rows)| {
            if CUE_TABLES.contains(&table.as_str()) {
                return (table.as_str(), cue_digest_rows(table, rows));
            }
            if table == "scene"
                && rows
                    .iter()
                    .any(|row| row.get("prose_revision").and_then(Value::as_str) == Some(""))
            {
                let mut scenes = rows.clone();
                for scene in &mut scenes {
                    if scene.get("prose_revision").and_then(Value::as_str) == Some("") {
                        scene.remove("prose_revision");
                    }
                }
                return (table.as_str(), Cow::Owned(scenes));
            }
            if table == "scene_beat_annotation"
                && rows
                    .iter()
                    .any(|row| row.get("intensity_source") == Some(&Value::Null))
            {
                // A missing receipt and an unknown receipt from a migrated
                // row describe the same historical checkpoint.
                let mut annotations = rows.clone();
                for annotation in &mut annotations {
                    if annotation.get("intensity_source") == Some(&Value::Null) {
                        annotation.remove("intensity_source");
                    }
                }
                return (table.as_str(), Cow::Owned(annotations));
            }
            if table == "chapter_summary" {
                const REVIEW: [&str; 2] = ["reviewed_prose_digest", "suppresses_inherited"];
                let mut normalized = Cow::Borrowed(rows.as_slice());
                for (index, row) in rows.iter().enumerate() {
                    for column in REVIEW {
                        if row.get(column) == Some(&Value::Null) {
                            normalized.to_mut()[index].remove(column);
                        }
                    }
                }
                return (table.as_str(), normalized);
            }
            let digest_rows = if table == "chapter_outline"
                && rows.iter().any(|row| {
                    OUTLINE_PROVENANCE
                        .iter()
                        .any(|column| row.get(*column) == Some(&Value::Null))
                }) {
                let mut outlines = rows.clone();
                for outline in &mut outlines {
                    for column in OUTLINE_PROVENANCE {
                        if outline.get(column) == Some(&Value::Null) {
                            outline.remove(column);
                        }
                    }
                }
                Cow::Owned(outlines)
            } else {
                Cow::Borrowed(rows.as_slice())
            };
            (table.as_str(), digest_rows)
        })
        .collect()
}

/// The shallow audit dereferences both endpoint IDs of each effective
/// intervention, even when an event is owned by a different branch. Follow
/// exactly those explicit links without adding their rows to the restore file.
fn checkpoint_external_timeline_events(
    conn: &Connection,
    project_id: &str,
    lineage: &[String],
) -> Result<Vec<SnapshotRow>> {
    let lineage = serde_json::to_string(lineage)?;
    let columns = load_columns(conn, "timeline_event")?;
    let mut events = read_rows(
        conn,
        "timeline_event",
        &columns,
        "id IN (
             WITH resolved_intervention AS (
                 SELECT source_event_id, target_event_id,
                        DENSE_RANK() OVER (PARTITION BY title ORDER BY CAST(ancestor.key AS INTEGER)) AS precedence
                 FROM temporal_intervention
                 JOIN json_each(?2) AS ancestor ON branch_id = ancestor.value
                 WHERE project_id = ?1
             ), endpoints AS (
                 SELECT source_event_id AS id FROM resolved_intervention
                 WHERE precedence = 1 AND target_event_id IS NOT NULL
                 UNION
                 SELECT target_event_id AS id FROM resolved_intervention
                 WHERE precedence = 1 AND source_event_id IS NOT NULL
             )
             SELECT id FROM endpoints
         ) AND (project_id != ?1 OR branch_id NOT IN (SELECT value FROM json_each(?2)))",
        params![project_id, lineage],
    )?;
    events.sort_by(|a, b| a["id"].as_str().cmp(&b["id"].as_str()));
    Ok(events)
}

fn capture_branch_rows(
    conn: &Connection,
    project_id: &str,
    branch_id: &str,
) -> Result<RowsByTable> {
    let mut rows_by_table = BTreeMap::new();
    for table in BRANCH_RESTORE_MANIFEST {
        let columns = load_columns(conn, table.name)?;
        let filter = match table.owner {
            Owner::ProjectBranch => "project_id = ?1 AND branch_id = ?2".to_owned(),
            Owner::Branch => "branch_id = ?2".to_owned(),
            Owner::Parent { table, column } => format!(
                "{column} IN (SELECT id FROM {table} WHERE project_id = ?1 AND branch_id = ?2)"
            ),
        };
        let mut rows = read_rows(
            conn,
            table.name,
            &columns,
            &filter,
            params![project_id, branch_id],
        )?;
        if table.name == "character_state" {
            capture_state_restore_order(conn, project_id, branch_id, &mut rows)?;
        }
        let mut keyed = Vec::with_capacity(rows.len());
        for row in rows {
            validate_recorded_scope(conn, table, project_id, branch_id, &row)?;
            keyed.push((key_for(&columns, &row)?, row));
        }
        keyed.sort_by(|left, right| left.0.cmp(&right.0));
        rows_by_table.insert(
            table.name.to_string(),
            keyed.into_iter().map(|(_, row)| row).collect(),
        );
    }
    Ok(rows_by_table)
}

fn capture_state_restore_order(
    conn: &Connection,
    project_id: &str,
    branch_id: &str,
    rows: &mut [SnapshotRow],
) -> Result<()> {
    // Rowid breaks equal-time ties between states of one character, including
    // when a later snapshot inherits a field from a different story position.
    let mut stmt = conn.prepare_cached(
        "SELECT id, accepted_order FROM (
             SELECT id, ROW_NUMBER() OVER (state_time ORDER BY rowid) AS accepted_order,
                    COUNT(*) OVER state_time AS observations
             FROM character_state WHERE project_id = ?1 AND branch_id = ?2
             WINDOW state_time AS (PARTITION BY character_id, created_at)
         ) WHERE observations > 1",
    )?;
    let mut order = stmt
        .query_map(params![project_id, branch_id], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?))
        })?
        .collect::<rusqlite::Result<BTreeMap<_, _>>>()?;
    for row in rows {
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .context("character state lacks its identity")?;
        if let Some(rank) = order.remove(id) {
            row.insert(STATE_RESTORE_ORDER.into(), Value::from(rank));
        }
    }
    anyhow::ensure!(
        order.is_empty(),
        "character state order left its capture scope"
    );
    Ok(())
}

/// Clock stamps predate using the parent as the ownership boundary. Older
/// merges moved the unique scene/event identity without updating this stamp.
/// A real branch in the same project is evidence of a historical stamp, and
/// the caller separately proves that the parent belongs to the target.
fn validate_recorded_scope(
    conn: &Connection,
    table: &RestoreTable,
    project_id: &str,
    branch_id: &str,
    row: &SnapshotRow,
) -> Result<()> {
    if let Some(project) = row.get("project_id") {
        anyhow::ensure!(
            project.as_str() == Some(project_id),
            "{} has inconsistent project ownership",
            table.name
        );
    }
    if let Some(stamp) = row.get("branch_id") {
        if stamp.as_str() == Some(branch_id) {
            return Ok(());
        }
        if matches!(table.name, "scene_clock" | "timeline_event_clock")
            && let Some(stamp) = stamp.as_str()
        {
            let same_project: bool = conn.query_row(
                "SELECT EXISTS(SELECT 1 FROM bible_branch WHERE id = ?1 AND project_id = ?2)",
                params![stamp, project_id],
                |row| row.get(0),
            )?;
            if same_project {
                return Ok(());
            }
        }
        anyhow::bail!(
            "{} has inconsistent branch ownership for branch {branch_id}",
            table.name
        );
    }
    Ok(())
}

#[derive(Clone)]
struct ColumnSpec {
    name: String,
    declared_type: String,
    primary_position: usize,
    not_null: bool,
    has_default: bool,
}

fn load_columns(conn: &Connection, name: &str) -> Result<Vec<ColumnSpec>> {
    let mut stmt = conn.prepare(
        r#"SELECT name, type, pk, "notnull", dflt_value IS NOT NULL
           FROM pragma_table_info(?1) ORDER BY cid"#,
    )?;
    let columns = stmt
        .query_map([name], |row| {
            Ok(ColumnSpec {
                name: row.get(0)?,
                declared_type: row.get(1)?,
                primary_position: row.get(2)?,
                not_null: row.get(3)?,
                has_default: row.get(4)?,
            })
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    for column in &columns {
        ensure_safe_export_identifier(&column.name)?;
    }
    Ok(columns)
}

fn read_rows(
    conn: &Connection,
    table: &str,
    columns: &[ColumnSpec],
    filter: &str,
    params: impl rusqlite::Params,
) -> Result<Vec<SnapshotRow>> {
    ensure_safe_export_identifier(table)?;
    let projection = columns
        .iter()
        .map(|column| format!("\"{}\"", column.name))
        .collect::<Vec<_>>()
        .join(", ");
    let mut stmt = conn.prepare(&format!(
        "SELECT {projection} FROM \"{table}\" WHERE {filter}"
    ))?;
    Ok(stmt
        .query_map(params, |row| snapshot_row(row, columns))?
        .collect::<rusqlite::Result<Vec<_>>>()?)
}

// This is the SQLite-value codec for v2 snapshot capture. Text is copied
// verbatim, including JSON stored as TEXT, so a pre-image fences exact edits.
fn snapshot_row(row: &rusqlite::Row<'_>, columns: &[ColumnSpec]) -> rusqlite::Result<SnapshotRow> {
    use rusqlite::types::ValueRef;
    columns
        .iter()
        .enumerate()
        .map(|(index, column)| {
            let stored = row.get_ref(index)?;
            // SQLite can store a different storage class in a non-STRICT
            // table. Do not publish a backup that the binary codec cannot read.
            let declared_blob = column.declared_type == "BLOB";
            let stored_blob = matches!(stored, ValueRef::Blob(_));
            if declared_blob != stored_blob && !matches!(stored, ValueRef::Null) {
                return Err(rusqlite::Error::InvalidColumnType(
                    index,
                    column.name.clone(),
                    stored.data_type(),
                ));
            }
            let value = match stored {
                ValueRef::Null => Value::Null,
                ValueRef::Integer(value) => Value::from(value),
                ValueRef::Real(value) => {
                    Value::Number(serde_json::Number::from_f64(value).ok_or_else(|| {
                        rusqlite::Error::InvalidColumnType(
                            index,
                            column.name.clone(),
                            rusqlite::types::Type::Real,
                        )
                    })?)
                }
                ValueRef::Text(_) => Value::String(row.get(index)?),
                ValueRef::Blob(value) => {
                    serde_json::json!({ "$blob": BASE64_STANDARD.encode(value) })
                }
            };
            Ok((column.name.clone(), value))
        })
        .collect()
}

// V2 represents actual SQLite cells, while v1 also carried typed JSON
// and RFC-3339 timestamps from the project exporter.
fn decode_snapshot_cell(column: &ColumnSpec, value: &Value, version: u32) -> Result<SqlValue> {
    let legacy = version == SnapshotVersion::Legacy.number();
    anyhow::ensure!(
        legacy || version == SnapshotVersion::Current.number(),
        "unsupported snapshot cell version {version}"
    );
    let kind = column.declared_type.as_str();
    let invalid = || {
        anyhow::anyhow!(
            "snapshot column {} requires a SQLite {kind} value",
            column.name
        )
    };
    if value.is_null() {
        anyhow::ensure!(!column.not_null, "snapshot column {} is null", column.name);
        return Ok(SqlValue::Null);
    }
    if kind == "BLOB" {
        let encoded = if legacy {
            value.as_str().and_then(|text| text.strip_prefix("base64:"))
        } else {
            value
                .as_object()
                .filter(|tag| tag.len() == 1)
                .and_then(|tag| tag.get("$blob"))
                .and_then(Value::as_str)
        }
        .ok_or_else(invalid)?;
        let bytes = BASE64_STANDARD
            .decode(encoded)
            .with_context(|| format!("invalid base64 in snapshot column {}", column.name))?;
        return Ok(SqlValue::Blob(bytes));
    }

    if !legacy {
        return match (kind, value) {
            ("INTEGER", Value::Number(number)) => number.as_i64().map(SqlValue::Integer),
            ("REAL", Value::Number(number)) if number.is_f64() => {
                number.as_f64().map(SqlValue::Real)
            }
            ("TEXT", Value::String(text)) => Some(SqlValue::Text(text.clone())),
            _ => None,
        }
        .ok_or_else(invalid);
    }

    Ok(match value {
        Value::Null => SqlValue::Null,
        Value::String(text) => {
            if kind == "INTEGER"
                && is_timestamp_column(&column.name)
                && let Ok(parsed) = chrono::DateTime::parse_from_rfc3339(text)
            {
                SqlValue::Integer(parsed.timestamp_micros())
            } else {
                SqlValue::Text(text.clone())
            }
        }
        Value::Bool(value) => SqlValue::Integer(i64::from(*value)),
        Value::Number(number) => {
            if let Some(integer) = number.as_i64() {
                SqlValue::Integer(integer)
            } else if let Some(real) = number.as_f64().filter(|_| number.is_f64()) {
                SqlValue::Real(real)
            } else {
                return Err(invalid());
            }
        }
        Value::Array(_) | Value::Object(_) => SqlValue::Text(serde_json::to_string(value)?),
    })
}

// Legacy typed exports materialize these INTEGER unix-microsecond columns
// as RFC-3339 strings. Other strings, including prose, stay verbatim.
fn is_timestamp_column(column: &str) -> bool {
    matches!(
        column,
        "created_at"
            | "updated_at"
            | "archived_at"
            | "imported_at"
            | "linked_at"
            | "resolved_at"
            | "snapshot_created_at"
    )
}

fn validate_snapshot_values(
    version: SnapshotVersion,
    columns: &[ColumnSpec],
    row: &SnapshotRow,
) -> Result<()> {
    // The file codec upgrades supported older manifests before validating
    // their rows. SQL nullability and defaults do not permit a v2 row to
    // omit any other captured column.
    if version == SnapshotVersion::Current {
        for column in columns {
            anyhow::ensure!(
                row.contains_key(&column.name),
                "snapshot row is missing column {}",
                column.name
            );
        }
    }
    for (name, value) in row {
        let column = columns
            .iter()
            .find(|spec| spec.name == *name)
            .with_context(|| format!("unknown snapshot column {name}"))?;
        decode_snapshot_cell(column, value, version.number())?;
    }
    Ok(())
}

fn primary_columns(columns: &[ColumnSpec]) -> Vec<&ColumnSpec> {
    let mut primary: Vec<_> = columns.iter().filter(|c| c.primary_position > 0).collect();
    primary.sort_by_key(|c| c.primary_position);
    primary
}

fn key_for(columns: &[ColumnSpec], row: &SnapshotRow) -> Result<RowKey> {
    let primary = primary_columns(columns);
    anyhow::ensure!(
        !primary.is_empty(),
        "snapshot table has no primary identity"
    );
    primary
        .into_iter()
        .map(|c| {
            let value = row
                .get(&c.name)
                .context("snapshot row lacks a primary identity")?;
            anyhow::ensure!(
                value.as_str().is_some_and(|id| !id.is_empty()) || value.is_i64(),
                "invalid primary identity in {}",
                c.name
            );
            Ok(value.to_string())
        })
        .collect()
}

fn index_rows(
    columns: &[ColumnSpec],
    rows: &[SnapshotRow],
) -> Result<BTreeMap<RowKey, SnapshotRow>> {
    let mut indexed = BTreeMap::new();
    for row in rows {
        let key = key_for(columns, row)?;
        anyhow::ensure!(
            indexed.insert(key.clone(), row.clone()).is_none(),
            "duplicate snapshot identity {}",
            key.join(", ")
        );
    }
    Ok(indexed)
}

fn take_state_restore_order(
    table: &str,
    version: SnapshotVersion,
    rows: &mut BTreeMap<RowKey, SnapshotRow>,
) -> Result<Vec<Vec<String>>> {
    if table != "character_state"
        || version != SnapshotVersion::Current
        || !rows
            .values()
            .any(|row| row.contains_key(STATE_RESTORE_ORDER))
    {
        return Ok(Vec::new());
    }
    // Once a checkpoint records precedence, every tied group must record
    // each observation exactly once. Pre-order checkpoints have no markers.
    let mut groups = BTreeMap::<_, Vec<_>>::new();
    for row in rows.values_mut() {
        let rank = row
            .remove(STATE_RESTORE_ORDER)
            .map(|value| {
                value
                    .as_i64()
                    .context("invalid saved character state order")
            })
            .transpose()?;
        let character_id = row
            .get("character_id")
            .and_then(Value::as_str)
            .context("ordered character state lacks its character")?;
        let created_at = row
            .get("created_at")
            .and_then(Value::as_i64)
            .context("ordered character state lacks its timestamp")?;
        let id = row
            .get("id")
            .and_then(Value::as_str)
            .context("ordered character state lacks its identity")?;
        groups
            .entry((character_id, created_at))
            .or_default()
            .push((rank, id));
    }
    let mut order = Vec::new();
    for mut group in groups.into_values() {
        if let [(rank, _)] = group.as_slice() {
            anyhow::ensure!(rank.is_none(), "untied character state has a saved order");
            continue;
        }
        group.sort_unstable();
        for (index, (rank, _)) in group.iter().enumerate() {
            anyhow::ensure!(
                *rank == Some(i64::try_from(index + 1)?),
                "incomplete or duplicate saved character state order"
            );
        }
        order.push(group.into_iter().map(|(_, id)| id.to_owned()).collect());
    }
    Ok(order)
}

struct BranchRestoreTransaction<'a> {
    conn: &'a Connection,
    pre_image: &'a BranchPreImage,
}

struct TablePlan {
    table: RestoreTable,
    columns: Vec<ColumnSpec>,
    live: BTreeMap<RowKey, SnapshotRow>,
    retained: BTreeMap<RowKey, SnapshotRow>,
    inserted: BTreeMap<RowKey, SnapshotRow>,
    deleted: BTreeSet<RowKey>,
    parked: BTreeSet<RowKey>,
    state_order: Vec<Vec<String>>,
}

struct RestorePlan {
    version: SnapshotVersion,
    tables: Vec<TablePlan>,
    // Existing references that will be removed or rewired by this plan.
    external_references: Vec<String>,
}

#[derive(Default)]
struct RewoundCompositeEffects {
    scenes: BTreeSet<String>,
    chapters: BTreeSet<(i64, i64)>,
    shared_continuity: bool,
}

impl RewoundCompositeEffects {
    fn observe_row(&mut self, table: &str, row: &SnapshotRow) {
        let scene_column = match table {
            "scene" => "id",
            "scene_beat_annotation"
            | "character_state"
            | "quantity_state"
            | "relationship_scene_delta" => "scene_id",
            "progression_event" => "source_scene_id",
            "chapter_summary" => {
                let book = row.get("book_number").and_then(Value::as_i64);
                let chapter = row.get("chapter_number").and_then(Value::as_i64);
                if let (Some(book), Some(chapter)) = (book, chapter) {
                    self.chapters.insert((book, chapter));
                } else {
                    self.shared_continuity = true;
                }
                return;
            }
            // Composite writes can change existing shared continuity without
            // recording which handoff last depended on each affected row.
            "canonical_fact" | "knowledge_fact" | "knows" | "relates_to" | "narrative_promise"
            | "timeline_event" => {
                self.shared_continuity = true;
                return;
            }
            _ => return,
        };
        if let Some(scene_id) = row.get(scene_column).and_then(Value::as_str) {
            self.scenes.insert(scene_id.to_owned());
        }
    }

    fn invalidate_handoffs(
        &self,
        tx: &Transaction<'_>,
        project_id: &str,
        branch_id: &str,
    ) -> Result<()> {
        if self.scenes.is_empty() && self.chapters.is_empty() && !self.shared_continuity {
            return Ok(());
        }
        tx.execute(
            "DELETE FROM scene_commit_handoff
             WHERE scene_id IN (
                SELECT scene.id FROM scene
                WHERE scene.project_id = ?1 AND scene.branch_id = ?2
                  AND (?3 OR scene.id IN (SELECT value FROM json_each(?4))
                       OR EXISTS (SELECT 1 FROM json_each(?5) AS chapter
                                  WHERE json_extract(chapter.value, '$[0]') = scene.book_number
                                    AND json_extract(chapter.value, '$[1]') = scene.chapter_number))
             )",
            params![
                project_id,
                branch_id,
                self.shared_continuity,
                serde_json::to_string(&self.scenes)?,
                serde_json::to_string(&self.chapters)?,
            ],
        )?;
        Ok(())
    }
}

impl BranchRestoreTransaction<'_> {
    fn preflight_restore_in_tx(
        &self,
        branch_id: &str,
        snapshot: &BranchRestoreSnapshot,
    ) -> Result<RestorePlan> {
        let mut plan = RestorePlan {
            version: snapshot.version,
            tables: Vec::new(),
            external_references: Vec::new(),
        };
        for &table in BRANCH_RESTORE_MANIFEST {
            let result = self
                .plan_table(branch_id, snapshot, &plan, table)
                .with_context(|| format!("preflight restore of {}", table.name))?;
            plan.tables.push(result);
        }
        anyhow::ensure!(
            snapshot
                .rows_by_table
                .keys()
                .all(|name| plan.table(name).is_some()),
            "snapshot contains a table outside its branch dependency manifest"
        );
        plan.check_references(self.conn, &self.pre_image.project_id, branch_id)?;
        Ok(plan)
    }

    fn plan_table(
        &self,
        branch_id: &str,
        snapshot: &BranchRestoreSnapshot,
        plan: &RestorePlan,
        table: RestoreTable,
    ) -> Result<TablePlan> {
        let columns = load_columns(self.conn, table.name)?;
        let mut live = index_rows(&columns, &self.pre_image.snapshot.rows_by_table[table.name])?;
        if table.name == "character_state" {
            for row in live.values_mut() {
                row.remove(STATE_RESTORE_ORDER);
            }
        }
        let mut desired = if let Some(rows) = snapshot.rows_by_table.get(table.name) {
            index_rows(&columns, rows)?
        } else {
            anyhow::ensure!(
                snapshot.version == SnapshotVersion::Legacy,
                "snapshot is missing the {} section",
                table.name
            );
            // Legacy checkpoints didn't describe some tables. Preserve those
            // rows, apart from attachments whose owned parent is removed.
            live.clone()
        };
        let state_order = take_state_restore_order(table.name, snapshot.version, &mut desired)?;

        if let Owner::Parent {
            table: owner_table,
            column,
        } = table.owner
            && snapshot.version == SnapshotVersion::Legacy
            && !snapshot.rows_by_table.contains_key(table.name)
        {
            let parent = plan
                .table(owner_table)
                .context("attachment parent is outside the manifest")?;
            desired.retain(|_, row| {
                !row.get(column)
                    .is_some_and(|id| parent.deleted.contains(&vec![id.to_string()]))
            });
        }

        let deleted = live
            .keys()
            .filter(|key| !desired.contains_key(*key))
            .cloned()
            .collect();
        let mut retained = BTreeMap::new();
        let mut inserted = BTreeMap::new();
        for (key, mut row) in desired {
            if snapshot.version == SnapshotVersion::Legacy
                && snapshot.rows_by_table.contains_key(table.name)
                && CUE_TABLES.contains(&table.name)
            {
                // Columns absent from a retained legacy row would otherwise
                // keep the live row's newer source or explicit patch mask.
                populate_legacy_cue(table.name, &mut row);
            }
            if table.name == "chapter_outline"
                && snapshot.version == SnapshotVersion::Legacy
                && snapshot.rows_by_table.contains_key(table.name)
            {
                // Provenance from a later live outline cannot describe a
                // historical row from the legacy snapshot.
                row.entry("origin").or_insert(Value::Null);
                row.entry("guidance_source_rating").or_insert(Value::Null);
            }
            if table.name == "scene"
                && snapshot.version == SnapshotVersion::Legacy
                && snapshot.rows_by_table.contains_key(table.name)
            {
                // The legacy format never captured the physical prose
                // revision, so replay the scene with an unknown revision.
                row.insert("prose_revision".into(), Value::String(String::new()));
            }
            if table.name == "scene_beat_annotation"
                && snapshot.version == SnapshotVersion::Legacy
                && snapshot.rows_by_table.contains_key(table.name)
            {
                row.entry("intensity_source").or_insert(Value::Null);
            }
            if table.name == "chapter_summary"
                && snapshot.version == SnapshotVersion::Legacy
                && snapshot.rows_by_table.contains_key(table.name)
            {
                row.entry("reviewed_prose_digest").or_insert(Value::Null);
                row.entry("suppresses_inherited").or_insert(Value::Null);
            }
            validate_snapshot_ownership(
                self.conn,
                &self.pre_image.project_id,
                branch_id,
                table,
                &row,
                |owner, key| {
                    plan.table(owner)
                        .is_some_and(|parent| parent.final_row(key).is_some())
                },
            )?;
            validate_snapshot_values(snapshot.version, &columns, &row)?;
            if let Some(previous) = live.get(&key) {
                if table.name == "narrative_promise" {
                    restore_owned_promise_history(
                        self.conn,
                        &self.pre_image.project_id,
                        branch_id,
                        previous,
                        &mut row,
                    )?;
                }
                if let Owner::Parent { column, .. } = table.owner {
                    anyhow::ensure!(
                        previous.get(column) == row.get(column),
                        "snapshot changes the owner of {}",
                        key.join(", ")
                    );
                }
                retained.insert(key, row);
            } else {
                anyhow::ensure!(
                    lookup_row(self.conn, table.name, &columns, &row, snapshot.version)?.is_none(),
                    "identity {} already belongs to a different branch",
                    key.join(", ")
                );
                for column in &columns {
                    anyhow::ensure!(
                        !column.not_null || column.has_default || row.contains_key(&column.name),
                        "snapshot insert is missing {}",
                        column.name
                    );
                }
                inserted.insert(key, row);
            }
        }
        let mut result = TablePlan {
            table,
            columns,
            live,
            retained,
            inserted,
            deleted,
            parked: BTreeSet::new(),
            state_order,
        };
        result.plan_slots(self.conn, snapshot.version)?;
        Ok(result)
    }
}

fn restore_owned_promise_history(
    conn: &Connection,
    project_id: &str,
    branch_id: &str,
    live_row: &SnapshotRow,
    saved_row: &mut SnapshotRow,
) -> Result<()> {
    let (Some(saved_cell), Some(live_cell)) = (
        saved_row.get_mut("status_history"),
        live_row.get("status_history"),
    ) else {
        return Ok(());
    };
    if saved_cell == live_cell {
        return Ok(());
    }

    let split_history = |cell: &Value| -> Result<(Vec<Value>, Vec<Value>)> {
        let entries: Vec<Value> = match cell {
            Value::String(json) => serde_json::from_str(json)?,
            _ => serde_json::from_value(cell.clone())?,
        };
        let mut owned = Vec::new();
        let mut independent = Vec::new();
        for entry in entries {
            let belongs_to_branch = if let Some(source_branch) = entry["source_branch_id"].as_str()
            {
                source_branch == branch_id
            } else if let Some(source_scene) = entry["source_scene_id"].as_str() {
                let source_branch: Option<String> = conn
                    .query_row(
                        "SELECT branch_id FROM scene WHERE project_id = ?1 AND id = ?2",
                        [project_id, source_scene],
                        |row| row.get(0),
                    )
                    .optional()?;
                source_branch
                    .as_deref()
                    .is_none_or(|source| source == branch_id)
            } else {
                true
            };
            if belongs_to_branch {
                owned.push(entry);
            } else {
                independent.push(entry);
            }
        }
        Ok((owned, independent))
    };

    let (saved_owned, saved_independent) = split_history(saved_cell)?;
    let (_, live_independent) = split_history(live_cell)?;
    if saved_independent == live_independent {
        return Ok(());
    }

    // A branch owns the retained row, but descendants can write into its
    // journal. Preserve the existing order of live decisions on those branches.
    let mut independent = live_independent.into_iter().peekable();
    let mut history = Vec::new();
    for entry in saved_owned {
        while independent
            .peek()
            .is_some_and(|live| live["recorded_at"].as_str() < entry["recorded_at"].as_str())
        {
            history.extend(independent.next());
        }
        history.push(entry);
    }
    history.extend(independent);
    *saved_cell = Value::String(serde_json::to_string(&history)?);
    Ok(())
}

fn validate_snapshot_ownership(
    conn: &Connection,
    project_id: &str,
    branch_id: &str,
    table: RestoreTable,
    row: &SnapshotRow,
    parent_exists: impl FnOnce(&str, &RowKey) -> bool,
) -> Result<()> {
    let context =
        |field: &str| format!("snapshot row has an inconsistent {field} for branch {branch_id}");
    validate_recorded_scope(conn, &table, project_id, branch_id, row)?;
    match table.owner {
        Owner::ProjectBranch | Owner::Branch => {
            anyhow::ensure!(
                row.get("branch_id").and_then(Value::as_str) == Some(branch_id),
                "{}",
                context("branch_id")
            );
            if matches!(table.owner, Owner::ProjectBranch) {
                anyhow::ensure!(row.contains_key("project_id"), "{}", context("project_id"));
            }
        }
        Owner::Parent {
            table: owner_table,
            column,
        } => {
            let value = row
                .get(column)
                .and_then(Value::as_str)
                .with_context(|| context(column))?;
            anyhow::ensure!(
                parent_exists(owner_table, &vec![Value::from(value).to_string()]),
                "snapshot attachment {column} refers to {value} outside the target branch"
            );
        }
    }
    Ok(())
}

fn where_columns(columns: &[&str]) -> String {
    columns
        .iter()
        .enumerate()
        .map(|(i, name)| format!("\"{name}\" = ?{}", i + 1))
        .collect::<Vec<_>>()
        .join(" AND ")
}

fn projection_values<'a>(row: &'a SnapshotRow, names: &[&str]) -> Option<Vec<&'a Value>> {
    names
        .iter()
        .map(|name| row.get(*name).filter(|value| !value.is_null()))
        .collect()
}

fn lookup_row(
    conn: &Connection,
    table: &str,
    columns: &[ColumnSpec],
    row: &SnapshotRow,
    version: SnapshotVersion,
) -> Result<Option<SnapshotRow>> {
    let names: Vec<_> = primary_columns(columns)
        .into_iter()
        .map(|c| c.name.as_str())
        .collect();
    find_rows(conn, table, columns, &names, row, &names, version).map(|mut rows| rows.pop())
}

fn find_rows(
    conn: &Connection,
    table: &str,
    columns: &[ColumnSpec],
    target: &[&str],
    source: &SnapshotRow,
    source_names: &[&str],
    version: SnapshotVersion,
) -> Result<Vec<SnapshotRow>> {
    let Some(values) = projection_values(source, source_names) else {
        return Ok(Vec::new());
    };
    let values: Vec<_> = target
        .iter()
        .zip(values)
        .map(|(name, value)| {
            let column = columns
                .iter()
                .find(|c| c.name == *name)
                .context("missing reference column")?;
            decode_snapshot_cell(column, value, version.number())
        })
        .collect::<Result<_>>()?;
    read_rows(
        conn,
        table,
        columns,
        &where_columns(target),
        rusqlite::params_from_iter(values),
    )
}

impl TablePlan {
    fn final_row(&self, key: &RowKey) -> Option<&SnapshotRow> {
        self.retained.get(key).or_else(|| self.inserted.get(key))
    }

    fn plan_slots(&mut self, conn: &Connection, version: SnapshotVersion) -> Result<()> {
        if self.retained.is_empty() && self.inserted.is_empty() {
            return Ok(());
        }
        let mut indexes = conn.prepare(
            "SELECT name FROM pragma_index_list(?1) WHERE \"unique\" AND origin <> 'pk' AND NOT partial",
        )?;
        let indexes = indexes
            .query_map([self.table.name], |row| row.get::<_, String>(0))?
            .collect::<rusqlite::Result<Vec<_>>>()?;
        for index in indexes {
            let mut stmt = conn.prepare("SELECT name FROM pragma_index_info(?1) ORDER BY seqno")?;
            let names = stmt
                .query_map([&index], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let names: Vec<_> = names.iter().map(String::as_str).collect();
            let mut seen = BTreeSet::new();
            let mut desired_keys = self
                .retained
                .iter()
                .map(|(id, row)| (true, id, row))
                .chain(self.inserted.iter().map(|(id, row)| (false, id, row)));
            desired_keys.try_for_each(|(retained, key, row)| -> Result<()> {
                let mut effective = self.live.get(key).cloned().unwrap_or_default();
                effective.extend(row.clone());
                let Some(slot) = projection_values(&effective, &names) else {
                    return Ok(());
                };
                anyhow::ensure!(
                    seen.insert(slot.iter().map(|v| v.to_string()).collect::<RowKey>()),
                    "multiple snapshot rows claim the same slot in {index}"
                );
                let slot: Vec<_> = names
                    .iter()
                    .zip(slot)
                    .map(|(name, value)| {
                        let column = self.columns.iter().find(|c| c.name == *name).unwrap();
                        let source_version = if row.contains_key(*name) {
                            version
                        } else {
                            SnapshotVersion::Current
                        };
                        decode_snapshot_cell(column, value, source_version.number())
                    })
                    .collect::<Result<_>>()?;
                let occupants = read_rows(
                    conn,
                    self.table.name,
                    &self.columns,
                    &where_columns(&names),
                    rusqlite::params_from_iter(slot),
                )?;
                for occupant in occupants {
                    let occupant = key_for(&self.columns, &occupant)?;
                    if occupant == *key {
                        continue;
                    }
                    anyhow::ensure!(
                        self.live.contains_key(&occupant),
                        "snapshot slot in {index} is used outside the branch by {}",
                        occupant.join(", ")
                    );
                    if retained || !self.deleted.contains(&occupant) {
                        anyhow::ensure!(
                            self.table
                                .parking_column
                                .is_some_and(|column| names.contains(&column)),
                            "cannot safely move {} out of restore slot {index}",
                            occupant.join(", ")
                        );
                        self.parked.insert(occupant);
                    }
                }
                Ok(())
            })?;
        }
        Ok(())
    }

    fn effective_row(&self, key: &RowKey, snapshot: &SnapshotRow) -> SnapshotRow {
        let mut row = self.live.get(key).cloned().unwrap_or_default();
        row.extend(snapshot.clone());
        row
    }

    fn identity_params(&self, row: &SnapshotRow) -> Result<(String, Vec<SqlValue>)> {
        let primary = primary_columns(&self.columns);
        let names: Vec<_> = primary.iter().map(|c| c.name.as_str()).collect();
        let values = projection_values(row, &names).context("restore row lost its identity")?;
        let values = primary
            .iter()
            .zip(values)
            .map(|(column, value)| {
                decode_snapshot_cell(column, value, SnapshotVersion::Current.number())
            })
            .collect::<Result<_>>()?;
        Ok((where_columns(&names), values))
    }

    fn update_row(
        &self,
        conn: &Connection,
        key: &RowKey,
        row: &SnapshotRow,
        version: SnapshotVersion,
    ) -> Result<()> {
        let previous = &self.live[key];
        let parked_column = self
            .table
            .parking_column
            .filter(|_| self.parked.contains(key));
        let changes: Vec<_> = self
            .columns
            .iter()
            .filter_map(|column| {
                if column.primary_position > 0 {
                    return None;
                }
                let desired = row
                    .get(&column.name)
                    .or_else(|| previous.get(&column.name))?;
                (previous.get(&column.name) != Some(desired) || parked_column == Some(&column.name))
                    .then_some((column, desired))
            })
            .collect();
        if changes.is_empty() {
            return Ok(());
        }
        let (filter, mut values) = self.identity_params(previous)?;
        let mut updates = Vec::with_capacity(changes.len());
        for (column, value) in changes {
            let source_version = if row.contains_key(&column.name) {
                version
            } else {
                SnapshotVersion::Current
            };
            values.push(decode_snapshot_cell(
                column,
                value,
                source_version.number(),
            )?);
            updates.push(format!("\"{}\" = ?{}", column.name, values.len()));
        }
        let updated = conn.execute(
            &format!(
                "UPDATE {} SET {} WHERE {filter}",
                self.table.name,
                updates.join(", ")
            ),
            rusqlite::params_from_iter(values),
        )?;
        anyhow::ensure!(
            updated == 1,
            "retained identity {} changed during restore",
            key.join(", ")
        );
        self.restore_unknown_scene_revision(conn, row)
    }

    fn park_row(&self, conn: &Connection, key: &RowKey, parking_id: i64) -> Result<()> {
        let name = self
            .table
            .parking_column
            .context("missing restore parking column")?;
        let column = self
            .columns
            .iter()
            .find(|column| column.name == name)
            .context("unknown parking column")?;
        let previous = &self.live[key];
        let (filter, mut values) = self.identity_params(previous)?;
        let parking_value = if column.declared_type.eq_ignore_ascii_case("INTEGER") {
            Value::from(i64::MIN + parking_id)
        } else {
            Value::from(format!("spindle-restore:{}", Ulid::new()))
        };
        let parking_value =
            decode_snapshot_cell(column, &parking_value, SnapshotVersion::Current.number())?;
        values.push(parking_value);
        let parked = conn.execute(
            &format!(
                "UPDATE {} SET \"{name}\" = ?{} WHERE {filter}",
                self.table.name,
                values.len()
            ),
            rusqlite::params_from_iter(values),
        )?;
        anyhow::ensure!(
            parked == 1,
            "identity {} changed before moving its slot",
            key.join(", ")
        );
        Ok(())
    }

    fn insert_row(
        &self,
        conn: &Connection,
        row: &SnapshotRow,
        version: SnapshotVersion,
    ) -> Result<()> {
        let fields: Vec<_> = self
            .columns
            .iter()
            .filter_map(|column| row.get(&column.name).map(|value| (column, value)))
            .collect();
        let columns = fields
            .iter()
            .map(|(column, _)| format!("\"{}\"", column.name))
            .collect::<Vec<_>>();
        let placeholders = (1..=fields.len())
            .map(|i| format!("?{i}"))
            .collect::<Vec<_>>();
        let values = fields
            .into_iter()
            .map(|(column, value)| decode_snapshot_cell(column, value, version.number()))
            .collect::<Result<Vec<_>>>()?;
        let inserted = conn.execute(
            &format!(
                "INSERT INTO {} ({}) VALUES ({})",
                self.table.name,
                columns.join(", "),
                placeholders.join(", ")
            ),
            rusqlite::params_from_iter(values),
        )?;
        anyhow::ensure!(
            inserted == 1,
            "snapshot insert skipped in {}",
            self.table.name
        );
        self.restore_unknown_scene_revision(conn, row)
    }

    fn restore_unknown_scene_revision(&self, conn: &Connection, row: &SnapshotRow) -> Result<()> {
        if self.table.name == "scene"
            && row.get("prose_revision").and_then(Value::as_str) == Some("")
        {
            // V0082 mints a revision on insert or a rewrite that keeps the old
            // revision. Replay the saved unknown after those triggers run.
            // A revision-only update leaves the other scene triggers intact.
            let (filter, values) = self.identity_params(row)?;
            conn.execute(
                &format!(
                    "UPDATE scene SET prose_revision = '' WHERE {filter} AND prose_revision <> ''"
                ),
                rusqlite::params_from_iter(values),
            )?;
        }
        Ok(())
    }
}

#[derive(Default)]
struct ForeignReference {
    child: String,
    parent: String,
    child_columns: Vec<String>,
    parent_columns: Vec<String>,
    derived_cascade: bool,
    synthetic: bool,
}

fn foreign_references(conn: &Connection) -> Result<Vec<ForeignReference>> {
    // Read the live FK schema so a newly migrated table can never silently
    // cascade away durable rows before its ownership policy is reviewed.
    let mut stmt = conn.prepare(
        "SELECT schema.name, fk.id, fk.'table', fk.'from', fk.'to', fk.on_delete
         FROM sqlite_schema AS schema, pragma_foreign_key_list(schema.name) AS fk
         WHERE schema.type = 'table' AND schema.name NOT LIKE 'sqlite_%'
         ORDER BY schema.name, fk.id, fk.seq",
    )?;
    let mut rows = stmt.query([])?;
    let mut refs = BTreeMap::<(String, i64), ForeignReference>::new();
    while let Some(row) = rows.next()? {
        let child: String = row.get(0)?;
        let id: i64 = row.get(1)?;
        let parent: String = row.get(2)?;
        let reference = refs
            .entry((child.clone(), id))
            .or_insert_with(|| ForeignReference {
                child: child.clone(),
                parent,
                ..Default::default()
            });
        reference.child_columns.push(row.get(3)?);
        reference.parent_columns.push(
            row.get::<_, Option<String>>(4)?
                .unwrap_or_else(|| "id".into()),
        );
        let action: String = row.get(5)?;
        reference.derived_cascade = action == "CASCADE"
            && matches!(
                child.as_str(),
                "deep_check_cache"
                    | "semantic_continuity_cache"
                    | "authoring_scene_revision"
                    | "scene_commit_handoff"
            );
    }
    let mut refs: Vec<_> = refs.into_values().collect();
    // The application owns some direct references without SQL foreign keys.
    for (child, column, parent) in [
        ("canonical_fact", "supersedes_fact_id", "canonical_fact"),
        ("relationship_scene_delta", "scene_id", "scene"),
        ("quantity_state", "scene_id", "scene"),
        ("voice_anchor", "scene_id", "scene"),
        ("voice_anchor", "character_id", "character"),
    ] {
        refs.push(ForeignReference {
            child: child.into(),
            parent: parent.into(),
            child_columns: vec![column.into()],
            parent_columns: vec!["id".into()],
            synthetic: true,
            ..Default::default()
        });
    }
    for parent in BRANCH_RESTORE_MANIFEST {
        if !matches!(parent.owner, Owner::ProjectBranch)
            || matches!(parent.name, "knows" | "project_quantity_scheme")
        {
            continue;
        }
        for (child, column) in [
            ("canonical_fact", "subject_id"),
            ("quantity_state", "subject_id"),
            ("progression_event", "subject_id"),
            ("revision_marker", "target_record_id"),
        ] {
            refs.push(ForeignReference {
                child: child.into(),
                parent: parent.name.into(),
                child_columns: vec![column.into()],
                parent_columns: vec!["id".into()],
                synthetic: true,
                ..Default::default()
            });
        }
    }
    Ok(refs)
}

impl RestorePlan {
    fn table(&self, name: &str) -> Option<&TablePlan> {
        self.tables.iter().find(|table| table.table.name == name)
    }

    fn check_references(
        &mut self,
        conn: &Connection,
        project_id: &str,
        branch_id: &str,
    ) -> Result<()> {
        let mut external_references = Vec::new();
        for reference in foreign_references(conn)? {
            let child_names: Vec<_> = reference.child_columns.iter().map(String::as_str).collect();
            let parent_names: Vec<_> = reference
                .parent_columns
                .iter()
                .map(String::as_str)
                .collect();
            let parent = self.table(&reference.parent);
            let child = self.table(&reference.child);
            if let Some(parent) = parent.filter(|table| !table.deleted.is_empty())
                && !reference.derived_cascade
            {
                let child_columns = load_columns(conn, &reference.child)?;
                for key in &parent.deleted {
                    let previous = &parent.live[key];
                    for row in find_rows(
                        conn,
                        &reference.child,
                        &child_columns,
                        &child_names,
                        previous,
                        &parent_names,
                        SnapshotVersion::Current,
                    )? {
                        let child_key = key_for(&child_columns, &row).with_context(|| {
                            format!("cannot establish identity of {}", reference.child)
                        })?;
                        if let Some(child) = child {
                            if child.deleted.contains(&child_key) {
                                continue;
                            }
                            if let Some(desired) = child.final_row(&child_key) {
                                let desired = child.effective_row(&child_key, desired);
                                if projection_values(&desired, &child_names)
                                    != projection_values(previous, &parent_names)
                                {
                                    continue;
                                }
                            }
                        }
                        external_references.push(format!(
                            "{} {} is referenced by {} {}",
                            reference.parent,
                            key.join(", "),
                            reference.child,
                            child_key.join(", "),
                        ));
                    }
                }
            }
            // Synthetic references are historical in some producers. Guard
            // deleting a real target above without imposing new creation
            // rules on old rows. SQLite checks authored declared references.
            if reference.synthetic {
                if let (Some(parent), Some(child)) = (parent, child)
                    && !parent.deleted.is_empty()
                {
                    let removed: BTreeSet<_> = parent
                        .deleted
                        .iter()
                        .filter_map(|key| {
                            projection_values(&parent.live[key], &parent_names).map(|values| {
                                values.into_iter().map(Value::to_string).collect::<RowKey>()
                            })
                        })
                        .collect();
                    for (key, row) in child.retained.iter().chain(&child.inserted) {
                        let final_row = child.effective_row(key, row);
                        if let Some(values) = projection_values(&final_row, &child_names) {
                            let targets: RowKey =
                                values.into_iter().map(Value::to_string).collect();
                            if removed.contains(&targets) {
                                external_references.push(format!(
                                    "{} {} is referenced by {} {}",
                                    reference.parent,
                                    targets.join(", "),
                                    reference.child,
                                    key.join(", ")
                                ));
                            }
                        }
                    }
                }
                continue;
            }
            if let Some(child) = child {
                let parent_columns = match parent {
                    Some(table) => table.columns.clone(),
                    None => load_columns(conn, &reference.parent)?,
                };
                for (child_key, row) in child.retained.iter().chain(&child.inserted) {
                    let row = child.effective_row(child_key, row);
                    let Some(values) = projection_values(&row, &child_names) else {
                        continue;
                    };
                    let mut parent_identity = SnapshotRow::new();
                    for (name, value) in parent_names.iter().zip(&values) {
                        parent_identity.insert((*name).to_string(), (*value).clone());
                    }
                    let proposed = parent.and_then(|table| {
                        key_for(&parent_columns, &parent_identity)
                            .ok()
                            .map(|key| (table.final_row(&key), table.deleted.contains(&key)))
                    });
                    let target = match proposed {
                        Some((Some(row), _)) => Some(row.clone()),
                        Some((None, true)) => None,
                        _ => find_rows(
                            conn,
                            &reference.parent,
                            &parent_columns,
                            &parent_names,
                            &row,
                            &child_names,
                            self.version,
                        )?
                        .pop(),
                    };
                    let target = target.with_context(|| {
                        format!(
                            "{} {} references a missing {} ({})",
                            reference.child,
                            child_key.join(", "),
                            reference.parent,
                            values
                                .iter()
                                .map(|v| v.to_string())
                                .collect::<Vec<_>>()
                                .join(", ")
                        )
                    })?;
                    if reference.parent != "import_session"
                        && reference.parent != "research_source"
                        && let Some(owner) = target.get("project_id").and_then(Value::as_str)
                    {
                        anyhow::ensure!(
                            owner == project_id,
                            "{} {} references {} in another project",
                            reference.child,
                            child_key.join(", "),
                            reference.parent
                        );
                    }
                }
            }
        }
        self.check_authored_links(conn, branch_id, &mut external_references)?;
        external_references.sort_unstable();
        external_references.dedup();
        self.external_references = external_references;
        anyhow::ensure!(
            self.external_references.is_empty(),
            "cannot restore without changing dependent rows: {}; move or remove the dependency before retrying",
            self.external_references.join("; "),
        );
        Ok(())
    }

    fn apply(&self, tx: &Transaction<'_>) -> Result<RewoundCompositeEffects> {
        tx.pragma_update(None, "defer_foreign_keys", "ON")?;
        for table in &self.tables {
            for (index, key) in table.parked.iter().enumerate() {
                table.park_row(tx, key, i64::try_from(index)?)?;
            }
        }
        // Rewire surviving rows before removing their previous parents.
        for table in &self.tables {
            for (key, row) in &table.retained {
                table
                    .update_row(tx, key, row, self.version)
                    .with_context(|| format!("update retained {}", table.table.name))?;
            }
        }
        for table in self.tables.iter().rev() {
            for key in &table.deleted {
                let previous = &table.live[key];
                let (filter, params) = table.identity_params(previous)?;
                tx.execute(
                    &format!("DELETE FROM {} WHERE {filter}", table.table.name),
                    rusqlite::params_from_iter(params),
                )?;
            }
        }
        for table in &self.tables {
            for row in table.inserted.values() {
                table
                    .insert_row(tx, row, self.version)
                    .with_context(|| format!("insert snapshot {}", table.table.name))?;
            }
        }
        let mut effects = RewoundCompositeEffects::default();
        for table in &self.tables {
            let mut reordered_states = BTreeSet::new();
            for group in &table.state_order {
                if restore_state_row_order(tx, group)? {
                    reordered_states.extend(group.iter().map(String::as_str));
                }
            }
            for (id, row) in table.retained.iter().chain(&table.inserted) {
                let actual = lookup_row(tx, table.table.name, &table.columns, row, self.version)?
                    .with_context(|| {
                    format!(
                        "restored {} identity {} did not survive",
                        table.table.name,
                        id.join(", ")
                    )
                })?;
                if self.version == SnapshotVersion::Current {
                    let mismatch = row
                        .iter()
                        .find(|(name, value)| actual.get(*name) != Some(*value));
                    anyhow::ensure!(
                        mismatch.is_none(),
                        "restored {} identity {} does not match the snapshot column {}",
                        table.table.name,
                        id.join(", "),
                        mismatch.map(|(name, _)| name.as_str()).unwrap_or("")
                    );
                }
                let mut owner_columns = vec!["project_id", "branch_id"];
                if let Owner::Parent { column, .. } = table.table.owner {
                    owner_columns.push(column);
                }
                for name in owner_columns {
                    if let Some(value) = row.get(name) {
                        anyhow::ensure!(
                            actual.get(name) == Some(value),
                            "restored {} identity {} changed ownership",
                            table.table.name,
                            id.join(", ")
                        );
                    }
                }
                let previous = table.live.get(id);
                if previous != Some(&actual)
                    || actual
                        .get("id")
                        .and_then(Value::as_str)
                        .is_some_and(|id| reordered_states.contains(id))
                {
                    if let Some(previous) = previous {
                        effects.observe_row(table.table.name, previous);
                    }
                    effects.observe_row(table.table.name, &actual);
                }
            }
            for id in &table.deleted {
                anyhow::ensure!(
                    lookup_row(
                        tx,
                        table.table.name,
                        &table.columns,
                        &table.live[id],
                        SnapshotVersion::Current
                    )?
                    .is_none(),
                    "deleted {} identity {} survived restore",
                    table.table.name,
                    id.join(", ")
                );
                effects.observe_row(table.table.name, &table.live[id]);
            }
        }
        let violation: Option<(String, String)> = tx
            .query_row(
                "SELECT \"table\", parent FROM pragma_foreign_key_check LIMIT 1",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .optional()?;
        if let Some((child, parent)) = violation {
            anyhow::bail!(
                "restore failed referential validation: {child} references missing {parent}"
            );
        }
        Ok(effects)
    }
}

fn restore_state_row_order(conn: &Connection, ordered_ids: &[String]) -> Result<bool> {
    let mut lookup = conn.prepare_cached("SELECT rowid FROM character_state WHERE id = ?1")?;
    let actual = ordered_ids
        .iter()
        .map(|id| lookup.query_row([id], |row| row.get::<_, i64>(0)))
        .collect::<rusqlite::Result<Vec<_>>>()?;
    if actual.is_sorted() {
        return Ok(false);
    }
    // Reuse this group's existing SQLite slots. A retained row may need to
    // move ahead of an inserted row, including when all the saved cells match.
    let mut desired = actual.clone();
    desired.sort_unstable();
    let mut scratch: i64 = conn.query_row("SELECT MAX(rowid) FROM character_state", [], |row| {
        row.get(0)
    })?;
    let mut moves = Vec::new();
    let mut move_row =
        conn.prepare_cached("UPDATE character_state SET rowid = ?1 WHERE id = ?2 AND rowid = ?3")?;
    for ((id, from), &to) in ordered_ids.iter().zip(actual).zip(&desired) {
        if from != to {
            scratch = scratch
                .checked_add(1)
                .context("character state order exhausted rowid")?;
            anyhow::ensure!(
                move_row.execute(params![scratch, id, from])? == 1,
                "character state {id} changed while restoring its order"
            );
            moves.push((id, scratch, to));
        }
    }
    for (id, from, to) in moves {
        anyhow::ensure!(
            move_row.execute(params![to, id, from])? == 1,
            "character state {id} did not keep its restored order"
        );
    }
    for (id, to) in ordered_ids.iter().zip(desired) {
        anyhow::ensure!(
            lookup.query_row([id], |row| row.get::<_, i64>(0))? == to,
            "character state {id} changed after restoring its order"
        );
    }
    Ok(true)
}

#[cfg(test)]
mod snapshot_cell_tests {
    use super::*;
    use serde_json::json;

    #[test]
    fn snapshot_cells_capture_and_bind_tagged_blobs() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch(
            "CREATE TABLE cells (payload BLOB NOT NULL);
             INSERT INTO cells VALUES (X'00FF10'), (X'');",
        )
        .unwrap();
        let columns = load_columns(&conn, "cells").unwrap();
        let rows = read_rows(&conn, "cells", &columns, "1 ORDER BY rowid", []).unwrap();
        let values = [json!({"$blob": "AP8Q"}), json!({"$blob": ""})];
        for ((row, value), bytes) in rows.iter().zip(values).zip([vec![0, 255, 16], vec![]]) {
            assert_eq!(row["payload"], value);
            let bound =
                decode_snapshot_cell(&columns[0], &value, SnapshotVersion::Current.number())
                    .unwrap();
            let stored: (String, Vec<u8>) = conn
                .query_row("SELECT typeof(?1), ?1", [bound], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            assert_eq!(stored, ("blob".into(), bytes));
        }
    }

    #[test]
    fn snapshot_cells_reject_mismatched_blob_storage_before_capture() {
        for (kind, stored) in [("TEXT", "X'00FF10'"), ("BLOB", "'plain text'")] {
            let conn = Connection::open_in_memory().unwrap();
            conn.execute_batch(&format!(
                "CREATE TABLE cells (payload {kind} NOT NULL);
                 INSERT INTO cells VALUES ({stored});",
            ))
            .unwrap();
            let columns = load_columns(&conn, "cells").unwrap();
            assert!(
                read_rows(&conn, "cells", &columns, "1", []).is_err(),
                "snapshot captured {stored} in a declared {kind} column"
            );
        }
    }

    #[test]
    fn snapshot_cells_reject_malformed_blob_representations() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE cells (payload BLOB)")
            .unwrap();
        let columns = load_columns(&conn, "cells").unwrap();
        for (version, value) in [
            (SnapshotVersion::Current, json!("base64:AP8Q")),
            (SnapshotVersion::Current, json!({"$blob": "!"})),
            (SnapshotVersion::Current, json!({"$blob": 123})),
            (
                SnapshotVersion::Current,
                json!({"$blob": "", "extra": "value"}),
            ),
            (SnapshotVersion::Current, json!({"wrong": "AP8Q"})),
            (SnapshotVersion::Legacy, json!("base64:!")),
            (SnapshotVersion::Legacy, json!({"$blob": "AP8Q"})),
        ] {
            let row = SnapshotRow::from_iter([("payload".into(), value)]);
            assert!(
                validate_snapshot_values(version, &columns, &row).is_err(),
                "{version:?} accepted {row:?}"
            );
        }
    }

    #[test]
    fn snapshot_cells_accept_legacy_blobs() {
        let conn = Connection::open_in_memory().unwrap();
        conn.execute_batch("CREATE TABLE cells (payload BLOB)")
            .unwrap();
        let columns = load_columns(&conn, "cells").unwrap();
        for (value, bytes) in [
            (json!("base64:AP8Q"), vec![0, 255, 16]),
            (json!("base64:"), vec![]),
        ] {
            let bound = decode_snapshot_cell(&columns[0], &value, SnapshotVersion::Legacy.number())
                .unwrap();
            let stored: (String, Vec<u8>) = conn
                .query_row("SELECT typeof(?1), ?1", [bound], |row| {
                    Ok((row.get(0)?, row.get(1)?))
                })
                .unwrap();
            assert_eq!(stored, ("blob".into(), bytes));
        }
    }
}
