use std::collections::BTreeMap;
use std::path::{Component, Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

use anyhow::{Context, Result, anyhow, bail, ensure};
use serde::{Deserialize, Serialize};
use serde_json::Value;
use sha2::{Digest, Sha256};

use super::{ArtifactStore, READER_SIM_NOTES_PATH};
use crate::state::HarnessState;

const RUN_DIRECTORY: &str = "authoring-runs-v1";
const SHA256_HEX_LEN: usize = 64;

pub(crate) fn digest(bytes: &[u8]) -> String {
    format!("{:x}", Sha256::digest(bytes))
}

pub(super) fn unique_suffix() -> String {
    static COUNTER: AtomicU64 = AtomicU64::new(0);
    let sequence = COUNTER.fetch_add(1, Ordering::Relaxed);
    let time = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default();
    format!("{}-{}-{sequence}", std::process::id(), time.as_nanos())
}

pub fn new_artifact_run_id() -> String {
    format!("standalone-run:{}", digest(unique_suffix().as_bytes()))
}

pub(crate) fn legacy_artifact_run_id(state_path: &Path) -> String {
    let absolute_path = state_path.canonicalize().unwrap_or_else(|_| {
        std::path::absolute(state_path).unwrap_or_else(|_| state_path.to_path_buf())
    });
    format!(
        "legacy-standalone-run:{}",
        digest(absolute_path.as_os_str().as_encoded_bytes())
    )
}

pub(super) fn run_subdirectory(run: &str) -> String {
    format!("{RUN_DIRECTORY}/{}", digest(run.as_bytes()))
}

pub fn run_artifacts_dir(base: &str, run: &str) -> String {
    format!("{base}/{}", run_subdirectory(run))
}

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ArtifactOwner {
    pub project_id: String,
    pub branch_id: String,
    pub book_number: i32,
    pub run_id: String,
    pub slot: String,
    pub source_revision: String,
    pub input_digest: String,
    pub attempt: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
enum Slot {
    Scene(i32, i32),
    Summary(i32),
    Checkpoint(i32, i32),
    ReaderNotes,
}

impl Slot {
    fn from_document(value: &Value) -> Result<Self> {
        let pos = |key| {
            value[key]
                .as_i64()
                .and_then(|number| i32::try_from(number).ok())
                .with_context(|| format!("missing artifact position {key}"))
        };
        if value.get("scene_order").is_some() {
            Ok(Self::Scene(pos("chapter_number")?, pos("scene_order")?))
        } else if value.get("chapter_number").is_some() {
            Ok(Self::Summary(pos("chapter_number")?))
        } else if value.get("start_chapter").is_some() {
            Ok(Self::Checkpoint(pos("start_chapter")?, pos("end_chapter")?))
        } else if value.get("updated_through_chapter").is_some() {
            Ok(Self::ReaderNotes)
        } else {
            bail!("unrecognized authoring artifact document")
        }
    }

    fn accepts_path(&self, path: &str) -> bool {
        match *self {
            Self::Scene(chapter, order) => {
                path == ArtifactStore::scene_relative_path(chapter, order)
                    || ArtifactStore::is_plan_revision_scene_path(path, chapter, order)
            }
            Self::Summary(chapter) => path == ArtifactStore::summary_relative_path(chapter),
            Self::Checkpoint(start, end) => {
                path == ArtifactStore::checkpoint_relative_path(start, end)
            }
            Self::ReaderNotes => path == READER_SIM_NOTES_PATH,
        }
    }
}

#[derive(Debug)]
pub(super) struct UnownedLegacyArtifact;

impl std::fmt::Display for UnownedLegacyArtifact {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("legacy artifact ownership is ambiguous; the file is preserved. Re-save the draft with its verified continuity package or deliberately reconstruct the checkpoint before resuming")
    }
}

impl std::error::Error for UnownedLegacyArtifact {}

#[derive(Clone, Debug)]
struct ExpectedArtifact {
    slot: Slot,
    save_point_id: Option<String>,
}

#[derive(Clone, Debug)]
pub(super) struct RunScope {
    project_id: String,
    branch_id: String,
    book_number: i32,
    run_id: String,
    /// Old state retains its base. New generations are isolated below it.
    generation_prefix: Option<String>,
    expected: BTreeMap<String, Option<ExpectedArtifact>>,
}

impl RunScope {
    pub(super) fn new(state_path: &Path, state: &HarnessState) -> Self {
        let run_id = state
            .artifact_run_id
            .clone()
            .unwrap_or_else(|| legacy_artifact_run_id(state_path));
        let subdirectory = run_subdirectory(&run_id);
        let generation_prefix =
            (!Path::new(&state.artifacts_dir).ends_with(&subdirectory)).then_some(subdirectory);
        let mut expected = BTreeMap::new();
        let mut record = |path: Option<&String>, slot, save_point_id| {
            if let Some(path) = path {
                expected
                    .entry(path.clone())
                    .and_modify(|existing| *existing = None)
                    .or_insert(Some(ExpectedArtifact {
                        slot,
                        save_point_id,
                    }));
            }
        };
        for chapter in &state.chapters {
            record(
                chapter.summary_artifact_path.as_ref(),
                Slot::Summary(chapter.chapter_number),
                None,
            );
            for scene in &chapter.scenes {
                record(
                    scene.scene_artifact_path.as_ref(),
                    Slot::Scene(chapter.chapter_number, scene.scene_order),
                    None,
                );
            }
        }
        for checkpoint in &state.checkpoint_history {
            record(
                checkpoint.report_artifact_path.as_ref(),
                Slot::Checkpoint(checkpoint.start_chapter, checkpoint.end_chapter),
                Some(checkpoint.save_point_id.clone()),
            );
        }
        Self {
            project_id: state.project_id.clone(),
            branch_id: state.active_branch_id.clone(),
            book_number: state.book_number,
            run_id,
            generation_prefix,
            expected,
        }
    }

    pub(super) fn is_legacy_standalone(&self) -> bool {
        self.generation_prefix.is_some() && self.run_id.starts_with("legacy-standalone-run:")
    }

    pub(super) fn is_selected(&self, relative: &str) -> bool {
        self.expected.contains_key(relative)
    }

    fn check_expected(&self, relative: &str, slot: &Slot, payload: &Value) -> Result<()> {
        if let Some(expected) = self.expected.get(relative) {
            let expected = expected
                .as_ref()
                .context("artifact path is shared by multiple slots")?;
            ensure!(
                &expected.slot == slot,
                "artifact position does not match its run state"
            );
            if let Some(save_point_id) = expected.save_point_id.as_deref() {
                ensure!(
                    payload["save_point"]["save_point_id"].as_str() == Some(save_point_id),
                    "checkpoint artifact save point does not match its run state"
                );
            }
        }
        Ok(())
    }

    pub(super) fn logical_path(&self, relative: &str) -> String {
        let relative = self
            .generation_prefix
            .as_deref()
            .and_then(|prefix| relative.strip_prefix(prefix)?.strip_prefix('/'))
            .unwrap_or(relative);
        match generation_digest(relative) {
            Some(hash) => format!(
                "{}.json",
                &relative[..relative.len() - hash.len() - ".json".len() - 1]
            ),
            None => relative.to_string(),
        }
    }

    pub(super) fn stamp(
        &self,
        relative: &str,
        mut value: Value,
        prior: Option<ArtifactOwner>,
    ) -> Result<(String, Value)> {
        let slot = Slot::from_document(&value)?;
        let logical = self.logical_path(relative);
        ensure!(
            slot.accepts_path(&logical),
            "artifact position does not match its path"
        );
        self.check_expected(relative, &slot, &value)?;
        self.check_payload_branch(&slot, &value)?;
        let (source_revision, input_digest) = input_identity(&slot, &logical, &value)?;
        let attempt = prior
            .filter(|prior| prior.input_digest == input_digest)
            .map_or_else(
                || {
                    // The save point ID is already an immutable checkpoint attempt.
                    // Replaying identical report bytes publishes the same path.
                    if matches!(slot, Slot::Checkpoint(..)) {
                        source_revision.clone()
                    } else {
                        unique_suffix()
                    }
                },
                |prior| prior.attempt,
            );
        let owner = ArtifactOwner {
            project_id: self.project_id.clone(),
            branch_id: self.branch_id.clone(),
            book_number: self.book_number,
            run_id: self.run_id.clone(),
            slot: logical.clone(),
            source_revision,
            input_digest,
            attempt,
        };
        value
            .as_object_mut()
            .context("artifact must be a JSON object")?
            .insert("owner".to_owned(), serde_json::to_value(owner)?);
        let logical = logical
            .strip_suffix(".json")
            .context("missing JSON artifact suffix")?;
        let generation = digest(&serde_json::to_vec_pretty(&value)?);
        let file = format!("{logical}.{generation}.json");
        Ok((
            self.generation_prefix
                .as_ref()
                .map_or_else(|| file.clone(), |prefix| format!("{prefix}/{file}")),
            value,
        ))
    }

    pub(super) fn validate(
        &self,
        selected: &str,
        relative: &str,
        raw: &[u8],
        value: &Value,
    ) -> Result<Option<ArtifactOwner>> {
        let slot = Slot::from_document(value)?;
        let logical = self.logical_path(relative);
        ensure!(
            slot.accepts_path(&logical),
            "artifact position does not match its path"
        );
        self.check_expected(selected, &slot, value)?;
        if let Some(wanted_digest) = generation_digest(relative) {
            if let Some(prefix) = &self.generation_prefix {
                ensure!(
                    relative
                        .strip_prefix(prefix)
                        .is_some_and(|tail| tail.starts_with('/')),
                    "artifact generation is outside this run's directory"
                );
            }
            ensure!(
                wanted_digest == digest(raw),
                "stored artifact digest does not match the published generation"
            );
            let owner: ArtifactOwner = serde_json::from_value(value["owner"].clone())
                .context("artifact has no valid owner")?;
            let (source_revision, input_digest) = input_identity(&slot, &logical, value)?;
            ensure!(
                owner.project_id == self.project_id
                    && owner.branch_id == self.branch_id
                    && owner.book_number == self.book_number
                    && owner.run_id == self.run_id
                    && owner.slot == logical
                    && owner.source_revision == source_revision
                    && owner.input_digest == input_digest
                    && !owner.attempt.is_empty(),
                "artifact identity does not match its run or input"
            );
            self.check_payload_branch(&slot, value)?;
            return Ok(Some(owner));
        }

        let legacy_proved = self.generation_prefix.is_some()
            && self.is_selected(selected)
            && match slot {
                Slot::Summary(_) => value["run_id"].as_str() == Some(self.run_id.as_str()),
                Slot::Checkpoint(_, _) => self.expected.get(selected).is_some_and(Option::is_some),
                Slot::Scene(_, _) | Slot::ReaderNotes => false,
            };
        if !legacy_proved {
            return Err(UnownedLegacyArtifact.into());
        }
        self.check_payload_branch(&slot, value)?;
        Ok(None)
    }

    fn check_payload_branch(&self, slot: &Slot, value: &Value) -> Result<()> {
        if matches!(slot, Slot::Checkpoint(..)) {
            ensure!(
                value["save_point"]["branch_id"].as_str() == Some(self.branch_id.as_str()),
                "checkpoint artifact save point does not match its run branch"
            );
        }
        Ok(())
    }
}

pub(super) fn generation_digest(path: &str) -> Option<&str> {
    let (_, hash) = path.strip_suffix(".json")?.rsplit_once('.')?;
    (hash.len() == SHA256_HEX_LEN && hash.bytes().all(|byte| byte.is_ascii_hexdigit()))
        .then_some(hash)
}

fn input_identity(slot: &Slot, logical: &str, value: &Value) -> Result<(String, String)> {
    // Bind the originating input independently of mutable output/status fields.
    let inputs = match slot {
        Slot::Scene(_, _) => serde_json::json!({
            "prompt": value["prompt"],
            "rating": value["rating"],
            "route_name": value["route_name"],
            "agent_id": value["agent_id"],
            "source_revision": value["source_revision"],
            "research_context_hash": value["research_context_hash"],
            "host_package": if value["adapter_kind"] == "host" { &value["package"] } else { &Value::Null },
        }),
        Slot::Summary(_) => serde_json::json!({
            "prompt": value["prompt"], "rating": value["rating"], "source_revision": value["source_revision"],
        }),
        Slot::Checkpoint(_, _) => value["save_point"].clone(),
        Slot::ReaderNotes => serde_json::json!({
            "updated_through_chapter": value["updated_through_chapter"], "history": value["history"],
        }),
    };
    let mut inputs = inputs;
    if matches!(slot, Slot::Scene(..)) && value.get("manuscript_revision").is_some() {
        inputs["manuscript_revision"] = value["manuscript_revision"].clone();
    }
    let input_digest = digest(&serde_json::to_vec(&inputs)?);
    let source_revision = if let Some(revision) = value["source_revision"].as_str() {
        revision.to_owned()
    } else {
        match slot {
            Slot::Scene(_, _) => logical
                .trim_end_matches(".json")
                .rsplit_once("-r")
                .map_or_else(
                    || input_digest.clone(),
                    |(_, revision)| revision.to_string(),
                ),
            Slot::Checkpoint(_, _) => value["save_point"]["save_point_id"]
                .as_str()
                .context("checkpoint artifact has no save point identity")?
                .to_owned(),
            Slot::Summary(_) | Slot::ReaderNotes => input_digest.clone(),
        }
    };
    Ok((source_revision, input_digest))
}

pub(super) fn checked_path(root: &Path, relative: &str) -> Result<PathBuf> {
    let relative = Path::new(relative);
    ensure!(
        relative.components().next().is_some()
            && relative
                .components()
                .all(|c| matches!(c, Component::Normal(_))),
        "invalid relative artifact path {}",
        relative.display()
    );
    let mut path = root.to_path_buf();
    for component in relative {
        path.push(component);
        match std::fs::symlink_metadata(&path) {
            Ok(meta) if meta.file_type().is_symlink() => {
                return Err(anyhow!("symlink in artifact path {}", path.display()));
            }
            Ok(_) => (),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => (),
            Err(error) => {
                return Err(error)
                    .with_context(|| format!("cannot inspect artifact path {}", path.display()));
            }
        }
    }
    Ok(path)
}
