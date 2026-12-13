use std::fs::{self, OpenOptions};
use std::path::{Path, PathBuf};
use std::sync::Mutex;

use anyhow::{Context, Result};
use serde::{Deserialize, Deserializer, Serialize};
use spindle_core::drafting::{EditorialRunConfig, ResolvedEditorialSettingsV1};
use spindle_core::models::{AgencyWarning, ContentRating};

#[derive(Debug, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ChapterRange {
    pub start_chapter: i32,
    pub end_chapter: i32,
}

impl ChapterRange {
    pub fn contains(&self, chapter_number: i32) -> bool {
        chapter_number >= self.start_chapter && chapter_number <= self.end_chapter
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessSeed {
    pub project_id: String,
    pub book_number: i32,
    pub range: ChapterRange,
    pub checkpoint_interval: usize,
    #[serde(default)]
    pub editorial_directives: Vec<String>,
    #[serde(default)]
    pub mining_policy: Option<String>,
    #[serde(default)]
    pub max_revise_attempts: Option<i32>,
    #[serde(default)]
    pub checkpoint_policy: Option<String>,
    #[serde(default)]
    pub replan_policy: Option<String>,
    #[serde(default)]
    pub draft_mode: Option<String>,
    /// Additive opt-in editorial controller configuration. Absent (or
    /// `editorial_policy = "legacy"`) preserves exact legacy behavior.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editorial: Option<EditorialRunConfig>,
    /// Local path to the durable editorial-controller artifact prepared by the
    /// server. Absent until the controller is prepared.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editorial_controller_path: Option<String>,
    #[serde(default)]
    pub chapters: Vec<ChapterSeed>,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterSeed {
    pub chapter_number: i32,
    pub synopsis: String,
    #[serde(default)]
    pub pov_character_id: Option<String>,
    #[serde(default)]
    pub scenes: Vec<SceneSeed>,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SceneSeed {
    pub scene_order: i32,
    #[serde(default)]
    pub character_ids: Vec<String>,
    pub location_id: String,
    pub content_rating: ContentRating,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub source_path: Option<String>,
    #[serde(default)]
    pub research_required: Option<bool>,
    #[serde(default)]
    pub research_tags: Vec<String>,
    #[serde(default)]
    pub explicit_query: Option<String>,
}

/// On-disk revision observed by this instance of the standalone state.
#[derive(Debug, Default)]
pub struct StatePublication {
    observed: Mutex<Option<(PathBuf, String)>>,
    temporary: bool,
}

impl StatePublication {
    /// MCP scratch state has a unique path per operation and one writer.
    pub fn temporary() -> Self {
        Self {
            observed: Mutex::new(None),
            temporary: true,
        }
    }
}

impl Clone for StatePublication {
    fn clone(&self) -> Self {
        Self {
            observed: Mutex::new(
                self.observed
                    .lock()
                    .expect("state publication lock")
                    .clone(),
            ),
            temporary: self.temporary,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct HarnessState {
    pub project_id: String,
    pub active_branch_id: String,
    pub book_number: i32,
    pub range: ChapterRange,
    pub checkpoint_interval: usize,
    pub last_checkpoint_end_chapter: i32,
    #[serde(default = "default_artifacts_dir")]
    pub artifacts_dir: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub artifact_run_id: Option<String>,
    #[serde(skip)]
    pub state_publication: StatePublication,
    #[serde(default)]
    pub editorial_directives: Vec<String>,
    /// Canon-mining policy for this run (evolution §3.1). `None` (pre-upgrade
    /// and default) or `Some("disabled")` runs the loop exactly as before;
    /// `Some("propose_all")` inserts a `MineScene` step after each scene's
    /// commit. Additive with a serde default so state fixtures written before
    /// this field existed still deserialize.
    #[serde(default)]
    pub mining_policy: Option<String>,
    /// Bounded in-run verify/revise budget (evolution §3.2). `None` (pre-upgrade
    /// and default) or `Some(0)` runs the loop exactly as before; `Some(1..=2)`
    /// inserts a `VerifyScene` step after each draft and lets warning-or-worse
    /// findings drive up to N bounded `ReviseScene` passes. Additive with a
    /// serde default so pre-P2.2 state fixtures still deserialize.
    #[serde(default)]
    pub max_revise_attempts: Option<i32>,
    /// Checkpoint policy for this run (evolution §3.3). `None` (pre-upgrade and
    /// default) or `Some("manual")` runs the classic 4-step operator checkpoint
    /// flow exactly as before; `Some("auto_advisory")` / `Some("auto_strict")`
    /// let the harness self-clear a checkpoint in-process. Additive with a serde
    /// default so pre-P3 state fixtures still deserialize.
    #[serde(default)]
    pub checkpoint_policy: Option<String>,
    /// Living-outline replan policy for this run (ADR 0003, evolution §3.5).
    /// `None` (pre-upgrade and default) or `Some("disabled")` runs the loop
    /// exactly as before (never replans); `Some("propose_all")` inserts a
    /// `ReplanChapter` step after each chapter summary. Additive with a serde
    /// default so pre-P4 state fixtures still deserialize.
    #[serde(default)]
    pub replan_policy: Option<String>,
    /// Scene drafting output mode (`None` = `legacy_json`, `Some("decoupled_prose")` = plain-text prose + separate extraction).
    #[serde(default)]
    pub draft_mode: Option<String>,
    /// Resolved, persisted editorial settings. `None` means legacy behavior and
    /// no editorial status/actions are emitted, preserving older runs' output.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub resolved_editorial: Option<ResolvedEditorialSettingsV1>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub editorial_controller_path: Option<String>,
    #[serde(default)]
    pub chapters: Vec<ChapterState>,
    #[serde(default)]
    pub checkpoint_history: Vec<CheckpointRecord>,
}

impl HarnessSeed {
    /// Resolve the additive editorial config into the persisted settings record.
    /// A missing or legacy config resolves to `None` so legacy runs emit no new
    /// status, actions, or budget checks.
    pub fn resolve_editorial_settings(&self) -> Result<Option<ResolvedEditorialSettingsV1>> {
        let Some(config) = &self.editorial else {
            return Ok(None);
        };
        let resolved = ResolvedEditorialSettingsV1::resolve(config)
            .map_err(|error| anyhow::anyhow!("invalid editorial configuration: {error}"))?;
        if resolved.is_legacy() {
            return Ok(None);
        }
        Ok(Some(resolved))
    }
}

impl HarnessState {
    pub fn from_seed(seed: HarnessSeed, active_branch_id: String) -> Self {
        let resolved_editorial = seed.resolve_editorial_settings().ok().flatten();
        let editorial_controller_path = seed.editorial_controller_path.clone();
        let mining_policy =
            spindle_core::models::validate_mining_policy(seed.mining_policy.as_deref())
                .unwrap_or(seed.mining_policy);
        let max_revise_attempts =
            spindle_core::models::validate_max_revise_attempts(seed.max_revise_attempts)
                .unwrap_or(seed.max_revise_attempts);
        let checkpoint_policy =
            spindle_core::models::validate_checkpoint_policy(seed.checkpoint_policy.as_deref())
                .unwrap_or(seed.checkpoint_policy);
        let replan_policy =
            spindle_core::models::validate_replan_policy(seed.replan_policy.as_deref())
                .unwrap_or(seed.replan_policy);
        let draft_mode = spindle_core::models::validate_draft_mode(seed.draft_mode.as_deref())
            .unwrap_or(seed.draft_mode);
        let artifact_run_id = crate::artifacts::new_artifact_run_id();
        let mut state = Self {
            project_id: seed.project_id,
            active_branch_id,
            book_number: seed.book_number,
            range: seed.range.clone(),
            checkpoint_interval: seed.checkpoint_interval,
            last_checkpoint_end_chapter: seed.range.start_chapter - 1,
            artifacts_dir: crate::artifacts::run_artifacts_dir(
                &default_artifacts_dir(),
                &artifact_run_id,
            ),
            artifact_run_id: Some(artifact_run_id),
            state_publication: StatePublication::default(),
            editorial_directives: seed.editorial_directives,
            mining_policy,
            max_revise_attempts,
            checkpoint_policy,
            replan_policy,
            draft_mode,
            resolved_editorial,
            editorial_controller_path,
            chapters: seed
                .chapters
                .into_iter()
                .map(|chapter| ChapterState {
                    chapter_number: chapter.chapter_number,
                    planned: true,
                    synopsis: chapter.synopsis,
                    pov_character_id: chapter.pov_character_id,
                    status: ChapterStatus::Pending,
                    scenes: chapter
                        .scenes
                        .into_iter()
                        .map(|scene| SceneState {
                            scene_order: scene.scene_order,
                            character_ids: scene.character_ids,
                            location_id: scene.location_id,
                            content_rating: scene.content_rating,
                            tone: scene.tone,
                            source_path: scene.source_path,
                            phase: ScenePhase::Pending,
                            scene_id: None,
                            replacement_for_revision: None,
                            scene_artifact_path: None,
                            draft_diagnostics: None,
                            blocked_reason: None,
                            research_required: scene.research_required,
                            research_tags: scene.research_tags,
                            explicit_query: scene.explicit_query,
                            research_pack_empty: false,
                            research_tags_matched: true,
                            mine_status: None,
                            mine_detail: None,
                            verify_status: None,
                            verify_detail: None,
                            revise_attempts: 0,
                            last_finding_fingerprint: None,
                            revision_directives: None,
                        })
                        .collect(),
                    summary_saved: false,
                    summary_artifact_path: None,
                    replan_status: None,
                    replan_detail: None,
                })
                .collect(),
            checkpoint_history: Vec::new(),
        };
        state.normalize();
        state
    }

    pub fn uses_decoupled_prose(&self) -> bool {
        self.draft_mode.as_deref() == Some("decoupled_prose")
    }

    pub fn load(path: &Path) -> Result<Self> {
        let raw = fs::read_to_string(path)
            .with_context(|| format!("failed to read harness state {}", path.display()))?;
        let mut state: Self = serde_json::from_str(&raw)
            .with_context(|| format!("failed to parse harness state {}", path.display()))?;
        state.state_publication = StatePublication {
            observed: Mutex::new(Some((
                state_publication_path(path)?,
                crate::artifacts::content_digest(raw.as_bytes()),
            ))),
            temporary: false,
        };
        state.normalize();
        Ok(state)
    }

    pub fn save(&self, path: &Path) -> Result<()> {
        let mut normalized = self.clone();
        normalized.normalize();
        normalized
            .artifact_run_id
            .get_or_insert_with(|| crate::artifacts::legacy_artifact_run_id(path));
        if self.state_publication.temporary {
            return crate::artifacts::write_json_atomic(path, &normalized);
        }
        let path = state_publication_path(path)?;
        let parent = path
            .parent()
            .context("state path has no parent directory")?;
        fs::create_dir_all(parent)?;
        let lock = OpenOptions::new()
            .read(true)
            .write(true)
            .create(true)
            .truncate(false)
            .open(parent.join(format!(
                ".spindle-state-{}.lock",
                crate::artifacts::content_digest(path.as_os_str().as_encoded_bytes())
            )))?;
        lock.lock()?;
        let mut expected = self
            .state_publication
            .observed
            .lock()
            .expect("state publication lock");
        if let Some((observed_path, observed_hash)) = expected.as_ref()
            && observed_path == &path
        {
            let current = fs::read(&path)
                .with_context(|| format!("state {} changed since it was loaded", path.display()))?;
            anyhow::ensure!(
                &crate::artifacts::content_digest(&current) == observed_hash,
                "state {} changed since it was loaded; reopen it and retry",
                path.display()
            );
        }
        crate::artifacts::write_json_atomic(&path, &normalized)
            .with_context(|| format!("failed to write harness state {}", path.display()))?;
        *expected = Some((
            path,
            crate::artifacts::content_digest(&serde_json::to_vec_pretty(&normalized)?),
        ));
        Ok(())
    }

    /// Adopt only generations that this operation finished publishing.
    pub fn save_with_artifacts(
        &mut self,
        path: &Path,
        store: &crate::artifacts::ArtifactStore,
    ) -> Result<()> {
        self.adopt_artifact_generations(store);
        self.save(path)
    }

    pub fn adopt_artifact_generations(&mut self, store: &crate::artifacts::ArtifactStore) {
        let adopt = |pointer: &mut Option<String>| {
            if let Some(generation) = pointer
                .as_deref()
                .and_then(|path| store.published_path(path))
            {
                *pointer = Some(generation);
            }
        };
        for chapter in &mut self.chapters {
            adopt(&mut chapter.summary_artifact_path);
            for scene in &mut chapter.scenes {
                adopt(&mut scene.scene_artifact_path);
            }
        }
        for checkpoint in &mut self.checkpoint_history {
            adopt(&mut checkpoint.report_artifact_path);
        }
    }

    pub fn normalize(&mut self) {
        if self.artifacts_dir.trim().is_empty() {
            self.artifacts_dir = default_artifacts_dir();
        }
        self.chapters.sort_by_key(|chapter| chapter.chapter_number);
        for chapter in &mut self.chapters {
            chapter.scenes.sort_by_key(|scene| scene.scene_order);
            chapter.recompute_status();
        }
        self.checkpoint_history
            .sort_by_key(|checkpoint| (checkpoint.start_chapter, checkpoint.end_chapter));
    }

    pub fn completed_chapter_count(&self) -> usize {
        self.chapters
            .iter()
            .filter(|chapter| chapter.summary_saved)
            .count()
    }

    #[cfg(test)]
    pub fn chapter(&self, chapter_number: i32) -> Option<&ChapterState> {
        self.chapters
            .iter()
            .find(|chapter| chapter.chapter_number == chapter_number)
    }

    #[cfg(test)]
    pub fn chapter_mut(&mut self, chapter_number: i32) -> Option<&mut ChapterState> {
        self.chapters
            .iter_mut()
            .find(|chapter| chapter.chapter_number == chapter_number)
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct ChapterState {
    pub chapter_number: i32,
    pub planned: bool,
    pub synopsis: String,
    #[serde(default)]
    pub pov_character_id: Option<String>,
    pub status: ChapterStatus,
    #[serde(default)]
    pub scenes: Vec<SceneState>,
    #[serde(default)]
    pub summary_saved: bool,
    #[serde(default)]
    pub summary_artifact_path: Option<String>,
    /// Living-outline replan outcome for this chapter's post-summary pass (ADR
    /// 0003, evolution §3.5). `None` = not attempted (disabled run, or summary
    /// not yet saved); otherwise `staged` | `skipped` | `no_targets` |
    /// `no_summary` | `error`. A `Some(_)` value is what the scheduler treats as
    /// "replan done" so the pass runs at most once per chapter. Additive,
    /// serde-default.
    #[serde(default)]
    pub replan_status: Option<String>,
    /// Human-readable detail for the replan outcome (staged amendment count or
    /// the skip/no-targets reason). Never carries prose (evolution I8). Additive.
    #[serde(default)]
    pub replan_detail: Option<String>,
}

impl ChapterState {
    pub fn recompute_status(&mut self) {
        self.status = self.computed_status();
    }

    pub fn computed_status(&self) -> ChapterStatus {
        if self.summary_saved {
            ChapterStatus::Complete
        } else if self.scenes.iter().any(|scene| {
            scene.phase != ScenePhase::Pending || scene.replacement_for_revision.is_some()
        }) {
            ChapterStatus::InProgress
        } else {
            ChapterStatus::Pending
        }
    }
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum ChapterStatus {
    Pending,
    InProgress,
    Complete,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SceneState {
    pub scene_order: i32,
    #[serde(default)]
    pub character_ids: Vec<String>,
    pub location_id: String,
    pub content_rating: ContentRating,
    #[serde(default)]
    pub tone: Option<String>,
    #[serde(default)]
    pub source_path: Option<String>,
    pub phase: ScenePhase,
    #[serde(default)]
    pub scene_id: Option<String>,
    /// Manuscript revision retained while an explicit replacement is pending.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub replacement_for_revision: Option<i32>,
    #[serde(default)]
    pub scene_artifact_path: Option<String>,
    #[serde(default)]
    pub draft_diagnostics: Option<SceneDraftDiagnostics>,
    #[serde(default)]
    pub blocked_reason: Option<String>,
    #[serde(default)]
    pub research_required: Option<bool>,
    #[serde(default)]
    pub research_tags: Vec<String>,
    #[serde(default)]
    pub explicit_query: Option<String>,
    #[serde(default)]
    pub research_pack_empty: bool,
    #[serde(default)]
    pub research_tags_matched: bool,
    /// Outcome of this scene's canon-mining pass (evolution §3.1). `None` = not
    /// attempted; otherwise `"staged"` | `"skipped"` | `"model_output_rejected"`
    /// | `"error"`. A `Some(_)` value is what the scheduler treats as "mining
    /// done" so the pass runs at most once per scene. Additive, serde-default.
    #[serde(default)]
    pub mine_status: Option<String>,
    /// Human-readable detail for the mining outcome (staged delta count or the
    /// skip/error reason). Never carries prose (evolution I8). Additive.
    #[serde(default)]
    pub mine_detail: Option<String>,
    /// In-run verification outcome (evolution §3.2). `None` = verify not
    /// attempted; otherwise `"clean"` | `"findings"` | `"parked_findings"` |
    /// `"error"`. The scheduler reads this at `DraftSaved` to decide verify vs
    /// revise vs commit. Additive, serde-default.
    #[serde(default)]
    pub verify_status: Option<String>,
    /// Human-readable detail for the verify outcome (finding counts, the parked
    /// reason, or the error). Never carries prose (evolution I8). Additive.
    #[serde(default)]
    pub verify_detail: Option<String>,
    /// Bounded revision passes this scene has consumed (evolution §3.2). `0`
    /// until the scene enters the revise loop. Additive, serde-default.
    #[serde(default)]
    pub revise_attempts: i32,
    /// Deterministic digest of the last verify's warning-or-worse finding set
    /// (evolution §3.2 convergence guard). `None` until the first `findings`
    /// verify; a re-verify producing an identical fingerprint parks the scene
    /// instead of re-revising, so the loop never oscillates. Additive.
    #[serde(default)]
    pub last_finding_fingerprint: Option<String>,
    /// Transient revision directives block appended to the next draft prompt
    /// when this scene is re-dispatched by the in-run revise step (evolution
    /// §3.2). Set by `revise_scene` before the re-draft and cleared on a
    /// successful re-save; never persisted to the run tables (harness-state
    /// only). Ids-not-prose. Additive, serde-default.
    #[serde(default)]
    pub revision_directives: Option<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq, PartialOrd, Ord, Default)]
#[serde(rename_all = "snake_case")]
pub enum ScenePhase {
    #[default]
    Pending,
    DraftSaved,
    ChangesCommitted,
    BeatsAnnotated,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct CheckpointRecord {
    pub start_chapter: i32,
    pub end_chapter: i32,
    pub save_point_id: String,
    pub status: CheckpointStatus,
    #[serde(default)]
    pub report_artifact_path: Option<String>,
    /// Outcome of the in-process auto-checkpoint automation (evolution §3.3).
    /// `None` = manual policy or automation not yet run; otherwise `"approved"`
    /// (self-cleared under policy), `"blocked"` (findings held it
    /// pending_review), or `"manual"` (one or more sampled scenes fell back to
    /// manual review). Ids/enums only, never prose (I8). Additive, serde-default.
    #[serde(default)]
    pub auto_outcome: Option<String>,
    /// Scene ids whose sampled dual-persona review fell back to manual because
    /// the `review` route was not rating-cleared (evolution §3.3 I3). Empty when
    /// none. Ids only — the prose of those scenes was never dispatched. Additive.
    #[serde(default)]
    pub pending_manual_scene_ids: Vec<String>,
}

#[derive(Debug, Clone, Copy, Serialize, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "snake_case")]
pub enum CheckpointStatus {
    PendingReview,
    Reviewed,
}

#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct SceneDraftDiagnostics {
    #[serde(default)]
    pub pacing_warnings: Vec<String>,
    #[serde(default, deserialize_with = "deserialize_agency_warning_compat")]
    pub agency_warning: Option<AgencyWarning>,
    #[serde(default)]
    pub tone_deviation: bool,
    #[serde(default)]
    pub content_rating_valid: bool,
    #[serde(default)]
    pub content_rating_warnings: Vec<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_plan_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_plan: Option<spindle_core::models::AuthoringHandoffPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub handoff_draft_plan: Option<spindle_core::models::AuthoringDraftPlan>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub superseded_handoff_plan_revision: Option<i64>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_revision_handoff: Option<spindle_core::models::HostRevisionHandoff>,
    /// Exact manuscript after a host save awaiting publication.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_publishing_source_revision: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub host_draft_write_receipt: Option<spindle_core::models::HostDraftWriteReceipt>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub selected_draft_save: Option<spindle_core::models::SelectedDraftSave>,
}

pub fn load_seed(path: &Path) -> Result<HarnessSeed> {
    let raw = fs::read_to_string(path)
        .with_context(|| format!("failed to read harness seed {}", path.display()))?;
    let mut seed: HarnessSeed = serde_json::from_str(&raw)
        .with_context(|| format!("failed to parse harness seed {}", path.display()))?;
    seed.mining_policy = spindle_core::models::validate_mining_policy(
        seed.mining_policy.as_deref(),
    )
    .map_err(|rejected| {
        anyhow::anyhow!(
            "mining_policy in {} must be one of {:?}, got {:?}",
            path.display(),
            spindle_core::models::AUTHORING_MINING_POLICIES,
            rejected
        )
    })?;
    seed.max_revise_attempts = spindle_core::models::validate_max_revise_attempts(
        seed.max_revise_attempts,
    )
    .map_err(|rejected| {
        anyhow::anyhow!(
            "max_revise_attempts in {} must be between 0 and {}, got {}",
            path.display(),
            spindle_core::models::MAX_REVISE_ATTEMPTS_UPPER_BOUND,
            rejected
        )
    })?;
    seed.checkpoint_policy =
        spindle_core::models::validate_checkpoint_policy(seed.checkpoint_policy.as_deref())
            .map_err(|rejected| {
                anyhow::anyhow!(
                    "checkpoint_policy in {} must be one of {:?}, got {:?}",
                    path.display(),
                    spindle_core::models::AUTHORING_CHECKPOINT_POLICIES,
                    rejected
                )
            })?;
    seed.replan_policy = spindle_core::models::validate_replan_policy(
        seed.replan_policy.as_deref(),
    )
    .map_err(|rejected| {
        anyhow::anyhow!(
            "replan_policy in {} must be one of {:?}, got {:?}",
            path.display(),
            spindle_core::models::AUTHORING_REPLAN_POLICIES,
            rejected
        )
    })?;
    seed.resolve_editorial_settings()
        .map_err(|error| anyhow::anyhow!("{error} in {}", path.display()))?;
    Ok(seed)
}

fn state_publication_path(path: &Path) -> Result<PathBuf> {
    match path.canonicalize() {
        Ok(path) => Ok(path),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
            let path = std::path::absolute(path)?;
            let parent = path
                .parent()
                .context("state path has no parent directory")?;
            fs::create_dir_all(parent)?;
            Ok(parent
                .canonicalize()?
                .join(path.file_name().context("state path has no filename")?))
        }
        Err(error) => Err(error.into()),
    }
}

fn default_artifacts_dir() -> String {
    if let Ok(cwd) = std::env::current_dir() {
        for ancestor in cwd.ancestors() {
            if ancestor.join(".spindle").is_dir() {
                return "artifacts".to_string();
            }
        }
    }
    "spindle-harness-artifacts".to_string()
}

fn deserialize_agency_warning_compat<'de, D>(
    deserializer: D,
) -> Result<Option<AgencyWarning>, D::Error>
where
    D: Deserializer<'de>,
{
    #[derive(Deserialize)]
    #[serde(untagged)]
    enum AgencyWarningRepr {
        Typed(AgencyWarning),
        LegacyMessage(String),
        Null,
    }

    match AgencyWarningRepr::deserialize(deserializer)? {
        AgencyWarningRepr::Typed(warning) => Ok(Some(warning)),
        AgencyWarningRepr::LegacyMessage(message) => Ok(Some(AgencyWarning {
            kind: spindle_core::models::AgencyWarningKind::Passive,
            message,
            character_id: None,
            character_name: None,
            evidence: Vec::new(),
            suggestion: String::new(),
        })),
        AgencyWarningRepr::Null => Ok(None),
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::{SystemTime, UNIX_EPOCH};

    #[test]
    fn load_supports_legacy_string_agency_warning_shape() {
        let unique = SystemTime::now()
            .duration_since(UNIX_EPOCH)
            .expect("clock")
            .as_nanos();
        let path = std::env::temp_dir().join(format!(
            "spindle-harness-state-legacy-agency-warning-{}-{}.json",
            std::process::id(),
            unique
        ));

        let state_json = serde_json::json!({
            "project_id": "project:p1",
            "active_branch_id": "bible_branch:feature",
            "book_number": 1,
            "range": {
                "start_chapter": 1,
                "end_chapter": 1
            },
            "checkpoint_interval": 1,
            "last_checkpoint_end_chapter": 0,
            "artifacts_dir": "spindle-harness-artifacts",
            "editorial_directives": [],
            "chapters": [{
                "chapter_number": 1,
                "planned": true,
                "synopsis": "Legacy diagnostics fixture.",
                "status": "in_progress",
                "scenes": [{
                    "scene_order": 1,
                    "character_ids": [],
                    "location_id": "location:gate",
                    "content_rating": "teen",
                    "phase": "draft_saved",
                    "scene_id": "scene:s1",
                    "scene_artifact_path": "scenes/ch01-s01.json",
                    "draft_diagnostics": {
                        "pacing_warnings": [],
                        "agency_warning": "Legacy warning string payload",
                        "tone_deviation": false,
                        "content_rating_valid": true,
                        "content_rating_warnings": []
                    },
                    "blocked_reason": null
                }],
                "summary_saved": false,
                "summary_artifact_path": null
            }],
            "checkpoint_history": []
        });
        fs::write(
            &path,
            serde_json::to_string_pretty(&state_json).expect("serialize fixture"),
        )
        .expect("write fixture");

        let loaded = HarnessState::load(&path).expect("legacy fixture should deserialize");
        let warning = loaded.chapters[0].scenes[0]
            .draft_diagnostics
            .as_ref()
            .and_then(|diagnostics| diagnostics.agency_warning.as_ref())
            .expect("legacy warning should map into typed warning");
        assert_eq!(
            warning.kind,
            spindle_core::models::AgencyWarningKind::Passive
        );
        assert_eq!(warning.message, "Legacy warning string payload");
        assert_eq!(warning.character_id, None);
        assert!(warning.evidence.is_empty());

        let _ = fs::remove_file(&path);
    }

    #[test]
    fn from_seed_carries_and_canonicalizes_policy_fields() {
        let seed = HarnessSeed {
            project_id: "project:p1".to_string(),
            book_number: 1,
            range: ChapterRange {
                start_chapter: 1,
                end_chapter: 2,
            },
            checkpoint_interval: 2,
            editorial_directives: vec!["Continuity first".to_string()],
            mining_policy: Some("propose_all".to_string()),
            max_revise_attempts: Some(2),
            checkpoint_policy: Some("auto_advisory".to_string()),
            replan_policy: Some("propose_all".to_string()),
            draft_mode: None,
            editorial: None,
            editorial_controller_path: None,
            chapters: Vec::new(),
        };
        let state = HarnessState::from_seed(seed, "bible_branch:main".to_string());
        assert_eq!(state.mining_policy.as_deref(), Some("propose_all"));
        assert_eq!(state.max_revise_attempts, Some(2));
        assert_eq!(state.checkpoint_policy.as_deref(), Some("auto_advisory"));
        assert_eq!(state.replan_policy.as_deref(), Some("propose_all"));

        let default_seed = HarnessSeed {
            project_id: "project:p1".to_string(),
            book_number: 1,
            range: ChapterRange {
                start_chapter: 1,
                end_chapter: 1,
            },
            checkpoint_interval: 1,
            editorial_directives: Vec::new(),
            mining_policy: Some("disabled".to_string()),
            max_revise_attempts: Some(0),
            checkpoint_policy: Some("manual".to_string()),
            replan_policy: Some("disabled".to_string()),
            draft_mode: None,
            editorial: None,
            editorial_controller_path: None,
            chapters: Vec::new(),
        };
        let default_state = HarnessState::from_seed(default_seed, "bible_branch:main".to_string());
        assert_eq!(default_state.mining_policy, None);
        assert_eq!(default_state.max_revise_attempts, None);
        assert_eq!(default_state.checkpoint_policy, None);
        assert_eq!(default_state.replan_policy, None);
    }

    #[test]
    fn example_seed_file_loads_and_validates() {
        let example_path = Path::new(env!("CARGO_MANIFEST_DIR"))
            .parent()
            .and_then(Path::parent)
            .expect("workspace root")
            .join("docs/spindle-harness-seed.example.json");
        let seed = load_seed(&example_path).expect("example seed should parse and validate");
        assert_eq!(seed.mining_policy, None);
        assert_eq!(seed.max_revise_attempts, None);
        assert_eq!(seed.checkpoint_policy, None);
        assert_eq!(seed.replan_policy, None);
    }
}
