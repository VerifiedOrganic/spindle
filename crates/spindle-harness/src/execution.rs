use std::collections::BTreeSet;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};
use sha2::{Digest, Sha256};
use spindle_core::models::{
    ActiveThreadSummary, AnnotateSceneBeatsInput, CheckConsistencyInput, CommitSceneChangesInput,
    ConsistencyScopeInput, ContextFormat, ContinueGenerationInput, CreateSavePointInput,
    GetChapterBriefingInput, GetSceneContextInput, NarrativePromiseDueSummary,
    ResearchPackForSceneInput, SaveSceneDraftInput, SaveSummaryInput, TestAgentInput,
};

use crate::artifacts::{
    ArtifactStore, ChapterSummaryArtifact, CheckpointReportArtifact,
    GeneratedChapterSummaryPackage, GeneratedScenePackage, SceneGenerationArtifact,
};
use crate::mcp::{DraftRouteBinding, McpHarnessClient};
use crate::plan::NextAction;
use crate::state::{
    CheckpointRecord, CheckpointStatus, HarnessState, SceneDraftDiagnostics, ScenePhase,
};

const MAX_GENERATION_ROUNDS: usize = 8;
const CHAPTER_BRIEFING_RECENT_LIMIT: usize = 3;
const CHAPTER_BRIEFING_TOKEN_BUDGET: usize = 12_000;
const SCENE_CONTEXT_TOKEN_BUDGET: usize = 32_000;

/// Stable prompt template identifier for the harness host-embedded scene drafter prompt.
pub const HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID: &str = "harness.scene_draft_host";
/// Stable prompt template version for `HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID`.
pub const HARNESS_HOST_SCENE_DRAFT_PROMPT_VERSION: &str = "v1";

/// Stable prompt template identifier for the harness MCP-pull scene drafter prompt.
pub const HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID: &str = "harness.scene_draft_mcp_pull";
/// Stable prompt template version for `HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID`.
pub const HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_VERSION: &str = "v1";

/// Stable prompt template identifier for the harness chapter summary prompt.
pub const HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID: &str = "harness.chapter_summary";
/// Stable prompt template version for `HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID`.
pub const HARNESS_CHAPTER_SUMMARY_PROMPT_VERSION: &str = "v1";

/// Stable prompt template identifier for the harness decoupled plain-text scene drafter prompt.
pub const HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID: &str = "harness.scene_draft_decoupled";
/// Stable prompt template version for `HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID`.
pub const HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_VERSION: &str = "v1";

/// Stable prompt template identifier for the harness decoupled continuity extraction prompt.
pub const HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID: &str =
    "harness.scene_extract_decoupled";
/// Stable prompt template version for `HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID`.
pub const HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_VERSION: &str = "v1";

fn infer_authoring_run_id(state_path: &Path) -> Option<String> {
    let run_dir = state_path.parent()?;
    let runs_parent = run_dir.parent()?;
    if runs_parent.file_name()?.to_str()? == "authoring_runs" {
        run_dir.file_name()?.to_str().map(ToString::to_string)
    } else {
        None
    }
}

fn compute_prompt_packet_hash(prompt: &str) -> String {
    format!("{:x}", Sha256::digest(prompt.as_bytes()))
}

pub struct ExecutionResult {
    pub state: HarnessState,
    pub message: String,
}

pub async fn execute_one(
    state_path: &Path,
    mut state: HarnessState,
    client: &McpHarnessClient,
    next_action: NextAction,
) -> Result<ExecutionResult> {
    let artifact_store = ArtifactStore::new(resolve_artifacts_root(state_path, &state));

    let message = match next_action {
        NextAction::Blocked => anyhow::bail!("execution blocked"),
        NextAction::AwaitCheckpointReview {
            start_chapter,
            end_chapter,
            save_point_id,
        } => anyhow::bail!(
            "checkpoint {}-{} is awaiting human review (save point {})",
            start_chapter,
            end_chapter,
            save_point_id
        ),
        NextAction::AwaitResearch {
            chapter_number,
            scene_order,
            missing_tags,
            query,
            location,
        } => {
            let tags_str = if missing_tags.is_empty() {
                "none".to_string()
            } else {
                missing_tags.join(", ")
            };
            anyhow::bail!(
                "await_research: chapter {} scene {} needs research. \
                 Searched tags: [{}], query: \"{}\", location: \"{}\". \
                 Suggested action: use research tools (e.g. research_add_source, research_add_note, research_add_claim) to add relevant research, then resume.",
                chapter_number,
                scene_order,
                tags_str,
                query.as_deref().unwrap_or("none"),
                location.as_deref().unwrap_or("none")
            );
        }
        NextAction::RunCheckpoint {
            start_chapter,
            end_chapter,
        } => {
            run_checkpoint(
                state_path,
                &mut state,
                client,
                &artifact_store,
                start_chapter,
                end_chapter,
            )
            .await?
        }
        NextAction::DraftScene {
            chapter_number,
            scene_order,
        } => {
            draft_scene(
                state_path,
                &mut state,
                client,
                &artifact_store,
                chapter_number,
                scene_order,
            )
            .await?
        }
        NextAction::CommitSceneChanges {
            chapter_number,
            scene_order,
            ..
        } => {
            commit_scene_changes(
                state_path,
                &mut state,
                client,
                &artifact_store,
                chapter_number,
                scene_order,
            )
            .await?
        }
        NextAction::VerifyScene {
            chapter_number,
            scene_order,
        } => {
            // Box::pin: this arm's future contributes its full size to the
            // enclosing executor future even when never executed; un-boxed it
            // pushes the C1 integration test past the default macOS test stack
            // (same failure class as the MineScene / ratify dispatch arms).
            Box::pin(verify_scene(
                state_path,
                &mut state,
                client,
                chapter_number,
                scene_order,
            ))
            .await?
        }
        NextAction::ReviseScene {
            chapter_number,
            scene_order,
            attempt,
        } => {
            // Box::pin: see VerifyScene above — the revise arm re-dispatches the
            // full draft path, so its future is large; box it to keep the
            // enclosing executor future off the default test stack.
            Box::pin(revise_scene(
                state_path,
                &mut state,
                client,
                &artifact_store,
                chapter_number,
                scene_order,
                attempt,
            ))
            .await?
        }
        NextAction::MineScene {
            chapter_number,
            scene_order,
        } => {
            // Box::pin: this arm's future contributes its full size to the
            // enclosing executor future even when never executed; un-boxed it
            // pushes the C1 integration test past the default macOS test
            // stack (same failure class as the ratify dispatch arms).
            Box::pin(mine_scene(
                state_path,
                &mut state,
                client,
                chapter_number,
                scene_order,
            ))
            .await?
        }
        NextAction::AnnotateSceneBeats {
            chapter_number,
            scene_order,
            ..
        } => {
            annotate_scene_beats(
                state_path,
                &mut state,
                client,
                &artifact_store,
                chapter_number,
                scene_order,
            )
            .await?
        }
        NextAction::SaveChapterSummary { chapter_number } => {
            save_chapter_summary(
                state_path,
                &mut state,
                client,
                &artifact_store,
                chapter_number,
            )
            .await?
        }
        NextAction::ReplanChapter { chapter_number } => {
            // Box::pin: this arm's future contributes its full size to the
            // enclosing executor future even when never executed; un-boxed it
            // pushes the C1 integration test past the default macOS test stack
            // (same failure class as the MineScene / verify / revise arms).
            Box::pin(replan_chapter(
                state_path,
                &mut state,
                client,
                chapter_number,
            ))
            .await?
        }
        NextAction::Complete => "Harness range is complete.".to_string(),
    };

    Ok(ExecutionResult { state, message })
}

async fn draft_scene(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    chapter_number: i32,
    scene_order: i32,
) -> Result<String> {
    let (chapter_index, scene_index) =
        scene_indices(state, chapter_number, scene_order).context("scene not found in state")?;
    ensure_scene_artifact_path(state, state_path, chapter_index, scene_index)?;

    let chapter = state.chapters[chapter_index].clone();
    let scene = chapter.scenes[scene_index].clone();
    let artifact_path = scene
        .scene_artifact_path
        .clone()
        .context("scene artifact path missing after initialization")?;
    let draft_route = client
        .resolve_draft_route(Some(scene.content_rating.clone()))
        .await?;
    let mut artifact = load_or_create_scene_artifact(
        client,
        artifact_store,
        &draft_route,
        state,
        &chapter,
        &scene,
        &artifact_path,
    )
    .await?;

    if artifact.save_draft_output.is_none() {
        ensure_scene_package_ready(
            state_path,
            state,
            &draft_route,
            client,
            artifact_store,
            &scene,
            &mut artifact,
            &artifact_path,
        )
        .await?;
        let package = artifact
            .package
            .as_ref()
            .context("scene artifact missing generated package")?;
        let save_output = client
            .save_scene_draft(&SaveSceneDraftInput {
                authorship: spindle_core::models::DraftAuthorship::Assistant,
                project_id: state.project_id.clone(),
                book_number: state.book_number,
                chapter_number,
                chapter_id: None,
                scene_order,
                full_text: package.full_text.clone(),
                summary: package.summary.clone(),
                content_rating: scene.content_rating,
                tone: package.tone.clone().or(scene.tone.clone()),
                source_path: scene.source_path.clone(),
                // Persist the planned location so the next scene's pre-draft
                // temporal anchor can name where this scene ended. Empty → None
                // to avoid a dangling location reference.
                location_id: Some(scene.location_id.clone()).filter(|id| !id.is_empty()),
                generation_id: artifact.generation_id.clone(),
                research_source_ids: artifact.research_source_ids.clone(),
                research_note_ids: artifact.research_note_ids.clone(),
                research_claim_ids: artifact.research_claim_ids.clone(),
                research_query_pack_input: artifact.research_query_pack_input.clone(),
                research_context_hash: artifact.research_context_hash.clone(),
                // Automated drafting does not flag on-page reveals; the reveal
                // package is a host/interactive (authoring_save_scene_draft) flow.
                knowledge_learned: Vec::new(),
            })
            .await
            .with_context(|| {
                format!("failed to save draft for chapter {chapter_number} scene {scene_order}")
            })?;
        artifact.save_draft_output = Some(save_output.clone());
        artifact_store.save_json(&artifact_path, &artifact)?;
    }

    let save_output = artifact
        .save_draft_output
        .as_ref()
        .context("scene artifact missing save_scene_draft output")?;
    let live_scene = &mut state.chapters[chapter_index].scenes[scene_index];
    live_scene.scene_id = Some(save_output.scene_id.clone());
    live_scene.phase = ScenePhase::DraftSaved;
    live_scene.blocked_reason = None;
    live_scene.draft_diagnostics = Some(SceneDraftDiagnostics {
        pacing_warnings: save_output.pacing_warnings.clone(),
        agency_warning: save_output.agency_warning.clone(),
        tone_deviation: save_output.tone_deviation,
        content_rating_valid: save_output.content_rating_valid,
        content_rating_warnings: save_output.content_rating_warnings.clone(),
        handoff_plan_revision: None,
        superseded_handoff_plan_revision: None,
    });
    state.save(state_path)?;

    Ok(format!(
        "Saved draft for chapter {chapter_number} scene {scene_order} as {}",
        save_output.scene_id
    ))
}

async fn commit_scene_changes(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    chapter_number: i32,
    scene_order: i32,
) -> Result<String> {
    let (chapter_index, scene_index) =
        scene_indices(state, chapter_number, scene_order).context("scene not found in state")?;
    let scene = state.chapters[chapter_index].scenes[scene_index].clone();
    let scene_id = scene
        .scene_id
        .clone()
        .context("scene_id missing for commit_scene_changes")?;
    let artifact_path = scene.scene_artifact_path.clone();
    let mut artifact = artifact_path
        .as_ref()
        .map(|path| artifact_store.load_json::<SceneGenerationArtifact>(path))
        .transpose()?;
    let mut commit_output = artifact
        .as_ref()
        .and_then(|artifact| artifact.commit_output.clone());

    if commit_output.is_none() {
        let (character_states, canonical_facts, relationship_updates) = artifact
            .as_ref()
            .and_then(|artifact| artifact.package.as_ref())
            .map(|package| {
                (
                    package.character_states.clone(),
                    package.canonical_facts.clone(),
                    package.relationship_updates.clone(),
                )
            })
            .unwrap_or_default();
        let new_commit_output = client
            .commit_scene_changes(&CommitSceneChangesInput {
                project_id: state.project_id.clone(),
                scene_id: scene_id.clone(),
                character_states,
                canonical_facts,
                relationship_updates,
                accept_world_rule_risks: true,
                // Surface continuity findings on the commit output without halting
                // the unattended batch; the supervisor inspects them at checkpoints.
                accept_continuity_risks: false,
                continuity_gate: Some(spindle_core::models::CommitContinuityGate::WarnOnly),
            })
            .await
            .with_context(|| {
                format!("failed to commit scene changes for chapter {chapter_number} scene {scene_order}")
            })?;
        if let (Some(path), Some(artifact)) = (artifact_path.as_ref(), artifact.as_mut()) {
            artifact.commit_output = Some(new_commit_output.clone());
            artifact_store.save_json(path, artifact)?;
        }
        commit_output = Some(new_commit_output);
    }

    let commit_output = commit_output
        .as_ref()
        .context("scene artifact missing commit output")?;
    let live_scene = &mut state.chapters[chapter_index].scenes[scene_index];
    if commit_output_has_errors(commit_output) {
        let inspect_target = artifact_path
            .as_ref()
            .map(|path| artifact_store.root().join(path).display().to_string())
            .unwrap_or_else(|| scene_id.clone());
        let error_summary = commit_error_summary(commit_output);
        live_scene.blocked_reason = Some(format!(
            "commit_scene_changes applied partial results: {error_summary}. inspect {inspect_target} before continuing",
        ));
        state.save(state_path)?;
        anyhow::bail!(
            "commit_scene_changes reported per-item errors for chapter {} scene {}: {}",
            chapter_number,
            scene_order,
            error_summary
        );
    }

    live_scene.phase = ScenePhase::ChangesCommitted;
    live_scene.blocked_reason = None;
    state.save(state_path)?;
    Ok(format!(
        "Committed scene changes for chapter {chapter_number} scene {scene_order}"
    ))
}

async fn annotate_scene_beats(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    chapter_number: i32,
    scene_order: i32,
) -> Result<String> {
    let (chapter_index, scene_index) =
        scene_indices(state, chapter_number, scene_order).context("scene not found in state")?;
    let scene = state.chapters[chapter_index].scenes[scene_index].clone();
    let scene_id = scene
        .scene_id
        .clone()
        .context("scene_id missing for annotate_scene_beats")?;
    let artifact_path = scene.scene_artifact_path.clone();
    let mut artifact = artifact_path
        .as_ref()
        .map(|path| artifact_store.load_json::<SceneGenerationArtifact>(path))
        .transpose()?;
    let mut beat_annotation_output = artifact
        .as_ref()
        .and_then(|artifact| artifact.beat_annotation_output.clone());

    if beat_annotation_output.is_none() {
        let beats = artifact
            .as_ref()
            .and_then(|artifact| artifact.package.as_ref())
            .map(|package| package.beats.clone())
            .unwrap_or_default();
        let annotation_output = client
            .annotate_scene_beats(&AnnotateSceneBeatsInput {
                project_id: state.project_id.clone(),
                scene_id,
                beats,
                motif_ids: Vec::new(),
                theme_ids: Vec::new(),
                conflict_ids: Vec::new(),
                intensity: None,
            })
            .await
            .with_context(|| {
                format!("failed to annotate beats for chapter {chapter_number} scene {scene_order}")
            })?;
        if let (Some(path), Some(artifact)) = (artifact_path.as_ref(), artifact.as_mut()) {
            artifact.beat_annotation_output = Some(annotation_output.clone());
            artifact_store.save_json(path, artifact)?;
        }
        beat_annotation_output = Some(annotation_output);
    }
    beat_annotation_output.context("missing annotate_scene_beats output")?;

    let live_scene = &mut state.chapters[chapter_index].scenes[scene_index];
    live_scene.phase = ScenePhase::BeatsAnnotated;
    live_scene.blocked_reason = None;
    state.save(state_path)?;
    Ok(format!(
        "Annotated beats for chapter {chapter_number} scene {scene_order}"
    ))
}

/// Canon-mining step (evolution §3.1). Invokes `mine_scene_canon` for the
/// committed scene through the same MCP client the commit/annotate steps use,
/// then records the outcome on the scene's `mine_status`/`mine_detail` and
/// advances the run regardless of outcome.
///
/// Mining never blocks a run (evolution I8): a `staged`, `skipped`,
/// `model_output_rejected`, OR a transport-level tool error all set a
/// `Some(_)` mine_status and let the loop proceed to beats. Honesty lives in
/// the recorded status/detail and the run-status render, not in blocking — a
/// blocked mine would strand an otherwise complete scene. The detail carries a
/// staged count or the skip/error reason and never carries prose.
async fn mine_scene(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    chapter_number: i32,
    scene_order: i32,
) -> Result<String> {
    let (chapter_index, scene_index) =
        scene_indices(state, chapter_number, scene_order).context("scene not found in state")?;
    let scene_id = state.chapters[chapter_index].scenes[scene_index]
        .scene_id
        .clone()
        .context("scene_id missing for mine_scene")?;

    let (status, detail) = match client
        .mine_scene_canon(&spindle_core::models::MineSceneCanonInput {
            project_id: state.project_id.clone(),
            scene_id: scene_id.clone(),
        })
        .await
    {
        Ok(output) => {
            let detail = match output.status.as_str() {
                "staged" => format!("staged {} delta(s)", output.staged.len()),
                _ => output
                    .skip_reason
                    .clone()
                    .unwrap_or_else(|| output.status.clone()),
            };
            (output.status, detail)
        }
        Err(error) => {
            // Transport-level tool error: record an honest `error` status and
            // advance anyway (mining never blocks the run — evolution I8).
            tracing::warn!(
                "mine_scene_canon for scene {scene_id} failed at transport; \
                 recording error and advancing: {error:#}"
            );
            (
                "error".to_string(),
                format!("mine transport error: {error}"),
            )
        }
    };

    let live_scene = &mut state.chapters[chapter_index].scenes[scene_index];
    live_scene.mine_status = Some(status.clone());
    live_scene.mine_detail = Some(detail.clone());
    state.save(state_path)?;
    Ok(format!(
        "Mined canon for chapter {chapter_number} scene {scene_order} ({status}: {detail})"
    ))
}

/// Opt-in living-outline replan step (ADR 0003, evolution §3.5). Runs the
/// `replan_chapter` differ against the just-summarized chapter, comparing its
/// realized reality to the not-yet-drafted future chapters' plans and staging
/// amendment proposals for operator ratification (never auto-applied — ADR D5).
/// Records the outcome on the chapter's `replan_status`/`replan_detail` and
/// advances the run regardless of outcome.
///
/// Replan never blocks a run (evolution I8, mirroring mining): a transport-level
/// error records an honest `error` status and proceeds. Outcomes:
/// - `staged` — amendments persisted; detail carries the count.
/// - `skipped` / `no_targets` / `no_summary` — detail carries the reason.
/// - `error` — a transport failure; detail carries the error (prose-free).
async fn replan_chapter(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    chapter_number: i32,
) -> Result<String> {
    let chapter_index =
        chapter_index(state, chapter_number).context("chapter not found in state")?;

    let (status, detail) = match client
        .replan_chapter(&spindle_core::models::ReplanChapterInput {
            project_id: state.project_id.clone(),
            book_number: state.book_number,
            source_chapter: chapter_number,
        })
        .await
    {
        Ok(output) => {
            let detail = match output.status.as_str() {
                "staged" => format!("staged {} amendment(s)", output.staged.len()),
                _ => output
                    .skip_reason
                    .clone()
                    .unwrap_or_else(|| output.status.clone()),
            };
            (output.status, detail)
        }
        Err(error) => {
            // Transport-level tool error: record an honest `error` status and
            // advance anyway (replan never blocks the run — evolution I8).
            tracing::warn!(
                "replan_chapter for chapter {chapter_number} failed at transport; \
                 recording error and advancing: {error:#}"
            );
            (
                "error".to_string(),
                format!("replan transport error: {error}"),
            )
        }
    };

    let live_chapter = &mut state.chapters[chapter_index];
    live_chapter.replan_status = Some(status.clone());
    live_chapter.replan_detail = Some(detail.clone());
    state.save(state_path)?;
    Ok(format!(
        "Replanned future plans after chapter {chapter_number} ({status}: {detail})"
    ))
}

/// Maximum number of rendered `## Revision directives` lines carried into a
/// revision brief (evolution §3.2). Beyond this the block is truncated with an
/// explicit tail line, so the brief carries findings-not-prose and stays small.
const MAX_REVISION_DIRECTIVE_LINES: usize = 12;

/// The severity floor at or above which a verification finding drives a revision
/// (evolution §3.2: findings ≥ `warning`). `info` findings never trigger a
/// revise pass.
fn finding_is_actionable(severity: &str) -> bool {
    matches!(severity, "warning" | "error")
}

/// Residual hard-shelf line for verify detail (re-lint surface). Soft never
/// appears here because `anti_slop` findings are hard-only.
fn residual_anti_slop_detail(findings: &[(String, String)]) -> String {
    let residuals: Vec<&str> = findings
        .iter()
        .filter(|(check_type, _)| check_type == spindle_core::style::antislop::ANTI_SLOP_CHECK)
        .map(|(_, message)| message.as_str())
        .collect();
    if residuals.is_empty() {
        "anti_slop residuals: none".to_string()
    } else {
        format!("anti_slop residuals: {}", residuals.join(" | "))
    }
}

/// Run the scene-scoped deterministic check subset for one scene and return its
/// actionable (severity ≥ warning) findings as `(check_type, message)` pairs,
/// deterministically ordered.
///
/// The scope is pinned to exactly this scene (single-chapter range +
/// `scene_order`), so every finding the check returns is already attributed to
/// the scene — the same narrowing the scene-scoped verifier honors. `checks` is
/// the `SCENE_VERIFY_CHECKS` subset and `deep_check` is false, so this issues
/// **zero** model calls; it is a pure deterministic pass.
async fn scene_verify_findings(
    client: &McpHarnessClient,
    project_id: &str,
    book_number: i32,
    chapter_number: i32,
    scene_order: i32,
) -> Result<Vec<(String, String)>> {
    let scope = ConsistencyScopeInput {
        scene_order: Some(scene_order),
        ..ConsistencyScopeInput::chapter_range(
            book_number,
            chapter_number,
            book_number,
            chapter_number,
        )
    };
    let output = client
        .check_consistency(&CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: project_id.to_string(),
            scope,
            checks: spindle_core::models::SCENE_VERIFY_CHECKS
                .iter()
                .map(|s| s.to_string())
                .collect(),
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
            budget_tokens: None,
        })
        .await?;

    let mut findings: Vec<(String, String)> = output
        .issues
        .into_iter()
        .filter(|issue| finding_is_actionable(&issue.severity))
        .map(|issue| (issue.check_type, issue.message))
        .collect();
    findings.sort();
    findings.dedup();
    Ok(findings)
}

/// Deterministic fingerprint of a warning-or-worse finding set (evolution §3.2
/// convergence guard).
///
/// The key is the sorted, de-duplicated set of `"{check_type}:{message}"` lines
/// joined by newlines and SHA-256'd to hex. Sorting makes the digest independent
/// of finding order; keying on `check_type` **and** the full message means an
/// identical finding (same check flagging the same scene id / same drifted
/// value — the messages embed those stable ids) across two verify rounds yields
/// an identical fingerprint, while any change to the finding set changes it. A
/// re-verify whose fingerprint matches the prior one is what parks a scene
/// instead of re-revising the same findings. An empty set never reaches here
/// (no findings ⇒ `clean`).
fn finding_fingerprint(findings: &[(String, String)]) -> String {
    let mut keys: Vec<String> = findings
        .iter()
        .map(|(check_type, message)| format!("{check_type}:{message}"))
        .collect();
    keys.sort();
    keys.dedup();
    let mut hasher = Sha256::new();
    hasher.update(keys.join("\n").as_bytes());
    format!("{:x}", hasher.finalize())
}

/// Render a bounded `## Revision directives` block from the actionable findings.
/// Ids-not-prose: each line is the finding's `check_type` plus its own message
/// (which itself names scene ids / drifted values, not scene prose), capped at
/// `MAX_REVISION_DIRECTIVE_LINES` with an explicit truncation tail.
fn render_revision_directives(findings: &[(String, String)], decoupled_prose: bool) -> String {
    let mut block = String::from(if decoupled_prose {
        "## Revision directives\n\
         The previous draft tripped these scene-scoped checks. Revise the scene to \
         resolve each finding, then return ONLY raw UTF-8 scene prose (no JSON, no \
         markdown fences, no commentary):\n"
    } else {
        "## Revision directives\n\
         The previous draft tripped these scene-scoped checks. Revise the scene to \
         resolve each finding, then return the same strict JSON package:\n"
    });
    if findings
        .iter()
        .any(|(check_type, _)| check_type == spindle_core::style::antislop::ANTI_SLOP_CHECK)
    {
        block.push('\n');
        block.push_str(spindle_core::style::antislop::rewrite_from_beats_contract());
        block.push('\n');
        block.push_str(
            "Re-lint after the rewrite. Surface leftover hard shelf IDs; do not drop residuals.\n",
        );
    }
    for (check_type, message) in findings.iter().take(MAX_REVISION_DIRECTIVE_LINES) {
        block.push_str(&format!("- [{check_type}] {message}\n"));
    }
    if findings.len() > MAX_REVISION_DIRECTIVE_LINES {
        block.push_str(&format!(
            "- (+{} more finding(s) omitted; resolve the categories above)\n",
            findings.len() - MAX_REVISION_DIRECTIVE_LINES
        ));
    }
    block
}

/// In-run verification step (evolution §3.2). Runs the deterministic
/// scene-scoped check subset for a just-saved draft and records the outcome on
/// the scene's `verify_status`/`verify_detail`/`last_finding_fingerprint`,
/// advancing the run regardless of outcome.
///
/// Verify never blocks a run (evolution I8, mirroring mining): a transport-level
/// error records an honest `error` status and proceeds. Outcomes:
/// - no actionable findings → `clean`; the loop proceeds to commit.
/// - findings, budget remaining, fingerprint changed → `findings`; the
///   scheduler will schedule a `ReviseScene`.
/// - findings, budget remaining, fingerprint UNCHANGED from the prior round →
///   `parked_findings` ("unchanged after revision"): the convergence guard, so
///   the same findings are never re-revised.
/// - findings, budget exhausted → `parked_findings` with counts.
async fn verify_scene(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    chapter_number: i32,
    scene_order: i32,
) -> Result<String> {
    let (chapter_index, scene_index) =
        scene_indices(state, chapter_number, scene_order).context("scene not found in state")?;
    let book_number = state.book_number;
    let max = state.max_revise_attempts.unwrap_or(0);
    let revise_attempts = state.chapters[chapter_index].scenes[scene_index].revise_attempts;
    let prior_fingerprint = state.chapters[chapter_index].scenes[scene_index]
        .last_finding_fingerprint
        .clone();

    let (status, detail, fingerprint) = match scene_verify_findings(
        client,
        &state.project_id,
        book_number,
        chapter_number,
        scene_order,
    )
    .await
    {
        Ok(findings) if findings.is_empty() => (
            "clean".to_string(),
            "0 finding(s) at or above warning".to_string(),
            None,
        ),
        Ok(findings) => {
            let fingerprint = finding_fingerprint(&findings);
            let count = findings.len();
            if prior_fingerprint.as_deref() == Some(fingerprint.as_str()) {
                // Convergence guard: the revision did not change the finding set,
                // so parking beats another identical revision pass.
                (
                    "parked_findings".to_string(),
                    format!(
                        "unchanged after revision; {}",
                        residual_anti_slop_detail(&findings)
                    ),
                    Some(fingerprint),
                )
            } else if revise_attempts >= max {
                // Budget spent on this finding set: park with counts.
                (
                    "parked_findings".to_string(),
                    format!(
                        "{count} finding(s) parked after {revise_attempts} revision(s); {}",
                        residual_anti_slop_detail(&findings)
                    ),
                    Some(fingerprint),
                )
            } else {
                (
                    "findings".to_string(),
                    format!(
                        "{count} finding(s) at or above warning; {}",
                        residual_anti_slop_detail(&findings)
                    ),
                    Some(fingerprint),
                )
            }
        }
        Err(error) => {
            // Transport-level tool error: record an honest `error` status and
            // advance anyway (verify never blocks the run — evolution I8).
            tracing::warn!(
                "check_consistency for chapter {chapter_number} scene {scene_order} failed at \
                 transport; recording error and advancing: {error:#}"
            );
            (
                "error".to_string(),
                format!("verify transport error: {error}"),
                None,
            )
        }
    };

    let live_scene = &mut state.chapters[chapter_index].scenes[scene_index];
    live_scene.verify_status = Some(status.clone());
    live_scene.verify_detail = Some(detail.clone());
    if let Some(fingerprint) = fingerprint {
        live_scene.last_finding_fingerprint = Some(fingerprint);
    }
    state.save(state_path)?;
    Ok(format!(
        "Verified chapter {chapter_number} scene {scene_order} ({status}: {detail})"
    ))
}

fn should_preserve_revised_prose_artifact(
    existing: &SceneGenerationArtifact,
    directives: &str,
) -> bool {
    existing.draft_mode.as_deref() == Some("decoupled_prose")
        && existing.plain_text_prose.is_some()
        && existing.package.is_none()
        && existing.save_draft_output.is_none()
        && existing.prompt.contains(directives)
}

/// In-run revision step (evolution §3.2), agent mode. Re-dispatches the scene
/// through the SAME draft route it originally used, appending a bounded
/// `## Revision directives` block rendered from the current actionable findings.
/// On a successful re-save the scene's `revise_attempts` increments and its
/// `verify_status` resets to `None` so the scheduler re-runs `VerifyScene`.
///
/// The chokepoint is inherited: `draft_scene` resolves the draft route at the
/// scene's rating exactly as the first draft did, so the explicit-offload
/// guarantee holds with zero new configuration (evolution I3).
async fn revise_scene(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    chapter_number: i32,
    scene_order: i32,
    attempt: i32,
) -> Result<String> {
    let (chapter_index, scene_index) =
        scene_indices(state, chapter_number, scene_order).context("scene not found in state")?;
    let book_number = state.book_number;

    // Re-run the deterministic scene check to render the current directives.
    // The check is deterministic and prose-free, so this is a stable re-read of
    // exactly the findings the prior verify saw.
    let findings = scene_verify_findings(
        client,
        &state.project_id,
        book_number,
        chapter_number,
        scene_order,
    )
    .await
    .unwrap_or_default();
    let directives = render_revision_directives(&findings, state.uses_decoupled_prose());

    // Reset the scene artifact so the draft path rebuilds the prompt with the
    // appended revision directives, EXCEPT when a previous decoupled-prose
    // attempt already produced complete revised Pass-1 prose for these exact
    // directives and only Pass-2 extraction failed before saving a draft.
    if let Some(artifact_rel) = state.chapters[chapter_index].scenes[scene_index]
        .scene_artifact_path
        .clone()
    {
        let preserve_revised = artifact_store
            .load_json::<SceneGenerationArtifact>(&artifact_rel)
            .ok()
            .is_some_and(|existing| should_preserve_revised_prose_artifact(&existing, &directives));
        if !preserve_revised {
            let full = artifact_store.root().join(&artifact_rel);
            let _ = std::fs::remove_file(&full);
        }
    }
    // Keep phase/directives updates in memory until `draft_scene` succeeds so a
    // failed Pass-2 extraction leaves persisted state at `DraftSaved` +
    // `verify_status = "findings"` rather than stranding the scene at `Pending`.
    {
        let live_scene = &mut state.chapters[chapter_index].scenes[scene_index];
        live_scene.phase = ScenePhase::Pending;
        live_scene.revision_directives = Some(directives);
    }

    // Re-dispatch through the same draft route/rating (chokepoint inherited).
    draft_scene(
        state_path,
        state,
        client,
        artifact_store,
        chapter_number,
        scene_order,
    )
    .await?;

    // Successful re-save: increment the attempt count, clear the directives, and
    // reset verify_status so the scheduler re-verifies the revised draft.
    let live_scene = &mut state.chapters[chapter_index].scenes[scene_index];
    live_scene.revise_attempts += 1;
    live_scene.verify_status = None;
    live_scene.verify_detail = None;
    live_scene.revision_directives = None;
    state.save(state_path)?;
    Ok(format!(
        "Revised chapter {chapter_number} scene {scene_order} (attempt {attempt})"
    ))
}

fn content_rating_rank(rating: &spindle_core::models::ContentRating) -> u8 {
    match rating {
        spindle_core::models::ContentRating::Explicit => 3,
        spindle_core::models::ContentRating::Mature => 2,
        spindle_core::models::ContentRating::Teen => 1,
        spindle_core::models::ContentRating::General => 0,
    }
}

pub fn max_chapter_content_rating(
    chapter: &crate::state::ChapterState,
) -> Option<spindle_core::models::ContentRating> {
    chapter
        .scenes
        .iter()
        .max_by_key(|scene| content_rating_rank(&scene.content_rating))
        .map(|scene| scene.content_rating.clone())
}

fn is_summary_rating_clearance_error(error: &anyhow::Error) -> bool {
    let text = format!("{error:#}").to_ascii_lowercase();
    text.contains("not cleared for rating") || text.contains("no model route resolves for `draft`")
}

fn dedup_preserve_order(items: Vec<String>) -> Vec<String> {
    let mut seen = BTreeSet::new();
    let mut deduped = Vec::new();
    for item in items {
        let normalized = item.trim().to_string();
        if normalized.is_empty() || !seen.insert(normalized.clone()) {
            continue;
        }
        deduped.push(normalized);
    }
    deduped
}

fn synthesize_deterministic_summary_package(
    artifact_store: &ArtifactStore,
    chapter: &crate::state::ChapterState,
) -> Result<GeneratedChapterSummaryPackage> {
    let mut scene_summaries = Vec::new();
    let mut key_events = Vec::new();
    let mut character_changes = Vec::new();
    let mut relationship_shifts = Vec::new();
    let mut arc_advances = Vec::new();
    let mut promise_events = Vec::new();

    for scene in &chapter.scenes {
        let scene_prefix = format!("Scene {}", scene.scene_order);
        let loaded_package = scene
            .scene_artifact_path
            .as_ref()
            .and_then(|path| {
                artifact_store
                    .load_json::<SceneGenerationArtifact>(path)
                    .ok()
            })
            .and_then(|artifact| artifact.package);

        if let Some(package) = loaded_package {
            if !package.summary.trim().is_empty() {
                scene_summaries.push(format!("{scene_prefix}: {}", package.summary.trim()));
            }
            for beat in &package.beats {
                if !beat.summary.trim().is_empty() {
                    let beat_label = beat.beat_type.trim();
                    let entry = if beat_label.is_empty() {
                        format!("{scene_prefix}: {}", beat.summary.trim())
                    } else {
                        format!("{scene_prefix} [{beat_label}]: {}", beat.summary.trim())
                    };
                    if beat_label.eq_ignore_ascii_case("promise")
                        || beat_label.eq_ignore_ascii_case("narrative_promise")
                    {
                        promise_events.push(entry.clone());
                    }
                    key_events.push(entry);
                }
            }
            for fact in &package.canonical_facts {
                let value = fact
                    .value
                    .as_deref()
                    .or(fact.value_text.as_deref())
                    .map(str::trim)
                    .filter(|value| !value.is_empty())
                    .map(ToString::to_string)
                    .or_else(|| {
                        fact.value_json
                            .as_ref()
                            .map(ToString::to_string)
                            .filter(|value| !value.is_empty())
                    });
                let label = fact
                    .key
                    .as_deref()
                    .or(fact.predicate.as_deref())
                    .unwrap_or("canonical fact")
                    .trim();
                if let Some(value) = value {
                    key_events.push(format!("{scene_prefix}: {label} = {value}"));
                }
            }
            for state_change in &package.character_states {
                if let Some(summary) = state_change.changes.source_summary.as_deref()
                    && !summary.trim().is_empty()
                {
                    character_changes.push(format!(
                        "{scene_prefix}: {} - {}",
                        state_change.character_id,
                        summary.trim()
                    ));
                }
            }
            for relationship in &package.relationship_updates {
                relationship_shifts.push(format!(
                    "{scene_prefix}: {} <-> {} trust {:+}, tension {:+}: {}",
                    relationship.character_a_id,
                    relationship.character_b_id,
                    relationship.trust_delta,
                    relationship.tension_delta,
                    relationship.reason.trim()
                ));
            }
            for note in &package.continuity_notes {
                if !note.trim().is_empty() {
                    arc_advances.push(format!("{scene_prefix}: {}", note.trim()));
                }
            }
        }
    }

    if key_events.is_empty() {
        key_events = scene_summaries.clone();
    }
    let summary = if scene_summaries.is_empty() {
        chapter.synopsis.clone()
    } else {
        format!("{} {}", chapter.synopsis.trim(), scene_summaries.join(" "))
            .trim()
            .to_string()
    };

    Ok(GeneratedChapterSummaryPackage {
        summary,
        key_events: dedup_preserve_order(key_events),
        character_changes: dedup_preserve_order(character_changes),
        relationship_shifts: dedup_preserve_order(relationship_shifts),
        arc_advances: dedup_preserve_order(arc_advances),
        promise_events: dedup_preserve_order(promise_events),
    })
}

async fn save_chapter_summary(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    chapter_number: i32,
) -> Result<String> {
    let chapter_index =
        chapter_index(state, chapter_number).context("chapter not found in state")?;
    ensure_summary_artifact_path(state, state_path, chapter_index)?;

    let chapter = state.chapters[chapter_index].clone();
    let artifact_path = chapter
        .summary_artifact_path
        .clone()
        .context("summary artifact path missing after initialization")?;
    let chapter_rating = max_chapter_content_rating(&chapter);
    let chapter_rating_str = chapter_rating
        .as_ref()
        .map(|rating| rating.as_str().to_string());

    let mut skip_reason: Option<String> = None;
    let mut artifact = match client.resolve_draft_route(chapter_rating.clone()).await {
        Ok(draft_route) => {
            load_or_create_summary_artifact(
                client,
                artifact_store,
                &draft_route,
                state,
                &chapter,
                &artifact_path,
            )
            .await?
        }
        Err(error) if is_summary_rating_clearance_error(&error) => {
            let reason = format!("chapter summary model call SKIPPED: {error}");
            skip_reason = Some(reason.clone());
            let mut skipped_artifact = artifact_store
                .load_json::<ChapterSummaryArtifact>(&artifact_path)
                .unwrap_or_else(|_| {
                    ChapterSummaryArtifact::new(
                        chapter_number,
                        "draft".to_string(),
                        "rating-clearance-skip".to_string(),
                        reason.clone(),
                    )
                    .with_rating(chapter_rating_str.clone())
                });
            skipped_artifact.rating = chapter_rating_str.clone();
            skipped_artifact.adapter_kind = Some("skipped".to_string());
            skipped_artifact.model_name = Some("rating-clearance-skip".to_string());
            skipped_artifact.truncated = false;
            skipped_artifact.last_parse_error = Some(reason);
            skipped_artifact.package = Some(synthesize_deterministic_summary_package(
                artifact_store,
                &chapter,
            )?);
            artifact_store.save_json(&artifact_path, &skipped_artifact)?;
            skipped_artifact
        }
        Err(error) => return Err(error),
    };

    // Stale-artifact guard (defect item 2, CLI mirror of the MCP executor): a
    // prior save_summary_output is idempotency proof only while the
    // chapter_summary row it references still exists on the branch. An artifact
    // left by an earlier pass over a since-deleted row would otherwise mark the
    // step done without persisting anything and silently reuse old summary
    // content. Clear it and regenerate from the current scene packages.
    if let Some(output) = artifact.save_summary_output.clone() {
        let row_exists = client
            .chapter_summary_row_exists(
                &state.project_id,
                state.book_number,
                chapter_number,
                &output.chapter_summary_id,
            )
            .await?;
        if !row_exists {
            artifact.clear_generation();
            artifact.save_summary_output = None;
            artifact.last_parse_error = None;
            if skip_reason.is_some() {
                artifact.adapter_kind = Some("skipped".to_string());
                artifact.model_name = Some("rating-clearance-skip".to_string());
                artifact.truncated = false;
                artifact.package = Some(synthesize_deterministic_summary_package(
                    artifact_store,
                    &chapter,
                )?);
            }
            artifact_store.save_json(&artifact_path, &artifact)?;
        }
    }

    if artifact.save_summary_output.is_none() {
        if let Err(error) = ensure_summary_package_ready(
            state_path,
            state,
            client,
            artifact_store,
            &mut artifact,
            &artifact_path,
        )
        .await
        {
            if is_summary_rating_clearance_error(&error) {
                let reason = format!("chapter summary model call SKIPPED: {error}");
                skip_reason = Some(reason.clone());
                artifact.adapter_kind = Some("skipped".to_string());
                artifact.model_name = Some("rating-clearance-skip".to_string());
                artifact.truncated = false;
                artifact.last_parse_error = Some(reason);
                artifact.package = Some(synthesize_deterministic_summary_package(
                    artifact_store,
                    &chapter,
                )?);
                artifact_store.save_json(&artifact_path, &artifact)?;
            } else {
                return Err(error);
            }
        }
        let package = artifact
            .package
            .as_ref()
            .context("summary artifact missing generated package")?;
        let save_output = client
            .save_summary(&SaveSummaryInput {
                project_id: state.project_id.clone(),
                book_number: state.book_number,
                chapter_number,
                entity_type: None,
                entity_id: None,
                summary: package.summary.clone(),
                key_events: package.key_events.clone(),
                character_changes: package.character_changes.clone(),
                relationship_shifts: package.relationship_shifts.clone(),
                arc_advances: package.arc_advances.clone(),
                promise_events: package.promise_events.clone(),
            })
            .await
            .with_context(|| format!("failed to save summary for chapter {chapter_number}"))?;
        artifact.save_summary_output = Some(save_output);
        artifact_store.save_json(&artifact_path, &artifact)?;
    }

    state.chapters[chapter_index].summary_saved = true;
    state.save(state_path)?;
    if let Some(reason) = skip_reason {
        Ok(format!(
            "Skipped model chapter summary for chapter {chapter_number} ({reason}); saved deterministic summary"
        ))
    } else {
        Ok(format!(
            "Saved chapter summary for chapter {chapter_number}"
        ))
    }
}

async fn run_checkpoint(
    state_path: &Path,
    state: &mut HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    start_chapter: i32,
    end_chapter: i32,
) -> Result<String> {
    let consistency = client
        .check_consistency(&CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: state.project_id.clone(),
            scope: ConsistencyScopeInput::chapter_range(
                state.book_number,
                start_chapter,
                state.book_number,
                end_chapter,
            ),
            checks: Vec::new(),
            severity_filter: vec![],
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: vec![],
            format: None,
            budget_tokens: None,
        })
        .await
        .with_context(|| {
            format!("failed to run consistency check for chapters {start_chapter}-{end_chapter}")
        })?;

    let sampled_scene_ids = sample_checkpoint_scene_ids(state, start_chapter, end_chapter)?;

    let pacing_overview = client
        .read_json_resource::<serde_json::Value>(format!(
            "bible://projects/{}/pacing/overview",
            state.project_id
        ))
        .await?;
    let chapter_summaries = client
        .read_json_resource::<serde_json::Value>(format!(
            "bible://projects/{}/chapter-summaries",
            state.project_id
        ))
        .await?;
    let narrative_promises = client
        .read_json_resource::<serde_json::Value>(format!(
            "bible://projects/{}/narrative-promises",
            state.project_id
        ))
        .await?;

    let report_path = ArtifactStore::checkpoint_relative_path(start_chapter, end_chapter);
    let save_point = client
        .create_save_point(&CreateSavePointInput {
            project_id: state.project_id.clone(),
            name: format!(
                "checkpoint-b{}-ch{}-{}",
                state.book_number, start_chapter, end_chapter
            ),
            description: Some(format!(
                "Before editorial decision for book {} chapters {}-{}",
                state.book_number, start_chapter, end_chapter
            )),
        })
        .await
        .with_context(|| {
            format!("failed to create save point for checkpoint {start_chapter}-{end_chapter}")
        })?;

    state.checkpoint_history.push(CheckpointRecord {
        start_chapter,
        end_chapter,
        save_point_id: save_point.save_point_id.clone(),
        status: CheckpointStatus::PendingReview,
        report_artifact_path: Some(report_path.clone()),
        auto_outcome: None,
        pending_manual_scene_ids: Vec::new(),
    });
    state.last_checkpoint_end_chapter = end_chapter;
    state.save(state_path)?;

    let sampled_review_instruction = format!(
        "Run dual-persona review for sampled scenes [{}], inspect this checkpoint report, \
         revise any fixable local craft/continuity/system-UI findings before approval, \
         then call authoring_review_checkpoint with operator directives. Do not ask \
         'revise or approve?' unless the finding requires an operator plot, canon, \
         content-boundary, relationship-direction, or author-intent decision.",
        sampled_scene_ids.join(", ")
    );
    let deep_consistency_instruction = format!(
        "Run check_consistency for project {} over book {} chapters {}-{} with deep_check=true, \
         then call authoring_record_checkpoint_audit with the returned consistency payload.",
        state.project_id, state.book_number, start_chapter, end_chapter
    );

    artifact_store.save_json(
        &report_path,
        &CheckpointReportArtifact {
            version: 1,
            start_chapter,
            end_chapter,
            save_point: save_point.clone(),
            consistency: serde_json::to_value(consistency)?,
            deep_consistency: None,
            deep_consistency_status: "pending_deep_consistency".to_string(),
            deep_consistency_instruction: deep_consistency_instruction.clone(),
            sampled_reviews: Vec::new(),
            sampled_review_status: "pending_dual_persona_review".to_string(),
            sampled_review_instruction: sampled_review_instruction.clone(),
            pacing_overview,
            chapter_summaries,
            narrative_promises,
            sampled_scene_ids,
            // Reader-sim runs later, inside the auto-checkpoint automation
            // (evolution §3.6). The report is created with no section; the
            // automation adds it after the sampled reviews and before the
            // verdict. A manual-policy run never populates it.
            reader_sim: None,
        },
    )?;

    Ok(format!(
        "Created checkpoint for chapters {start_chapter}-{end_chapter}; awaiting deep consistency and sampled dual-persona review ({}) before operator checkpoint review. {} {}",
        save_point.save_point_id, deep_consistency_instruction, sampled_review_instruction
    ))
}

async fn load_or_create_scene_artifact(
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    draft_route: &DraftRouteBinding,
    state: &HarnessState,
    chapter: &crate::state::ChapterState,
    scene: &crate::state::SceneState,
    artifact_path: &str,
) -> Result<SceneGenerationArtifact> {
    let full_path = artifact_store.root().join(artifact_path);
    if full_path.exists() {
        let artifact: SceneGenerationArtifact = artifact_store.load_json(artifact_path)?;
        validate_scene_artifact_identity(&artifact, chapter.chapter_number, scene.scene_order)?;
        return Ok(artifact);
    }

    let briefing = client
        .get_chapter_briefing(&GetChapterBriefingInput {
            project_id: state.project_id.clone(),
            book_number: state.book_number,
            chapter_number: chapter.chapter_number,
            scene_order: Some(scene.scene_order),
            character_ids: scene.character_ids.clone(),
            location_id: Some(scene.location_id.clone()),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(CHAPTER_BRIEFING_TOKEN_BUDGET),
            recent_chapter_limit: Some(CHAPTER_BRIEFING_RECENT_LIMIT),
            token_budget: Some(CHAPTER_BRIEFING_TOKEN_BUDGET),
        })
        .await?;

    let scene_summary = briefing.chapter_plan.as_ref().and_then(|plan| {
        plan.scenes
            .iter()
            .find(|s| s.scene_order == scene.scene_order)
            .map(|s| s.summary.clone())
    });

    let research_input = ResearchPackForSceneInput {
        project_id: state.project_id.clone(),
        branch_id: Some(state.active_branch_id.clone()),
        scene_summary,
        scene_location: Some(scene.location_id.clone()),
        character_ids: scene.character_ids.clone(),
        tags: scene.research_tags.clone(),
        explicit_query: scene.explicit_query.clone(),
        limit: Some(10),
    };

    let pack = client
        .research_pack_for_scene(&research_input)
        .await
        .with_context(|| {
            format!(
                "failed to retrieve research pack for chapter {} scene {}",
                chapter.chapter_number, scene.scene_order
            )
        })?;

    let mut stable_sources = pack.sources.clone();
    stable_sources.sort_by(|a, b| a.id.cmp(&b.id));
    let mut stable_notes = pack.notes.clone();
    stable_notes.sort_by(|a, b| a.id.cmp(&b.id));
    let mut stable_claims = pack.claims.clone();
    stable_claims.sort_by(|a, b| a.id.cmp(&b.id));

    let stable_pack = serde_json::json!({
        "sources": stable_sources,
        "notes": stable_notes,
        "claims": stable_claims,
    });
    let serialized = serde_json::to_string(&stable_pack).unwrap_or_default();
    let mut hasher = Sha256::new();
    hasher.update(serialized.as_bytes());
    let hash_result = hasher.finalize();
    let context_hash = format!("{:x}", hash_result);

    let source_ids = stable_sources
        .iter()
        .map(|s| s.id.clone())
        .collect::<Vec<_>>();
    let note_ids = stable_notes
        .iter()
        .map(|n| n.id.clone())
        .collect::<Vec<_>>();
    let claim_ids = stable_claims
        .iter()
        .map(|c| c.id.clone())
        .collect::<Vec<_>>();
    let query_pack_input_str = serde_json::to_string(&research_input).ok();

    let built = build_scene_prompt(
        client,
        state,
        chapter,
        scene,
        &briefing,
        Some(&pack),
        draft_route,
    )
    .await?;
    let mut prompt = built.prompt;
    // In-run revision (evolution §3.2): when this scene is being re-dispatched
    // by the revise step, append the bounded revision-directives block so the
    // same draft route reworks the flagged findings. Ids-not-prose; cleared on
    // a successful re-save by `revise_scene`.
    if let Some(directives) = scene.revision_directives.as_deref() {
        prompt.push_str("\n\n");
        prompt.push_str(directives);
    }
    let mut artifact = SceneGenerationArtifact::new(
        chapter.chapter_number,
        scene.scene_order,
        draft_route.route_name.clone(),
        draft_route.agent_id.clone(),
        draft_route.rating.clone(),
        prompt,
    );
    if state.uses_decoupled_prose() && !draft_route.caller_should_send_brief {
        artifact.draft_mode = Some("decoupled_prose".to_string());
    }
    artifact.extraction_cast_roster = built.extraction_cast_roster;
    artifact.extraction_location_label = built.extraction_location_label;
    artifact.extraction_evolving_fact_keys = built.extraction_evolving_fact_keys;
    artifact.research_source_ids = source_ids;
    artifact.research_note_ids = note_ids;
    artifact.research_claim_ids = claim_ids;
    artifact.research_query_pack_input = query_pack_input_str;
    artifact.research_context_hash = Some(context_hash);
    artifact.research_sources = stable_sources;
    artifact.research_notes = stable_notes;
    artifact.research_claims = stable_claims;

    artifact_store.save_json(artifact_path, &artifact)?;
    Ok(artifact)
}

#[allow(clippy::too_many_arguments)]
async fn ensure_scene_package_ready(
    state_path: &Path,
    state: &HarnessState,
    draft_route: &DraftRouteBinding,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    scene: &crate::state::SceneState,
    artifact: &mut SceneGenerationArtifact,
    artifact_path: &str,
) -> Result<()> {
    if artifact.is_ready() {
        return Ok(());
    }

    let is_decoupled = artifact.draft_mode.as_deref() == Some("decoupled_prose")
        || (state.uses_decoupled_prose() && !draft_route.caller_should_send_brief);
    if is_decoupled {
        artifact.draft_mode = Some("decoupled_prose".to_string());
        return ensure_decoupled_scene_package_ready(
            state_path,
            state,
            client,
            artifact_store,
            scene,
            artifact,
            artifact_path,
        )
        .await;
    }

    let (prompt_template_id, prompt_version) = if draft_route.caller_should_send_brief {
        (
            HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID,
            HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_VERSION,
        )
    } else {
        (
            HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID,
            HARNESS_HOST_SCENE_DRAFT_PROMPT_VERSION,
        )
    };
    let run_id = infer_authoring_run_id(state_path);
    let context_packet_hash = compute_prompt_packet_hash(&artifact.prompt);

    for _ in 0..MAX_GENERATION_ROUNDS {
        if artifact.completion_fragments.is_empty() {
            let response = client
                .test_agent(&TestAgentInput {
                    agent_id: artifact.agent_id.clone(),
                    test_prompt: Some(artifact.prompt.clone()),
                    route: Some(artifact.route_name.clone()),
                    rating: artifact.rating.clone(),
                    project_id: Some(state.project_id.clone()),
                    book_id: None,
                    chapter_id: None,
                    scene_id: scene.scene_id.clone(),
                    run_id: run_id.clone(),
                    prompt_template_id: Some(prompt_template_id.to_string()),
                    prompt_version: Some(prompt_version.to_string()),
                    context_packet_hash: Some(context_packet_hash.clone()),
                })
                .await
                .context("draft generation failed on initial call")?;
            if response.route_name != artifact.route_name {
                anyhow::bail!(
                    "draft generation used route {} instead of expected {}",
                    response.route_name,
                    artifact.route_name
                );
            }
            artifact.adapter_kind = Some(response.adapter_kind);
            artifact.model_name = Some(response.model_name);
            artifact.generation_id = response.generation_id;
            artifact.generation_agent_id = response.generation_agent_id;
            artifact.generation_output_sha256 = response.generation_output_sha256;
            artifact.completion_fragments.push(response.output);
            artifact.truncated = response.truncated;
            artifact_store.save_json(artifact_path, artifact)?;
        } else if artifact.truncated {
            let response = client
                .continue_generation(&ContinueGenerationInput {
                    route: artifact.route_name.clone(),
                    original_prompt: artifact.prompt.clone(),
                    prior_output: artifact.combined_output(),
                    rating: artifact.rating.clone(),
                    project_id: Some(state.project_id.clone()),
                    book_id: None,
                    chapter_id: None,
                    scene_id: scene.scene_id.clone(),
                    run_id: run_id.clone(),
                    prompt_template_id: Some(prompt_template_id.to_string()),
                    prompt_version: Some(prompt_version.to_string()),
                    context_packet_hash: Some(context_packet_hash.clone()),
                })
                .await
                .context("draft generation continuation failed")?;
            artifact.generation_id = response.generation_id;
            artifact.generation_agent_id = response.generation_agent_id;
            artifact.generation_output_sha256 = response.generation_output_sha256;
            artifact.completion_fragments.push(response.output);
            artifact.truncated = response.truncated;
            artifact_store.save_json(artifact_path, artifact)?;
        }

        if !artifact.truncated {
            let output = artifact.combined_output();
            match parse_model_json::<GeneratedScenePackage>(&output)
                .and_then(|package| validate_scene_package(&package, scene))
            {
                Ok(package) => {
                    artifact.package = Some(package);
                    artifact.last_parse_error = None;
                    artifact_store.save_json(artifact_path, artifact)?;
                    return Ok(());
                }
                Err(error) => {
                    // BUG 3: record the failure, then DISCARD the poisoned
                    // completion so the next execute re-dispatches fresh instead
                    // of re-parsing the same cached fragments forever. The clear
                    // is persisted before the error propagates.
                    artifact.last_parse_error = Some(error.to_string());
                    artifact.clear_generation();
                    artifact_store.save_json(artifact_path, artifact)?;
                    return Err(error).with_context(|| {
                        format!(
                            "draft output for chapter {} scene {} was not valid scene JSON",
                            artifact.chapter_number, artifact.scene_order
                        )
                    });
                }
            }
        }
    }

    artifact_store.save_json(artifact_path, artifact)?;
    anyhow::bail!(
        "draft output for chapter {} scene {} is still truncated after {} rounds",
        artifact.chapter_number,
        artifact.scene_order,
        MAX_GENERATION_ROUNDS
    );
}

#[derive(Debug, Clone, serde::Deserialize)]
struct DecoupledSceneExtraction {
    summary: String,
    #[serde(default)]
    tone: Option<String>,
    #[serde(default)]
    character_states: Vec<spindle_core::models::CharacterStatePatchEntry>,
    #[serde(default)]
    canonical_facts: Vec<spindle_core::models::CanonicalFactEntry>,
    #[serde(default)]
    relationship_updates: Vec<spindle_core::models::RelationshipUpdateEntry>,
    #[serde(default)]
    beats: Vec<spindle_core::models::AnnotatedBeatInput>,
    #[serde(default)]
    continuity_notes: Vec<String>,
}

fn strip_optional_prose_fence(raw: &str) -> String {
    let trimmed = raw.trim();
    if let Some(after_open) = trimmed.strip_prefix("```")
        && let Some(inner_and_tail) = after_open.split_once('\n').map(|(_, rest)| rest)
        && let Some(stripped) = inner_and_tail.trim_end().strip_suffix("```")
    {
        return stripped.trim().to_string();
    }
    trimmed.to_string()
}

fn build_decoupled_extraction_prompt(
    book_number: i32,
    chapter_number: i32,
    scene: &crate::state::SceneState,
    prose: &str,
    cast_roster: &[String],
    location_label: Option<&str>,
    evolving_fact_keys: &[String],
) -> String {
    let allowed_location = location_label
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .unwrap_or(scene.location_id.as_str());
    let allowed_characters_block = if !cast_roster.is_empty() {
        let mut block = String::from(
            "- Allowed characters (match each character_id STRICTLY to its named character below — NEVER swap two character IDs):\n",
        );
        for entry in cast_roster {
            block.push_str("  - ");
            block.push_str(entry);
            block.push('\n');
        }
        block
    } else if scene.character_ids.is_empty() {
        "- Allowed character_ids: [(none)]\n".to_string()
    } else {
        format!(
            "- Allowed character_ids: [{}]\n",
            scene.character_ids.join(", ")
        )
    };
    let evolving_keys_block = if evolving_fact_keys.is_empty() {
        String::new()
    } else {
        let mut block = String::from(
            "- Existing evolving canonical_fact keys (REUSE these exact key names with \"scope\": \"evolving\" whenever updating the same counter, balance, rank, thermal reading, timer, or status — do NOT invent synonym keys):\n",
        );
        for entry in evolving_fact_keys {
            block.push_str("  - ");
            block.push_str(entry);
            block.push('\n');
        }
        block
    };
    format!(
        concat!(
            "Extract structured Story Bible continuity changes from the finished scene prose below and return VALID JSON ONLY.\n",
            "Do NOT return or rewrite `full_text` — prose is already persisted.\n\n",
            "Scene placement:\n",
            "- Book {}, Chapter {}, Scene {}\n",
            "- Content rating: {}\n",
            "- Allowed location: {}\n",
            "{}{}\n",
            "Output JSON schema:\n",
            "{{\n",
            "  \"summary\": \"string (1-3 non-explicit factual sentences describing plot events and state changes)\",\n",
            "  \"tone\": \"optional string\",\n",
            "  \"character_states\": [{{\"character_id\": \"...\", \"changes\": {{\"status\": [\"...\"], \"notes\": [\"...\"]}}}}],\n",
            "  \"canonical_facts\": [{{\"fact_type\": \"...\", \"key\": \"...\", \"value\": \"...\", \"scope\": \"invariant|evolving\", \"context\": \"optional\"}}],\n",
            "  \"relationship_updates\": [{{\"character_a_id\": \"...\", \"character_b_id\": \"...\", \"trust_delta\": 0, \"tension_delta\": 0, \"reason\": \"...\"}}],\n",
            "  \"beats\": [{{\"beat_type\": \"...\", \"summary\": \"...\"}}],\n",
            "  \"continuity_notes\": [\"optional notes\"]\n",
            "}}\n\n",
            "- Rules:\n",
            "- Return a single valid JSON object only, with no markdown fences and no surrounding commentary.\n",
            "- Use only the allowed character_ids above; never invent character IDs.\n",
            "- Attribute every character_states entry and relationship_updates pair to the exact character_id matching that character's name in the roster above; never swap character IDs.\n",
            "- Use empty arrays [] instead of null when a list has no updates.\n",
            "- Keep `summary` factual and non-explicit so downstream non-explicit chapter overviews stay safe.\n",
            "- For canonical_facts, set \"scope\": \"evolving\" on any changing counter, balance, inventory count, rank, injury, location, timer, or live status; reserve \"invariant\" strictly for permanent immutable world rules or backstory facts.\n",
            "- Keep each entry concise so the full JSON fits comfortably in one response, and always include 1-4 concrete structural beats for the scene.\n\n",
            "Accepted scene prose:\n{}\n"
        ),
        book_number,
        chapter_number,
        scene.scene_order,
        scene.content_rating.as_str(),
        allowed_location,
        allowed_characters_block,
        evolving_keys_block,
        prose
    )
}

fn build_decoupled_extraction_repair_prompt(base_prompt: &str, previous_error: &str) -> String {
    format!(
        "{base_prompt}\n\n\
         IMPORTANT RETRY CORRECTION:\n\
         Your previous JSON response failed validation with: {previous_error}\n\
         Return ONLY one strictly valid JSON object matching the schema above. \
         Double-check all commas, braces, brackets, and escaped quotes inside strings, \
         and use ONLY the allowed character_ids from the roster above."
    )
}

fn handle_empty_or_push_fragment(
    fragments: &mut Vec<String>,
    output: String,
    truncated: bool,
    empty_truncated_rounds: &mut usize,
    stage: &str,
    chapter_number: i32,
    scene_order: i32,
) -> Result<bool> {
    if output.trim().is_empty() && truncated {
        *empty_truncated_rounds += 1;
        if *empty_truncated_rounds >= 2 {
            anyhow::bail!(
                "{stage} output for chapter {chapter_number} scene {scene_order} was empty after \
                 hitting max_tokens twice (likely consumed by hidden reasoning tokens; raise \
                 max_tokens or disable thinking on this route)"
            );
        }
        return Ok(true);
    }
    *empty_truncated_rounds = 0;
    if !output.is_empty() {
        fragments.push(output);
    }
    Ok(false)
}

#[allow(clippy::too_many_arguments)]
async fn dispatch_decoupled_extract_round(
    client: &McpHarnessClient,
    extract_route: &DraftRouteBinding,
    extract_rating: Option<String>,
    project_id: &str,
    scene_id: Option<String>,
    run_id: Option<String>,
    extract_prompt: &str,
    extract_hash: &str,
    prior_output: &str,
) -> Result<(String, bool)> {
    if prior_output.trim().is_empty() {
        let resp = client
            .test_agent(&TestAgentInput {
                agent_id: extract_route.agent_id.clone(),
                test_prompt: Some(extract_prompt.to_string()),
                route: Some(extract_route.route_name.clone()),
                rating: extract_rating,
                project_id: Some(project_id.to_string()),
                book_id: None,
                chapter_id: None,
                scene_id,
                run_id,
                prompt_template_id: Some(
                    HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID.to_string(),
                ),
                prompt_version: Some(HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_VERSION.to_string()),
                context_packet_hash: Some(extract_hash.to_string()),
            })
            .await
            .context("decoupled continuity extraction failed")?;
        Ok((resp.output, resp.truncated))
    } else {
        let resp = client
            .continue_generation(&ContinueGenerationInput {
                route: extract_route.route_name.clone(),
                original_prompt: extract_prompt.to_string(),
                prior_output: prior_output.to_string(),
                rating: extract_rating,
                project_id: Some(project_id.to_string()),
                book_id: None,
                chapter_id: None,
                scene_id,
                run_id,
                prompt_template_id: Some(
                    HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID.to_string(),
                ),
                prompt_version: Some(HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_VERSION.to_string()),
                context_packet_hash: Some(extract_hash.to_string()),
            })
            .await
            .context("decoupled continuity extraction continuation failed")?;
        Ok((resp.output, resp.truncated))
    }
}

async fn ensure_decoupled_scene_package_ready(
    state_path: &Path,
    state: &HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    scene: &crate::state::SceneState,
    artifact: &mut SceneGenerationArtifact,
    artifact_path: &str,
) -> Result<()> {
    let run_id = infer_authoring_run_id(state_path);
    let context_packet_hash = compute_prompt_packet_hash(&artifact.prompt);

    if artifact.plain_text_prose.is_none() {
        let mut empty_truncated_rounds = 0usize;
        for _ in 0..MAX_GENERATION_ROUNDS {
            let current_prose = artifact.combined_prose();
            if current_prose.trim().is_empty() {
                let response = client
                    .test_agent(&TestAgentInput {
                        agent_id: artifact.agent_id.clone(),
                        test_prompt: Some(artifact.prompt.clone()),
                        route: Some(artifact.route_name.clone()),
                        rating: artifact.rating.clone(),
                        project_id: Some(state.project_id.clone()),
                        book_id: None,
                        chapter_id: None,
                        scene_id: scene.scene_id.clone(),
                        run_id: run_id.clone(),
                        prompt_template_id: Some(
                            HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID.to_string(),
                        ),
                        prompt_version: Some(
                            HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_VERSION.to_string(),
                        ),
                        context_packet_hash: Some(context_packet_hash.clone()),
                    })
                    .await
                    .context("decoupled draft generation failed on initial call")?;
                if response.route_name != artifact.route_name {
                    anyhow::bail!(
                        "draft generation used route {} instead of expected {}",
                        response.route_name,
                        artifact.route_name
                    );
                }
                artifact.adapter_kind = Some(response.adapter_kind);
                artifact.model_name = Some(response.model_name);
                artifact.generation_id = response.generation_id;
                artifact.generation_agent_id = response.generation_agent_id;
                artifact.generation_output_sha256 = response.generation_output_sha256;
                artifact.truncated = response.truncated;
                match handle_empty_or_push_fragment(
                    &mut artifact.completion_fragments,
                    response.output,
                    response.truncated,
                    &mut empty_truncated_rounds,
                    "draft",
                    artifact.chapter_number,
                    artifact.scene_order,
                ) {
                    Ok(true) => {
                        artifact_store.save_json(artifact_path, artifact)?;
                        continue;
                    }
                    Ok(false) => {
                        artifact_store.save_json(artifact_path, artifact)?;
                    }
                    Err(error) => {
                        artifact.last_parse_error = Some(error.to_string());
                        artifact_store.save_json(artifact_path, artifact)?;
                        return Err(error);
                    }
                }
            } else if artifact.truncated {
                let response = client
                    .continue_generation(&ContinueGenerationInput {
                        route: artifact.route_name.clone(),
                        original_prompt: artifact.prompt.clone(),
                        prior_output: current_prose,
                        rating: artifact.rating.clone(),
                        project_id: Some(state.project_id.clone()),
                        book_id: None,
                        chapter_id: None,
                        scene_id: scene.scene_id.clone(),
                        run_id: run_id.clone(),
                        prompt_template_id: Some(
                            HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID.to_string(),
                        ),
                        prompt_version: Some(
                            HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_VERSION.to_string(),
                        ),
                        context_packet_hash: Some(context_packet_hash.clone()),
                    })
                    .await
                    .context("decoupled draft continuation failed")?;
                artifact.generation_id = response.generation_id;
                artifact.generation_agent_id = response.generation_agent_id;
                artifact.generation_output_sha256 = response.generation_output_sha256;
                artifact.truncated = response.truncated;
                match handle_empty_or_push_fragment(
                    &mut artifact.completion_fragments,
                    response.output,
                    response.truncated,
                    &mut empty_truncated_rounds,
                    "draft continuation",
                    artifact.chapter_number,
                    artifact.scene_order,
                ) {
                    Ok(true) => {
                        artifact_store.save_json(artifact_path, artifact)?;
                        continue;
                    }
                    Ok(false) => {
                        artifact_store.save_json(artifact_path, artifact)?;
                    }
                    Err(error) => {
                        artifact.last_parse_error = Some(error.to_string());
                        artifact_store.save_json(artifact_path, artifact)?;
                        return Err(error);
                    }
                }
            }

            if !artifact.truncated {
                let prose = strip_optional_prose_fence(&artifact.combined_prose());
                if prose.trim().is_empty() {
                    artifact.last_parse_error =
                        Some("decoupled draft output was empty".to_string());
                    artifact.clear_generation();
                    artifact_store.save_json(artifact_path, artifact)?;
                    anyhow::bail!(
                        "draft output for chapter {} scene {} was empty",
                        artifact.chapter_number,
                        artifact.scene_order
                    );
                }
                artifact.plain_text_prose = Some(prose);
                artifact.last_parse_error = None;
                artifact_store.save_json(artifact_path, artifact)?;
                break;
            }
        }
        if artifact.plain_text_prose.is_none() {
            artifact_store.save_json(artifact_path, artifact)?;
            anyhow::bail!(
                "draft output for chapter {} scene {} is still truncated after {} rounds",
                artifact.chapter_number,
                artifact.scene_order,
                MAX_GENERATION_ROUNDS
            );
        }
    }

    let prose = artifact
        .plain_text_prose
        .clone()
        .context("plain-text prose missing before decoupled extraction")?;
    let extract_route = client
        .resolve_extraction_route(Some(scene.content_rating.clone()))
        .await?;
    artifact.extraction_route_name = Some(extract_route.route_name.clone());
    artifact.extraction_agent_id = Some(extract_route.agent_id.clone());
    artifact_store.save_json(artifact_path, artifact)?;

    const MAX_EXTRACTION_PARSE_ATTEMPTS: usize = 2;

    let base_extract_prompt = build_decoupled_extraction_prompt(
        state.book_number,
        artifact.chapter_number,
        scene,
        &prose,
        &artifact.extraction_cast_roster,
        artifact.extraction_location_label.as_deref(),
        &artifact.extraction_evolving_fact_keys,
    );
    let extract_rating = extract_route
        .rating
        .clone()
        .or_else(|| artifact.rating.clone());

    let mut last_validation_error: Option<anyhow::Error> = None;
    for _attempt_idx in 0..MAX_EXTRACTION_PARSE_ATTEMPTS {
        let extract_prompt = match last_validation_error.as_ref() {
            Some(prev_err) => build_decoupled_extraction_repair_prompt(
                &base_extract_prompt,
                &prev_err.to_string(),
            ),
            None => base_extract_prompt.clone(),
        };
        let extract_hash = compute_prompt_packet_hash(&extract_prompt);

        let mut extract_fragments: Vec<String> = Vec::new();
        let mut extract_truncated = true;
        let mut empty_extract_rounds = 0usize;
        for _ in 0..MAX_GENERATION_ROUNDS {
            let prior_output = extract_fragments.concat();
            let (output, truncated) = dispatch_decoupled_extract_round(
                client,
                &extract_route,
                extract_rating.clone(),
                &state.project_id,
                scene.scene_id.clone(),
                run_id.clone(),
                &extract_prompt,
                &extract_hash,
                &prior_output,
            )
            .await?;
            extract_truncated = truncated;
            match handle_empty_or_push_fragment(
                &mut extract_fragments,
                output,
                truncated,
                &mut empty_extract_rounds,
                "continuity extraction",
                artifact.chapter_number,
                artifact.scene_order,
            ) {
                Ok(true) => continue,
                Ok(false) => {
                    if !extract_truncated {
                        break;
                    }
                }
                Err(error) => {
                    artifact.extraction_last_error = Some(error.to_string());
                    artifact_store.save_json(artifact_path, artifact)?;
                    return Err(error);
                }
            }
        }
        if extract_truncated {
            let msg = format!(
                "continuity extraction for chapter {} scene {} remained truncated after {} rounds \
                 (draft prose preserved)",
                artifact.chapter_number, artifact.scene_order, MAX_GENERATION_ROUNDS
            );
            artifact.extraction_last_error = Some(msg.clone());
            artifact_store.save_json(artifact_path, artifact)?;
            anyhow::bail!("{msg}");
        }
        let raw_extraction = extract_fragments.concat();

        // Note: intentionally preserve Pass-1 generation_id/agent/sha256 receipt
        // on `artifact` so saving the scene binds to the prose draft pass.
        match parse_model_json::<DecoupledSceneExtraction>(&raw_extraction).and_then(|extracted| {
            let package = GeneratedScenePackage {
                full_text: prose.clone(),
                summary: extracted.summary,
                tone: extracted.tone,
                character_states: extracted.character_states,
                canonical_facts: extracted.canonical_facts,
                relationship_updates: extracted.relationship_updates,
                beats: extracted.beats,
                continuity_notes: extracted.continuity_notes,
            };
            validate_scene_package(&package, scene)
        }) {
            Ok(package) => {
                artifact.package = Some(package);
                artifact.extraction_last_error = None;
                artifact.last_parse_error = None;
                artifact_store.save_json(artifact_path, artifact)?;
                return Ok(());
            }
            Err(error) => {
                artifact.extraction_last_error = Some(error.to_string());
                artifact_store.save_json(artifact_path, artifact)?;
                last_validation_error = Some(error);
            }
        }
    }

    let error = last_validation_error.unwrap_or_else(|| {
        anyhow::anyhow!("continuity extraction failed without validation output")
    });
    Err(error).with_context(|| {
        format!(
            "continuity extraction for chapter {} scene {} was invalid after retry (draft prose preserved)",
            artifact.chapter_number, artifact.scene_order
        )
    })
}

async fn load_or_create_summary_artifact(
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    draft_route: &DraftRouteBinding,
    state: &HarnessState,
    chapter: &crate::state::ChapterState,
    artifact_path: &str,
) -> Result<ChapterSummaryArtifact> {
    let chapter_rating = draft_route
        .rating
        .clone()
        .or_else(|| max_chapter_content_rating(chapter).map(|rating| rating.as_str().to_string()));
    let full_path = artifact_store.root().join(artifact_path);
    if full_path.exists() {
        let mut artifact: ChapterSummaryArtifact = artifact_store.load_json(artifact_path)?;
        validate_summary_artifact_identity(&artifact, chapter.chapter_number)?;
        if artifact.rating.is_none() {
            artifact.rating = chapter_rating;
        }
        return Ok(artifact);
    }

    let prompt = build_summary_prompt(client, artifact_store, state, chapter).await?;
    let artifact = ChapterSummaryArtifact::new(
        chapter.chapter_number,
        draft_route.route_name.clone(),
        draft_route.agent_id.clone(),
        prompt,
    )
    .with_rating(chapter_rating);
    artifact_store.save_json(artifact_path, &artifact)?;
    Ok(artifact)
}

async fn ensure_summary_package_ready(
    state_path: &Path,
    state: &HarnessState,
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    artifact: &mut ChapterSummaryArtifact,
    artifact_path: &str,
) -> Result<()> {
    if artifact.is_ready() {
        return Ok(());
    }

    let run_id = artifact
        .run_id
        .clone()
        .or_else(|| infer_authoring_run_id(state_path));
    let context_packet_hash = compute_prompt_packet_hash(&artifact.prompt);

    for _ in 0..MAX_GENERATION_ROUNDS {
        if artifact.completion_fragments.is_empty() {
            let response = client
                .test_agent(&TestAgentInput {
                    agent_id: artifact.agent_id.clone(),
                    test_prompt: Some(artifact.prompt.clone()),
                    route: Some(artifact.route_name.clone()),
                    rating: artifact.rating.clone(),
                    project_id: Some(state.project_id.clone()),
                    book_id: None,
                    chapter_id: None,
                    scene_id: None,
                    run_id: run_id.clone(),
                    prompt_template_id: Some(
                        HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID.to_string(),
                    ),
                    prompt_version: Some(HARNESS_CHAPTER_SUMMARY_PROMPT_VERSION.to_string()),
                    context_packet_hash: Some(context_packet_hash.clone()),
                })
                .await
                .context("summary generation failed on initial call")?;
            if response.route_name != artifact.route_name {
                anyhow::bail!(
                    "summary generation used route {} instead of expected {}",
                    response.route_name,
                    artifact.route_name
                );
            }
            artifact.adapter_kind = Some(response.adapter_kind);
            artifact.model_name = Some(response.model_name);
            artifact.completion_fragments.push(response.output);
            artifact.truncated = response.truncated;
            artifact_store.save_json(artifact_path, artifact)?;
        } else if artifact.truncated {
            let response = client
                .continue_generation(&ContinueGenerationInput {
                    route: artifact.route_name.clone(),
                    original_prompt: artifact.prompt.clone(),
                    prior_output: artifact.combined_output(),
                    rating: artifact.rating.clone(),
                    project_id: Some(state.project_id.clone()),
                    book_id: None,
                    chapter_id: None,
                    scene_id: None,
                    run_id: run_id.clone(),
                    prompt_template_id: Some(
                        HARNESS_CHAPTER_SUMMARY_PROMPT_TEMPLATE_ID.to_string(),
                    ),
                    prompt_version: Some(HARNESS_CHAPTER_SUMMARY_PROMPT_VERSION.to_string()),
                    context_packet_hash: Some(context_packet_hash.clone()),
                })
                .await
                .context("summary generation continuation failed")?;
            artifact.completion_fragments.push(response.output);
            artifact.truncated = response.truncated;
            artifact_store.save_json(artifact_path, artifact)?;
        }

        if !artifact.truncated {
            let output = artifact.combined_output();
            match parse_model_json::<GeneratedChapterSummaryPackage>(&output)
                .and_then(validate_summary_package)
            {
                Ok(package) => {
                    artifact.package = Some(package);
                    artifact.last_parse_error = None;
                    artifact_store.save_json(artifact_path, artifact)?;
                    return Ok(());
                }
                Err(error) => {
                    // BUG 3 (mirror of the scene path): discard the poisoned
                    // completion so the next execute re-dispatches fresh.
                    artifact.last_parse_error = Some(error.to_string());
                    artifact.clear_generation();
                    artifact_store.save_json(artifact_path, artifact)?;
                    return Err(error).with_context(|| {
                        format!(
                            "chapter {} summary output was not valid JSON",
                            artifact.chapter_number
                        )
                    });
                }
            }
        }
    }

    artifact_store.save_json(artifact_path, artifact)?;
    anyhow::bail!(
        "chapter {} summary output is still truncated after {} rounds",
        artifact.chapter_number,
        MAX_GENERATION_ROUNDS
    );
}

struct BuiltScenePrompt {
    prompt: String,
    extraction_cast_roster: Vec<String>,
    extraction_location_label: Option<String>,
    extraction_evolving_fact_keys: Vec<String>,
}

fn format_extraction_evolving_fact_keys(
    scene_context: &crate::mcp::SceneContextEnvelope,
) -> Vec<String> {
    let mut by_key = std::collections::BTreeMap::<String, String>::new();
    for fact in &scene_context.canonical_facts {
        if fact.scope != "evolving" {
            continue;
        }
        let key = fact.predicate.trim();
        if key.is_empty() {
            continue;
        }
        let value = fact
            .value_text
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
            .map(ToString::to_string)
            .or_else(|| fact.value_number.map(|n| n.to_string()));
        let formatted = match value {
            Some(val) if val.len() <= 48 && !val.contains('\n') => {
                format!("{key} (current: {val})")
            }
            _ => key.to_string(),
        };
        by_key.entry(key.to_string()).or_insert(formatted);
    }
    by_key.into_values().take(24).collect()
}

fn format_extraction_cast_roster(
    scene: &crate::state::SceneState,
    scene_context: &crate::mcp::SceneContextEnvelope,
) -> Vec<String> {
    scene
        .character_ids
        .iter()
        .map(|id| {
            match scene_context
                .scene
                .characters
                .iter()
                .find(|c| c.character_id == *id)
                .filter(|c| !c.name.trim().is_empty())
            {
                Some(ch) => {
                    let role = ch.role.trim();
                    if role.is_empty() {
                        format!("{} (id: {id})", ch.name.trim())
                    } else {
                        format!("{} (id: {id}, role: {role})", ch.name.trim())
                    }
                }
                None => format!("(unnamed) (id: {id})"),
            }
        })
        .collect()
}

fn format_extraction_location_label(
    scene: &crate::state::SceneState,
    scene_context: &crate::mcp::SceneContextEnvelope,
) -> Option<String> {
    let name = scene_context.scene.location.name.trim();
    if name.is_empty() || scene.location_id.trim().is_empty() {
        None
    } else {
        Some(format!("{name} (id: {})", scene.location_id))
    }
}

async fn build_scene_prompt(
    client: &McpHarnessClient,
    state: &HarnessState,
    chapter: &crate::state::ChapterState,
    scene: &crate::state::SceneState,
    briefing: &spindle_core::models::GetChapterBriefingOutput,
    research_pack: Option<&spindle_core::models::ResearchPackForSceneOutput>,
    draft_route: &DraftRouteBinding,
) -> Result<BuiltScenePrompt> {
    if draft_route.caller_should_send_brief {
        // Pull path: the drafting agent fetches its own full canon via MCP, so
        // the host does NOT embed scene context here. It does, however, run a
        // deliberately minimal `get_scene_context` fetch naming only the two
        // threads sections (see `pull_path_threads_sections`) so the shared
        // "## Threads to advance" block carries real data instead of empty
        // slices — resolving the T-110 host/pull asymmetry. The fetch is
        // best-effort: on error the block is simply omitted and the brief still
        // builds (the agent pulls its own context regardless). No retry.
        let scene_context = client
            .get_scene_context(&GetSceneContextInput {
                project_id: state.project_id.clone(),
                book_number: state.book_number,
                chapter_number: chapter.chapter_number,
                chapter_id: None,
                scene_order: scene.scene_order,
                character_ids: scene.character_ids.clone(),
                max_character_count: None,
                location_id: scene.location_id.clone(),
                format: Some(ContextFormat::Json),
                budget_tokens: Some(SCENE_CONTEXT_TOKEN_BUDGET),
                token_budget: Some(SCENE_CONTEXT_TOKEN_BUDGET),
                sections: Some(pull_path_threads_sections()),
            })
            .await;
        let (active_threads, promises_due) = pull_path_threads_from_result(scene_context);
        let prompt = build_scene_mcp_pull_prompt(
            state,
            chapter,
            scene,
            research_pack,
            &active_threads,
            &promises_due,
        )?;
        return Ok(BuiltScenePrompt {
            prompt,
            extraction_cast_roster: Vec::new(),
            extraction_location_label: None,
            extraction_evolving_fact_keys: Vec::new(),
        });
    }

    let scene_context = client
        .get_scene_context(&GetSceneContextInput {
            project_id: state.project_id.clone(),
            book_number: state.book_number,
            chapter_number: chapter.chapter_number,
            chapter_id: None,
            scene_order: scene.scene_order,
            character_ids: scene.character_ids.clone(),
            max_character_count: None,
            location_id: scene.location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(SCENE_CONTEXT_TOKEN_BUDGET),
            token_budget: Some(SCENE_CONTEXT_TOKEN_BUDGET),
            sections: Some(host_path_scene_context_sections()),
        })
        .await?;
    let mut research_section = String::new();
    if let Some(pack) = research_pack
        .filter(|p| !p.sources.is_empty() || !p.notes.is_empty() || !p.claims.is_empty())
    {
        research_section.push_str("Research materials (use these facts as reference, avoiding fabrication or unsupported claims):\n");
        if !pack.sources.is_empty() {
            research_section.push_str("### Sources:\n");
            for s in &pack.sources {
                research_section.push_str(&format!(
                    "- ID: {}\n  Title: {}\n  Type: {}\n  Author: {}\n  Reliability: {}\n  Summary: {}\n",
                    s.id,
                    s.title,
                    s.source_type,
                    s.author.as_deref().unwrap_or("Unknown"),
                    s.reliability,
                    s.summary.as_deref().unwrap_or("No summary available")
                ));
            }
        }
        if !pack.notes.is_empty() {
            research_section.push_str("### Notes:\n");
            for n in &pack.notes {
                research_section.push_str(&format!(
                    "- ID: {}\n  Source ID: {}\n  Note: {}\n  Quote: {}\n  Tags: [{}]\n",
                    n.id,
                    n.source_id.as_deref().unwrap_or("None"),
                    n.note,
                    n.quote.as_deref().unwrap_or("None"),
                    n.tags.join(", ")
                ));
            }
        }
        if !pack.claims.is_empty() {
            research_section.push_str("### Claims:\n");
            for c in &pack.claims {
                research_section.push_str(&format!(
                    "- ID: {}\n  Claim: {}\n  Source ID: {}\n  Note ID: {}\n  Topic: {}\n  Confidence: {}\n  Tags: [{}]\n",
                    c.id,
                    c.claim,
                    c.source_id.as_deref().unwrap_or("None"),
                    c.note_id.as_deref().unwrap_or("None"),
                    c.topic.as_deref().unwrap_or("None"),
                    c.confidence,
                    c.tags.join(", ")
                ));
            }
        }
        research_section.push('\n');
    }

    let extraction_cast_roster = format_extraction_cast_roster(scene, &scene_context);
    let extraction_location_label = format_extraction_location_label(scene, &scene_context);
    let extraction_evolving_fact_keys = format_extraction_evolving_fact_keys(&scene_context);

    if state.uses_decoupled_prose() {
        let prompt = assemble_decoupled_prose_prompt(
            state,
            chapter,
            scene,
            &scene_context,
            briefing.chapter_plan.as_ref(),
            &research_section,
        )?;
        return Ok(BuiltScenePrompt {
            prompt,
            extraction_cast_roster,
            extraction_location_label,
            extraction_evolving_fact_keys,
        });
    }

    let scene_writer_skill = client
        .read_text_resource("bible://skills/scene-writer".to_string())
        .await
        .context("failed to load scene-writer skill resource")?;

    let prompt = assemble_host_scene_prompt(
        state,
        chapter,
        scene,
        &briefing.briefing_markdown,
        &scene_context,
        &scene_writer_skill,
        research_section,
    )?;
    Ok(BuiltScenePrompt {
        prompt,
        extraction_cast_roster,
        extraction_location_label,
        extraction_evolving_fact_keys,
    })
}

fn previous_scene_in_state(
    state: &HarnessState,
    chapter_number: i32,
    scene_order: i32,
) -> Option<(i32, &crate::state::SceneState)> {
    if scene_order > 1 {
        state
            .chapters
            .iter()
            .find(|ch| ch.chapter_number == chapter_number)
            .and_then(|ch| {
                ch.scenes
                    .iter()
                    .filter(|s| s.scene_order < scene_order)
                    .max_by_key(|s| s.scene_order)
                    .map(|s| (ch.chapter_number, s))
            })
    } else if chapter_number > 1 {
        state
            .chapters
            .iter()
            .find(|ch| ch.chapter_number == chapter_number - 1)
            .and_then(|ch| {
                ch.scenes
                    .iter()
                    .max_by_key(|s| s.scene_order)
                    .map(|s| (ch.chapter_number, s))
            })
    } else {
        None
    }
}

fn assemble_decoupled_prose_prompt(
    state: &HarnessState,
    chapter: &crate::state::ChapterState,
    scene: &crate::state::SceneState,
    scene_context: &crate::mcp::SceneContextEnvelope,
    chapter_plan: Option<&spindle_core::models::ChapterPlanBriefing>,
    research_section: &str,
) -> Result<String> {
    use std::fmt::Write;

    let mut out = String::from(
        "You are a skilled fiction novelist drafting the next scene of an ongoing serial/book.\n\
         Return ONLY raw UTF-8 scene prose — no JSON, no markdown code fences, no commentary, and no scene headers.\n\
         Write deep inside the POV character's sensory reality and voice, honoring every hard constraint, knowledge boundary, and content rating.\n\n",
    );

    let planned_scene = chapter_plan.and_then(|plan| {
        plan.scenes
            .iter()
            .find(|s| s.scene_order == scene.scene_order)
    });
    let total_scenes = chapter_plan
        .map(|plan| plan.scenes.len())
        .filter(|&n| n > 0)
        .unwrap_or(chapter.scenes.len());
    let is_closer = scene.scene_order as usize >= total_scenes && total_scenes > 0;

    let pov_char = chapter
        .pov_character_id
        .as_deref()
        .and_then(|id| {
            scene_context
                .scene
                .characters
                .iter()
                .find(|c| c.character_id == id)
        })
        .or_else(|| scene_context.scene.characters.first());

    let char_display_name = |id: &str| -> String {
        scene_context
            .scene
            .characters
            .iter()
            .find(|c| c.character_id == id)
            .map(|c| c.name.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.to_string())
    };

    out.push_str("## DIRECTOR'S CARD\n");
    let _ = writeln!(
        out,
        "- Placement: Book {}, Chapter {}, Scene {} of {}{}",
        state.book_number,
        chapter.chapter_number,
        scene.scene_order,
        total_scenes.max(1),
        if is_closer { " (chapter closer)" } else { "" }
    );
    if let Some(pov) = pov_char {
        let _ = writeln!(out, "- POV: {} ({})", pov.name.trim(), pov.role.trim());
        let goals: Vec<&str> = pov
            .goals
            .iter()
            .map(|g| g.trim())
            .filter(|g| !g.is_empty())
            .collect();
        if !goals.is_empty() {
            let _ = writeln!(
                out,
                "- POV drive: {} (character-level goal; defer to Scene objective below if already achieved)",
                goals.join("; ")
            );
        }
        let emo_parts: Vec<String> = pov
            .emotional_state
            .iter()
            .filter_map(|(k, v)| {
                let val = match v {
                    serde_json::Value::String(s) => s.trim().to_string(),
                    serde_json::Value::Null => String::new(),
                    other => other.to_string(),
                };
                let k = k.trim();
                (!k.is_empty() && !val.is_empty()).then(|| format!("{k}={val}"))
            })
            .collect();
        if !emo_parts.is_empty() {
            let _ = writeln!(out, "- POV entry emotion: {}", emo_parts.join(", "));
        }
    } else if let Some(pov_id) = chapter.pov_character_id.as_deref() {
        let _ = writeln!(out, "- POV: {pov_id}");
    }
    let _ = writeln!(
        out,
        "- Setting: {} ({}) — {}",
        scene_context.scene.location.name.trim(),
        scene_context.scene.location.kind.trim(),
        scene_context.scene.location.summary.trim()
    );
    if !scene_context.scene.world_state.sensory_details.is_empty() {
        let vary_cue = if chapter.chapter_number > 1 || scene.scene_order > 1 {
            " (treat as ambient background — vary your opening image and sensory lead rather than reusing the room's headline detail)"
        } else {
            ""
        };
        let _ = writeln!(
            out,
            "- Sensory atmosphere: {}{vary_cue}",
            scene_context.scene.world_state.sensory_details.join("; ")
        );
    }
    if let Some(planned) = planned_scene {
        if !planned.summary.trim().is_empty() {
            let _ = writeln!(out, "- Scene objective: {}", planned.summary.trim());
        }
        if !planned.purpose.trim().is_empty() {
            let _ = writeln!(out, "- Structural purpose: {}", planned.purpose.trim());
        }
        if !planned.beat_structure.is_empty() {
            let _ = writeln!(
                out,
                "- Beats to turn on: {}",
                planned.beat_structure.join(" -> ")
            );
        }
    } else if !chapter.synopsis.trim().is_empty() {
        let _ = writeln!(out, "- Chapter synopsis: {}", chapter.synopsis.trim());
    }
    if let Some((prev_ch, prev_scene)) =
        previous_scene_in_state(state, chapter.chapter_number, scene.scene_order)
        && !prev_scene.location_id.trim().is_empty()
        && prev_scene.location_id != scene.location_id
    {
        let _ = writeln!(
            out,
            "- Scene transition (MANDATORY): Previous scene (Ch {prev_ch} Sc {}) ended in a different location; bridge the physical exit/arrival into {} on-page rather than teleporting past the transition.",
            prev_scene.scene_order,
            scene_context.scene.location.name.trim()
        );
    }
    if let Some(tail) = scene_context.novel.previous_scene_tail.as_ref()
        && tail.elided_reason.is_some()
        && !tail.excerpt.trim().is_empty()
    {
        let _ = writeln!(
            out,
            "- Prior scene ending state (Ch {} Sc {}): {} — honor every physical constraint left open there (locks, injuries, custody, timers).",
            tail.chapter_number,
            tail.scene_order,
            tail.excerpt.trim()
        );
    }
    let active_directives = crate::operator::active_directives_for_chapter(
        &state.editorial_directives,
        chapter.chapter_number,
    );
    if !active_directives.is_empty() {
        out.push_str("- Mandatory editorial directives (MUST satisfy on-page):\n");
        for dir in &active_directives {
            let trimmed = dir.trim();
            if !trimmed.is_empty() {
                let _ = writeln!(out, "  - {trimmed}");
            }
        }
    }

    let mut friction = Vec::new();
    for rel in &scene_context.scene.relationships {
        if rel.tension >= 4 || !rel.dynamics.is_empty() {
            let dyn_text = if rel.dynamics.is_empty() {
                rel.relationship_type.clone()
            } else {
                rel.dynamics.join(", ")
            };
            friction.push(format!(
                "{} vs {} ({dyn_text}, tension {})",
                char_display_name(&rel.source_character_id),
                char_display_name(&rel.target_character_id),
                rel.tension
            ));
        }
    }
    if let Some(threat) = scene_context
        .scene
        .world_state
        .threat_level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        friction.push(format!("Location threat: {threat}"));
    }
    if let Some(status) = scene_context
        .scene
        .world_state
        .status
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        friction.push(format!("Location status: {status}"));
    }
    if !friction.is_empty() {
        let _ = writeln!(out, "- Active dramatic friction: {}", friction.join(" | "));
    }
    if scene_context.scene.agency_check.needs_active_choice {
        let warn = scene_context
            .scene
            .agency_check
            .warning
            .as_deref()
            .unwrap_or("POV must make an active, costly choice that drives events.");
        let _ = writeln!(out, "- Agency demand: {warn}");
    }
    if !scene_context.novel.pacing_directives.is_empty()
        || scene_context.novel.realized_intensity_trend.is_some()
    {
        let mut pbits = Vec::new();
        if let Some(trend) = scene_context
            .novel
            .realized_intensity_trend
            .as_deref()
            .filter(|s| !s.trim().is_empty())
        {
            pbits.push(format!("intensity trend: {trend}"));
        }
        for dir in &scene_context.novel.pacing_directives {
            pbits.push(format!(
                "{} [{}] (next: {})",
                char_display_name(&dir.character_id),
                dir.status,
                dir.next_milestone.as_deref().unwrap_or("advance")
            ));
        }
        let _ = writeln!(out, "- Pacing: {}", pbits.join("; "));
    }
    if !scene_context.novel.system_overlays.is_empty() {
        let overlays = scene_context
            .novel
            .system_overlays
            .iter()
            .map(|ov| {
                if ov.stats.is_empty() {
                    format!("{}: {}", ov.system_name, ov.rules)
                } else {
                    format!(
                        "{} [stats: {}]: {}",
                        ov.system_name,
                        ov.stats.join(", "),
                        ov.rules
                    )
                }
            })
            .collect::<Vec<_>>()
            .join(" | ");
        let _ = writeln!(out, "- System / progression rules: {overlays}");
    }
    if scene.content_rating == spindle_core::models::ContentRating::Explicit {
        let live_pairs: Vec<String> = scene_context
            .scene
            .relationships
            .iter()
            .take(3)
            .map(|rel| {
                format!(
                    "{}<->{} ({}, trust {}, tension {})",
                    char_display_name(&rel.source_character_id),
                    char_display_name(&rel.target_character_id),
                    rel.relationship_type.trim(),
                    rel.trust,
                    rel.tension
                )
            })
            .collect();
        if live_pairs.is_empty() {
            let _ = writeln!(
                out,
                "- Explicit chemistry anchor: Ground every explicit beat in character voice, physical specificity, and live relationship tension/power stakes; never fade to black or detach intimacy from the scene's objective."
            );
        } else {
            let _ = writeln!(
                out,
                "- Explicit chemistry anchor [{}]: Ground every explicit beat in character voice, physical specificity, and live relationship tension/power stakes; never fade to black or detach intimacy from the scene's objective.",
                live_pairs.join("; ")
            );
        }
    }
    if is_closer
        && scene_context
            .novel
            .style_directive
            .as_ref()
            .is_some_and(|d| {
                let i = d.intent();
                i.wants_hook_endings || (i.is_webseries && !i.declines_hooks)
            })
    {
        let _ = writeln!(
            out,
            "- Chapter closer hook: End on active tension, a reveal, a reversal, or a consequential choice — never a deflating sleep or tomorrow wrap-up."
        );
    }
    let _ = writeln!(
        out,
        "- Content rating: {}{}",
        scene.content_rating.as_str(),
        scene
            .tone
            .as_deref()
            .map(str::trim)
            .filter(|t| !t.is_empty())
            .map(|t| format!(" | Target tone: {t}"))
            .unwrap_or_default()
    );
    out.push('\n');

    out.push_str("## PROJECT STYLE & VOICE CONTRACT\n");
    if let Some(style_md) = scene_context
        .novel
        .style_directive
        .as_ref()
        .and_then(|d| d.render_markdown())
    {
        out.push_str(style_md.trim());
        out.push_str("\n\n");
    } else {
        let rc = &scene_context.novel.reader_contract;
        if !rc.promise.trim().is_empty() {
            let _ = writeln!(out, "- Reader promise: {}", rc.promise.trim());
        }
        for note in &rc.style_notes {
            let _ = writeln!(out, "- Style note: {}", note.trim());
        }
        for boundary in &rc.boundaries {
            let _ = writeln!(out, "- Boundary: {}", boundary.trim());
        }
        out.push('\n');
    }

    let hc = format_hard_constraints_section(&scene_context.hard_constraints);
    if !hc.is_empty() {
        out.push_str("## HARD CONSTRAINTS\n");
        out.push_str(&hc);
    }

    if let Some(threads) = format_threads_to_advance(
        &scene_context.novel.active_threads,
        &scene_context.novel.narrative_promises_due,
    ) {
        out.push_str(&threads);
        out.push_str("\n\n");
    }

    if !scene_context.voice_samples.is_empty()
        || !scene_context.scene_negatives.is_empty()
        || scene_context.compact_shelf_digest.is_some()
    {
        out.push_str("## VOICE ANCHORS & ANTI-SLOP\n");
        for sample in &scene_context.voice_samples {
            let quoted = sample
                .excerpt
                .trim()
                .lines()
                .map(|line| format!("> {line}"))
                .collect::<Vec<_>>()
                .join("\n");
            let _ = writeln!(
                out,
                "Voice anchor ({} — cadence/tone reference ONLY, NOT canon; match rhythm and voice, do NOT copy props, plot beats, or lines of dialogue):\n{quoted}\n",
                sample.speaker.trim()
            );
        }
        for neg in &scene_context.scene_negatives {
            let _ = writeln!(out, "- Avoid: {}", neg.note.trim());
        }
        if let Some(digest) = scene_context.compact_shelf_digest.as_ref() {
            out.push_str(
                &spindle_core::style::antislop::render_compact_shelf_digest_markdown(digest),
            );
            out.push('\n');
        }
        out.push('\n');
    }

    if !scene_context.scene.characters.is_empty()
        || !scene_context.novel.knowledge_briefing.is_empty()
        || !scene_context.novel.future_knowledge_briefing.is_empty()
        || !research_section.is_empty()
    {
        out.push_str("## CAST, RELATIONSHIPS & KNOWLEDGE BOUNDARIES\n");
        for ch in &scene_context.scene.characters {
            let _ = writeln!(
                out,
                "- {} ({}, id: {}): {}{}{}",
                ch.name.trim(),
                ch.role.trim(),
                ch.character_id,
                ch.summary.trim(),
                if ch.goals.is_empty() {
                    String::new()
                } else {
                    format!(" | Goals: {}", ch.goals.join("; "))
                },
                if ch.status.is_empty() {
                    String::new()
                } else {
                    format!(" | Status: {}", ch.status.join("; "))
                }
            );
        }
        for k in &scene_context.novel.knowledge_briefing {
            let _ = writeln!(
                out,
                "- Known ({}): {} -> {}",
                k.scope, k.character_id, k.fact
            );
        }
        for fk in &scene_context.novel.future_knowledge_briefing {
            let _ = writeln!(
                out,
                "- MUST NOT KNOW YET ({} learns later at Bk {} Ch {}): {}",
                fk.character_id,
                fk.learned_at.book_number,
                fk.learned_at.chapter_number,
                fk.knowledge_summary
            );
        }
        if !research_section.is_empty() {
            out.push('\n');
            out.push_str(research_section.trim());
            out.push('\n');
        }
        out.push('\n');
    }

    let truncated_scene_ids: std::collections::BTreeSet<&str> = scene_context
        .novel
        .recent_chapter_prose
        .iter()
        .filter(|excerpt| excerpt.truncated)
        .map(|excerpt| excerpt.scene_id.as_str())
        .collect();
    let memory_scenes: Vec<spindle_core::drafting::AcceptedSceneMemoryInputV1> = scene_context
        .novel
        .recent_chapter_prose
        .iter()
        .filter(|excerpt| excerpt.elided_reason.is_none() && !excerpt.prose.trim().is_empty())
        .map(|excerpt| {
            let mut hasher = Sha256::new();
            hasher.update(excerpt.prose.as_bytes());
            spindle_core::drafting::AcceptedSceneMemoryInputV1 {
                scene_id: excerpt.scene_id.clone(),
                chapter_number: excerpt.chapter_number.max(1) as u32,
                scene_order: excerpt.scene_order.max(1) as u32,
                text: excerpt.prose.clone(),
                text_sha256: format!("{:x}", hasher.finalize()),
                accepted: true,
            }
        })
        .collect();
    if !memory_scenes.is_empty() {
        let ed_mem = spindle_core::drafting::build_editorial_memory(
            &spindle_core::drafting::EditorialMemoryBuildInputV1 {
                branch_id: "harness".to_string(),
                current_chapter: chapter.chapter_number.max(1) as u32,
                current_scene_order: scene.scene_order.max(1) as u32,
                scenes: memory_scenes,
                rejected_text_hashes: Vec::new(),
                recent_scene_limit: spindle_core::drafting::DEFAULT_RECENT_MEMORY_SCENES,
            },
        );
        let valid_openings: Vec<_> = ed_mem
            .recent_openings
            .iter()
            .filter(|item| !truncated_scene_ids.contains(item.proposition_id.as_str()))
            .take(3)
            .collect();
        if !valid_openings.is_empty()
            || !ed_mem.recent_endings.is_empty()
            || !ed_mem.recurring_images.is_empty()
            || !ed_mem.repeated_phrases.is_empty()
        {
            out.push_str("## AVOID REPEATING (RECENT PROSE MEMORY)\n");
            for item in valid_openings {
                let _ = writeln!(out, "- Recent opening (vary entry): {}", item.text);
            }
            for item in ed_mem.recent_endings.iter().take(3) {
                let _ = writeln!(out, "- Recent ending (vary exit): {}", item.text);
            }
            if !ed_mem.recurring_images.is_empty() {
                let images: Vec<&str> = ed_mem
                    .recurring_images
                    .iter()
                    .take(5)
                    .map(|item| item.text.as_str())
                    .collect();
                let _ = writeln!(
                    out,
                    "- Overused words/images across recent scenes (rotate fresh imagery): {}",
                    images.join(", ")
                );
            }
            if !ed_mem.repeated_phrases.is_empty() {
                let phrases: Vec<&str> = ed_mem
                    .repeated_phrases
                    .iter()
                    .take(5)
                    .map(|item| item.text.as_str())
                    .collect();
                let _ = writeln!(
                    out,
                    "- Repeated 3-word phrases (do not reuse): {}",
                    phrases.join("; ")
                );
            }
            out.push('\n');
        }
    }

    if !scene_context.novel.recent_chapter_prose.is_empty() {
        out.push_str("## CHAPTER PROSE SO FAR\n");
        for excerpt in &scene_context.novel.recent_chapter_prose {
            if let Some(reason) = excerpt.elided_reason.as_deref() {
                let _ = writeln!(
                    out,
                    "### Ch {}.{}\n[prose withheld — {}]\nSummary: {}\n",
                    excerpt.chapter_number,
                    excerpt.scene_order,
                    reason,
                    excerpt.prose.trim()
                );
            } else if excerpt.truncated {
                let _ = writeln!(
                    out,
                    "### Ch {}.{} (continued)\n…{}\n",
                    excerpt.chapter_number,
                    excerpt.scene_order,
                    excerpt.prose.trim()
                );
            } else {
                let _ = writeln!(
                    out,
                    "### Ch {}.{}\n{}\n",
                    excerpt.chapter_number,
                    excerpt.scene_order,
                    excerpt.prose.trim()
                );
            }
        }
    } else if let Some(tail) = scene_context.novel.previous_scene_tail.as_ref() {
        out.push_str("## PRIOR SCENE TAIL\n");
        if let Some(reason) = tail.elided_reason.as_deref() {
            let _ = writeln!(
                out,
                "[prose withheld — {reason}]\nSummary: {}\n",
                tail.excerpt.trim()
            );
        } else {
            let _ = writeln!(out, "{}\n", tail.excerpt.trim());
        }
    }

    out.push_str("Write the scene prose now.\n");
    Ok(out)
}

/// Assemble the host-embedded mega-prompt from data already in hand. Pure and
/// synchronous so it is unit-testable without a live MCP client. The
/// threads-to-advance directive block is derived from the scene context's
/// novel layer (`active_threads` + `narrative_promises_due`) via the shared
/// [`format_threads_to_advance`] formatter and inserted immediately after the
/// editorial directives and before the scene manifest JSON.
fn assemble_host_scene_prompt(
    state: &HarnessState,
    chapter: &crate::state::ChapterState,
    scene: &crate::state::SceneState,
    briefing_markdown: &str,
    scene_context: &crate::mcp::SceneContextEnvelope,
    scene_writer_skill: &str,
    research_section: String,
) -> Result<String> {
    let active_directives = crate::operator::active_directives_for_chapter(
        &state.editorial_directives,
        chapter.chapter_number,
    );
    let directives = render_directives(&active_directives);
    let threads_section = format_threads_to_advance(
        &scene_context.novel.active_threads,
        &scene_context.novel.narrative_promises_due,
    )
    .map(|block| format!("{block}\n\n"))
    .unwrap_or_default();
    let manifest_json = serde_json::to_string_pretty(&serde_json::json!({
        "book_number": state.book_number,
        "chapter_number": chapter.chapter_number,
        "chapter_synopsis": chapter.synopsis,
        "pov_character_id": chapter.pov_character_id,
        "scene_order": scene.scene_order,
        "character_ids": scene.character_ids,
        "location_id": scene.location_id,
        "content_rating": scene.content_rating,
        "target_tone": scene.tone,
        "source_path": scene.source_path,
    }))?;
    let mut envelope_for_prompt = scene_context.clone();
    if !scene_writer_skill.trim().is_empty() {
        envelope_for_prompt.standards.clear();
    }
    let scene_context_json = serde_json::to_string_pretty(&envelope_for_prompt)?;
    let hard_constraints_section = format_hard_constraints_section(&scene_context.hard_constraints);
    let packet_section = {
        use spindle_core::style::antislop::{
            WritingPacketHooks, render_compact_shelf_digest_markdown,
            render_writing_packet_hooks_markdown,
        };
        let mut parts = Vec::new();
        if let Some(digest) = scene_context.compact_shelf_digest.as_ref() {
            parts.push(render_compact_shelf_digest_markdown(digest));
        }
        let hooks_markdown = render_writing_packet_hooks_markdown(&WritingPacketHooks {
            voice_samples: scene_context.voice_samples.clone(),
            scene_negatives: scene_context.scene_negatives.clone(),
        });
        if !hooks_markdown.is_empty() {
            parts.push(hooks_markdown);
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("{}\n\n", parts.join("\n\n"))
        }
    };

    Ok(format!(
        concat!(
            "Write exactly one scene for Spindle and return JSON only.\n\n",
            "Output schema:\n",
            "{{\n",
            "  \"full_text\": \"string\",\n",
            "  \"summary\": \"string\",\n",
            "  \"tone\": \"optional string\",\n",
            "  \"character_states\": [{{\"character_id\": \"...\", \"summary\": \"...\"}}],\n",
            "  \"canonical_facts\": [{{\"fact_type\": \"...\", \"key\": \"...\", \"value\": \"...\", \"scope\": \"invariant|evolving\", \"context\": \"optional\"}}],\n",
            "  \"relationship_updates\": [{{\"character_a_id\": \"...\", \"character_b_id\": \"...\", \"trust_delta\": 0, \"tension_delta\": 0, \"reason\": \"...\"}}],\n",
            "  \"beats\": [{{\"beat_type\": \"...\", \"summary\": \"...\"}}],\n",
            "  \"continuity_notes\": [\"optional notes\"]\n",
            "}}\n\n",
            "Rules:\n",
            "- Return valid JSON only. No markdown fences. No prose outside the JSON object.\n",
            "- Use only the provided character ids and location id.\n",
            "- Preserve continuity from the chapter briefing and scene context.\n",
            "- Treat chapter briefing Continuity sheets as authoritative for character details, habits, voice, state, relationships, recent appearances, and location continuity.\n",
            "- Keep the scene aligned to the requested content rating and tone target.\n",
            "- Use empty arrays instead of null when you have no structured updates.\n",
            "- Honor compact_shelf_digest in this prompt. Soft shelves are advisory on save; hard shelves fail-closed only when verify/revise is on. Rewrite-from-beats at most 1-2 times — do not paraphrase-humanize.\n\n",
            "{packet_section}",
            "Editorial directives:\n{directives}\n\n",
            "{threads_section}",
            "Scene manifest:\n{manifest_json}\n\n",
            "{research_section}",
            "{hard_constraints_section}",
            "Chapter briefing markdown:\n{briefing_markdown}\n\n",
            "Scene context envelope:\n{scene_context_json}\n\n",
            "Scene-writer skill guidance:\n{scene_writer_skill}\n"
        ),
        packet_section = packet_section,
        directives = directives,
        threads_section = threads_section,
        manifest_json = manifest_json,
        research_section = research_section,
        hard_constraints_section = hard_constraints_section,
        briefing_markdown = briefing_markdown,
        scene_context_json = scene_context_json,
        scene_writer_skill = scene_writer_skill,
    ))
}

/// Section names the host-assembled prompt path requests from
/// `get_scene_context`. Requesting `"novel"` and `"scene"` explicitly keeps all
/// novel and scene layers (plus non-truncatable `hard_constraints` and writing
/// packet hooks) while omitting `"standards"`, because
/// [`assemble_host_scene_prompt`] already appends the `scene-writer` skill text
/// directly.
fn host_path_scene_context_sections() -> Vec<String> {
    vec!["novel".to_string(), "scene".to_string()]
}

fn format_hard_constraints_section(
    hard_constraints: &[spindle_core::models::HardConstraint],
) -> String {
    if hard_constraints.is_empty() {
        return String::new();
    }
    let mut section = String::from("Hard constraints (non-truncatable):\n");
    for constraint in hard_constraints {
        let statement = constraint.statement.trim();
        if statement.is_empty() {
            section.push_str(&format!("- **{}**\n", constraint.id));
        } else {
            section.push_str(&format!("- **{}**: {}\n", constraint.id, statement));
        }
    }
    section.push('\n');
    section
}

fn build_scene_mcp_pull_prompt(
    state: &HarnessState,
    chapter: &crate::state::ChapterState,
    scene: &crate::state::SceneState,
    research_pack: Option<&spindle_core::models::ResearchPackForSceneOutput>,
    active_threads: &[ActiveThreadSummary],
    promises_due: &[NarrativePromiseDueSummary],
) -> Result<String> {
    let active_directives = crate::operator::active_directives_for_chapter(
        &state.editorial_directives,
        chapter.chapter_number,
    );
    let directives = render_directives(&active_directives);
    let threads_section = format_threads_to_advance(active_threads, promises_due)
        .map(|block| format!("{block}\n\n"))
        .unwrap_or_default();
    let research_tags = if scene.research_tags.is_empty() {
        "none".to_string()
    } else {
        scene.research_tags.join(", ")
    };
    let research_counts = research_pack
        .map(|pack| {
            format!(
                "{} sources, {} notes, {} claims",
                pack.sources.len(),
                pack.notes.len(),
                pack.claims.len()
            )
        })
        .unwrap_or_else(|| "not requested".to_string());
    let manifest_json = serde_json::to_string_pretty(&serde_json::json!({
        "project_id": state.project_id.clone(),
        "book_number": state.book_number,
        "chapter_number": chapter.chapter_number,
        "chapter_synopsis": chapter.synopsis.clone(),
        "pov_character_id": chapter.pov_character_id.clone(),
        "scene_order": scene.scene_order,
        "character_ids": scene.character_ids.clone(),
        "location_id": scene.location_id.clone(),
        "content_rating": scene.content_rating.clone(),
        "target_tone": scene.tone.clone(),
        "source_path": scene.source_path.clone(),
        "research_required": scene.research_required,
        "research_tags": scene.research_tags.clone(),
        "explicit_query": scene.explicit_query.clone(),
    }))?;

    Ok(format!(
        concat!(
            "You are drafting fiction for a book project through Spindle. This is not real-life advice, targeting, or activity planning.\n",
            "Write exactly one scene and return JSON only. No markdown fences. No prose outside the JSON object.\n\n",
            "Use the Spindle MCP server/resources to pull the context you need instead of relying on this prompt to embed canon.\n",
            "Required context pulls before drafting:\n",
            "- Call set_active_project for the project_id in the scene manifest if your MCP session is not already scoped.\n",
            "- Call get_chapter_briefing for this project/book/chapter/scene.\n",
            "- Call get_scene_context for this exact scene, including the listed character_ids and location_id.\n",
            "- Use compact_shelf_digest, voice_samples, and scene_negatives from those packets. Full catalog: bible://references/anti-slop.\n",
            "- Soft shelves are advisory on save. Hard shelves fail-closed only when verify/revise is on. Rewrite-from-beats at most 1-2 times; do not paraphrase-humanize.\n",
            "- Read bible://skills/scene-writer if your local skill profile has not already loaded it.\n",
            "- If research_required is true or research_tags are present, call research_pack_for_scene for this exact scene and use only supported research claims.\n\n",
            "Output schema:\n",
            "{{\n",
            "  \"full_text\": \"string\",\n",
            "  \"summary\": \"string\",\n",
            "  \"tone\": \"optional string\",\n",
            "  \"character_states\": [{{\"character_id\": \"...\", \"summary\": \"...\"}}],\n",
            "  \"canonical_facts\": [{{\"fact_type\": \"...\", \"key\": \"...\", \"value\": \"...\", \"scope\": \"invariant|evolving\", \"context\": \"optional\"}}],\n",
            "  \"relationship_updates\": [{{\"character_a_id\": \"...\", \"character_b_id\": \"...\", \"trust_delta\": 0, \"tension_delta\": 0, \"reason\": \"...\"}}],\n",
            "  \"beats\": [{{\"beat_type\": \"...\", \"summary\": \"...\"}}],\n",
            "  \"continuity_notes\": [\"optional notes\"]\n",
            "}}\n\n",
            "Rules:\n",
            "- Use only the provided character ids and location id unless the pulled canon clearly requires another referenced entity.\n",
            "- Preserve continuity from Spindle canon, prior chapter summaries, scene context, and research claims.\n",
            "- Keep the scene aligned to the requested content rating and target tone.\n",
            "- Use empty arrays instead of null when you have no structured updates.\n\n",
            "Editorial directives:\n{directives}\n\n",
            "{threads_section}",
            "Scene manifest:\n{manifest_json}\n\n",
            "Research cue: required={research_required}; tags=[{research_tags}]; explicit_query={explicit_query}; preflight pack={research_counts}\n"
        ),
        directives = directives,
        threads_section = threads_section,
        manifest_json = manifest_json,
        research_required = scene.research_required.unwrap_or(false),
        research_tags = research_tags,
        explicit_query = scene.explicit_query.as_deref().unwrap_or("none"),
        research_counts = research_counts,
    ))
}

/// Section names the pull path requests from `get_scene_context` so the
/// "## Threads to advance" block can carry real data instead of empty slices
/// (fixes the T-110 host/pull asymmetry). Only `narrative_promises_due` is an
/// individually-gated novel section in the service; `active_threads` is
/// ungated (always hydrated whenever the chapter has a plan), so naming it is
/// harmless intent-documentation that does not enlarge the payload. Naming
/// exactly these two — and no other section — keeps the fetch minimal.
fn pull_path_threads_sections() -> Vec<String> {
    vec![
        "active_threads".to_string(),
        "narrative_promises_due".to_string(),
    ]
}

/// Project a `get_scene_context` result into the `(active_threads,
/// promises_due)` slices the pull prompt's threads block consumes. On success
/// the scene context's novel layer is unpacked; on error the block must never
/// fail the brief (the drafting agent will pull full context itself), so this
/// logs at warn level via the existing tracing pattern and yields empty
/// slices. No retry.
fn pull_path_threads_from_result(
    result: Result<crate::mcp::SceneContextEnvelope>,
) -> (Vec<ActiveThreadSummary>, Vec<NarrativePromiseDueSummary>) {
    match result {
        Ok(context) => (
            context.novel.active_threads,
            context.novel.narrative_promises_due,
        ),
        Err(error) => {
            tracing::warn!(
                "pull-path scene-context fetch for threads block failed; \
                 proceeding without it: {error:#}"
            );
            (Vec::new(), Vec::new())
        }
    }
}

async fn build_summary_prompt(
    client: &McpHarnessClient,
    artifact_store: &ArtifactStore,
    state: &HarnessState,
    chapter: &crate::state::ChapterState,
) -> Result<String> {
    let first_scene = chapter
        .scenes
        .first()
        .context("chapter must contain at least one scene to summarize")?;
    let briefing = client
        .get_chapter_briefing(&GetChapterBriefingInput {
            project_id: state.project_id.clone(),
            book_number: state.book_number,
            chapter_number: chapter.chapter_number,
            scene_order: Some(first_scene.scene_order),
            character_ids: first_scene.character_ids.clone(),
            location_id: Some(first_scene.location_id.clone()),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(CHAPTER_BRIEFING_TOKEN_BUDGET),
            recent_chapter_limit: Some(CHAPTER_BRIEFING_RECENT_LIMIT),
            token_budget: Some(CHAPTER_BRIEFING_TOKEN_BUDGET),
        })
        .await?;

    let mut scene_packages = Vec::new();
    for scene in &chapter.scenes {
        if let Some(artifact_path) = scene.scene_artifact_path.as_ref() {
            let artifact: SceneGenerationArtifact = artifact_store.load_json(artifact_path)?;
            if let Some(package) = artifact.package {
                scene_packages.push(serde_json::json!({
                    "scene_order": scene.scene_order,
                    "summary": package.summary,
                    "beats": package.beats,
                    "continuity_notes": package.continuity_notes,
                    "full_text": package.full_text,
                }));
                continue;
            }
        }

        let scene_id = scene.scene_id.as_ref().with_context(|| {
            format!(
                "chapter {} scene {} has no artifact package and no scene_id",
                chapter.chapter_number, scene.scene_order
            )
        })?;
        let persisted: serde_json::Value = client
            .read_json_resource(format!("bible://{scene_id}"))
            .await
            .with_context(|| format!("failed to read persisted scene resource {scene_id}"))?;
        scene_packages.push(serde_json::json!({
            "scene_order": scene.scene_order,
            "summary": persisted.get("summary").and_then(|value| value.as_str()).unwrap_or(""),
            "beats": [],
            "continuity_notes": [],
            "full_text": persisted.get("full_text").and_then(|value| value.as_str()).unwrap_or(""),
        }));
    }

    let active_directives = crate::operator::active_directives_for_chapter(
        &state.editorial_directives,
        chapter.chapter_number,
    );
    let directives = render_directives(&active_directives);
    let scene_packages_json = serde_json::to_string_pretty(&scene_packages)?;

    Ok(format!(
        concat!(
            "Summarize one completed chapter for Spindle and return JSON only.\n\n",
            "Output schema:\n",
            "{{\n",
            "  \"summary\": \"string\",\n",
            "  \"key_events\": [\"...\"],\n",
            "  \"character_changes\": [\"...\"],\n",
            "  \"relationship_shifts\": [\"...\"],\n",
            "  \"arc_advances\": [\"...\"],\n",
            "  \"promise_events\": [\"...\"]\n",
            "}}\n\n",
            "Rules:\n",
            "- Return valid JSON only. No markdown fences.\n",
            "- Cover only this chapter.\n",
            "- Prefer concrete continuity details over generic phrasing.\n",
            "- Use empty arrays instead of null.\n\n",
            "Editorial directives:\n{directives}\n\n",
            "Chapter synopsis:\n{synopsis}\n\n",
            "Chapter briefing markdown:\n{briefing_markdown}\n\n",
            "Scene packages:\n{scene_packages_json}\n"
        ),
        directives = directives,
        synopsis = chapter.synopsis,
        briefing_markdown = briefing.briefing_markdown,
        scene_packages_json = scene_packages_json,
    ))
}

fn ensure_scene_artifact_path(
    state: &mut HarnessState,
    state_path: &Path,
    chapter_index: usize,
    scene_index: usize,
) -> Result<()> {
    if state.chapters[chapter_index].scenes[scene_index]
        .scene_artifact_path
        .is_none()
    {
        let chapter_number = state.chapters[chapter_index].chapter_number;
        let scene_order = state.chapters[chapter_index].scenes[scene_index].scene_order;
        state.chapters[chapter_index].scenes[scene_index].scene_artifact_path = Some(
            ArtifactStore::scene_relative_path(chapter_number, scene_order),
        );
        state.save(state_path)?;
    }
    Ok(())
}

fn ensure_summary_artifact_path(
    state: &mut HarnessState,
    state_path: &Path,
    chapter_index: usize,
) -> Result<()> {
    if state.chapters[chapter_index]
        .summary_artifact_path
        .is_none()
    {
        let chapter_number = state.chapters[chapter_index].chapter_number;
        state.chapters[chapter_index].summary_artifact_path =
            Some(ArtifactStore::summary_relative_path(chapter_number));
        state.save(state_path)?;
    }
    Ok(())
}

fn scene_indices(
    state: &HarnessState,
    chapter_number: i32,
    scene_order: i32,
) -> Option<(usize, usize)> {
    let chapter_index = state
        .chapters
        .iter()
        .position(|chapter| chapter.chapter_number == chapter_number)?;
    let scene_index = state.chapters[chapter_index]
        .scenes
        .iter()
        .position(|scene| scene.scene_order == scene_order)?;
    Some((chapter_index, scene_index))
}

fn chapter_index(state: &HarnessState, chapter_number: i32) -> Option<usize> {
    state
        .chapters
        .iter()
        .position(|chapter| chapter.chapter_number == chapter_number)
}

fn resolve_artifacts_root(state_path: &Path, state: &HarnessState) -> PathBuf {
    let parent = state_path.parent().unwrap_or_else(|| Path::new("."));
    parent.join(&state.artifacts_dir)
}

/// Maximum number of item lines the "Threads to advance" directive block may
/// carry before it collapses the remainder into a single overflow note.
const THREADS_TO_ADVANCE_MAX_LINES: usize = 8;
/// Char-boundary-safe truncation width applied to every directive-block line.
const THREADS_TO_ADVANCE_LINE_WIDTH: usize = 160;

/// Build the "## Threads to advance" directive block shared by both agent-brief
/// builders (host-assembled and MCP-pull). Active threads render first in their
/// existing order, then promises whose urgency is `due`, `overdue`, or `soon`
/// (in that order); `watch`/`resolved` promises are excluded. The block caps at
/// [`THREADS_TO_ADVANCE_MAX_LINES`] item lines and, when more candidates exist,
/// appends exactly one `+N more in context` line. Every line is truncated to
/// [`THREADS_TO_ADVANCE_LINE_WIDTH`] chars on a char boundary.
///
/// Returns `None` when there are zero active threads AND zero due/overdue/soon
/// promises, so the caller omits the header entirely rather than emitting an
/// empty block.
fn format_threads_to_advance(
    active_threads: &[ActiveThreadSummary],
    promises_due: &[NarrativePromiseDueSummary],
) -> Option<String> {
    let promise_order = |urgency: &str| match urgency {
        "due" => Some(0u8),
        "overdue" => Some(1u8),
        "soon" => Some(2u8),
        _ => None,
    };

    let mut candidates: Vec<String> = Vec::new();
    for thread in active_threads {
        candidates.push(format!(
            "- [{}] {} — {}",
            thread.kind, thread.name, thread.statement
        ));
    }
    let mut relevant_promises: Vec<&NarrativePromiseDueSummary> = promises_due
        .iter()
        .filter(|promise| promise_order(promise.urgency.as_str()).is_some())
        .collect();
    // Stable sort by urgency rank (due < overdue < soon); ties keep source order.
    relevant_promises
        .sort_by_key(|promise| promise_order(promise.urgency.as_str()).unwrap_or(u8::MAX));
    for promise in relevant_promises {
        candidates.push(format!(
            "- [promise/{}] {} ({})",
            promise.urgency, promise.description, promise.urgency
        ));
    }

    if candidates.is_empty() {
        return None;
    }

    let total = candidates.len();
    let mut lines: Vec<String> = candidates
        .into_iter()
        .take(THREADS_TO_ADVANCE_MAX_LINES)
        .map(|line| truncate_on_char_boundary(&line, THREADS_TO_ADVANCE_LINE_WIDTH))
        .collect();
    if total > THREADS_TO_ADVANCE_MAX_LINES {
        lines.push(format!(
            "+{} more in context",
            total - THREADS_TO_ADVANCE_MAX_LINES
        ));
    }

    let mut block = String::from("## Threads to advance\n");
    block.push_str(&lines.join("\n"));
    Some(block)
}

/// Truncate `input` to at most `max_chars` characters, never splitting a
/// multibyte char. Returns the input unchanged when it already fits.
fn truncate_on_char_boundary(input: &str, max_chars: usize) -> String {
    if input.chars().count() <= max_chars {
        return input.to_string();
    }
    input.chars().take(max_chars).collect()
}

fn render_directives(directives: &[String]) -> String {
    if directives.is_empty() {
        "- none".to_string()
    } else {
        directives
            .iter()
            .map(|directive| format!("- {directive}"))
            .collect::<Vec<_>>()
            .join("\n")
    }
}

fn parse_model_json<T>(raw: &str) -> Result<T>
where
    T: serde::de::DeserializeOwned,
{
    let trimmed = raw.trim();
    let candidate = if let Some(inner) = trimmed.strip_prefix("```json") {
        inner
            .trim()
            .strip_suffix("```")
            .map(str::trim)
            .unwrap_or(inner.trim())
    } else if let Some(inner) = trimmed.strip_prefix("```") {
        inner
            .trim()
            .strip_suffix("```")
            .map(str::trim)
            .unwrap_or(inner.trim())
    } else {
        trimmed
    };
    // Fast path: the candidate is already a clean JSON document.
    match serde_json::from_str(candidate) {
        Ok(value) => Ok(value),
        Err(direct_err) => {
            // grok-4.5 (and any narrating agent CLI) prepends prose before the
            // JSON payload, which trails the narration (BUG 2). Recover the last
            // balanced top-level object and retry. If no object exists this is
            // genuinely JSON-free output, so preserve the original error string.
            match spindle_core::model_output::extract_trailing_json_object(candidate) {
                Some(object) => {
                    let value =
                        serde_json::from_str(object).context("model output was not valid JSON")?;
                    tracing::debug!(
                        "recovered trailing JSON object from narration-wrapped model output"
                    );
                    Ok(value)
                }
                None => Err(direct_err).context("model output was not valid JSON"),
            }
        }
    }
}

fn validate_scene_package(
    package: &GeneratedScenePackage,
    scene: &crate::state::SceneState,
) -> Result<GeneratedScenePackage> {
    if package.full_text.trim().is_empty() {
        anyhow::bail!(
            "generated package for scene {} has empty full_text",
            scene.scene_order
        );
    }
    if package.summary.trim().is_empty() {
        anyhow::bail!(
            "generated package for scene {} has empty summary",
            scene.scene_order
        );
    }
    let allowed_characters = scene
        .character_ids
        .iter()
        .map(String::as_str)
        .collect::<BTreeSet<_>>();
    for entry in &package.character_states {
        if !allowed_characters.contains(entry.character_id.as_str()) {
            anyhow::bail!(
                "generated package references unknown character_id {} in character_states",
                entry.character_id
            );
        }
    }
    for entry in &package.relationship_updates {
        if !allowed_characters.contains(entry.character_a_id.as_str())
            || !allowed_characters.contains(entry.character_b_id.as_str())
        {
            anyhow::bail!(
                "generated package references unknown character ids in relationship_updates"
            );
        }
    }
    Ok(package.clone())
}

fn validate_summary_package(
    package: GeneratedChapterSummaryPackage,
) -> Result<GeneratedChapterSummaryPackage> {
    if package.summary.trim().is_empty() {
        anyhow::bail!("generated chapter summary has empty summary");
    }
    Ok(package)
}

fn validate_scene_artifact_identity(
    artifact: &SceneGenerationArtifact,
    chapter_number: i32,
    scene_order: i32,
) -> Result<()> {
    if artifact.chapter_number != chapter_number || artifact.scene_order != scene_order {
        anyhow::bail!(
            "scene artifact is for chapter {} scene {}, expected chapter {} scene {}",
            artifact.chapter_number,
            artifact.scene_order,
            chapter_number,
            scene_order
        );
    }
    Ok(())
}

fn validate_summary_artifact_identity(
    artifact: &ChapterSummaryArtifact,
    chapter_number: i32,
) -> Result<()> {
    if artifact.chapter_number != chapter_number {
        anyhow::bail!(
            "summary artifact is for chapter {}, expected chapter {}",
            artifact.chapter_number,
            chapter_number
        );
    }
    Ok(())
}

fn commit_output_has_errors(output: &spindle_core::models::CommitSceneChangesOutput) -> bool {
    output
        .character_states
        .iter()
        .any(|item| item.error.is_some())
        || output
            .canonical_facts
            .iter()
            .any(|item| item.error.is_some())
        || output
            .relationship_updates
            .iter()
            .any(|item| item.error.is_some())
}

fn commit_error_summary(output: &spindle_core::models::CommitSceneChangesOutput) -> String {
    let mut errors = Vec::new();
    for item in &output.character_states {
        if let Some(error) = item.error.as_deref() {
            errors.push(format!("character_state {}: {}", item.character_id, error));
        }
    }
    for item in &output.canonical_facts {
        if let Some(error) = item.error.as_deref() {
            errors.push(format!(
                "canonical_fact {}:{}: {}",
                item.fact_type, item.key, error
            ));
        }
    }
    for item in &output.relationship_updates {
        if let Some(error) = item.error.as_deref() {
            errors.push(format!(
                "relationship {} -> {}: {}",
                item.character_a_id, item.character_b_id, error
            ));
        }
    }
    if errors.is_empty() {
        "no item-level errors were reported".to_string()
    } else {
        errors.join("; ")
    }
}

fn sample_checkpoint_scene_ids(
    state: &HarnessState,
    start_chapter: i32,
    end_chapter: i32,
) -> Result<Vec<String>> {
    let mut candidates = Vec::new();
    let selected_chapters = [
        start_chapter,
        start_chapter + ((end_chapter - start_chapter) / 2),
        end_chapter,
    ];
    let mut seen = BTreeSet::new();
    for chapter_number in selected_chapters {
        if !seen.insert(chapter_number) {
            continue;
        }
        let chapter = state
            .chapters
            .iter()
            .find(|chapter| chapter.chapter_number == chapter_number)
            .with_context(|| format!("checkpoint chapter {} missing from state", chapter_number))?;
        let scene = if chapter_number == end_chapter {
            chapter.scenes.last()
        } else {
            chapter.scenes.first()
        }
        .with_context(|| format!("checkpoint chapter {} has no scenes", chapter_number))?;
        let scene_id = scene.scene_id.clone().with_context(|| {
            format!(
                "checkpoint chapter {} scene {} has no scene_id",
                chapter_number, scene.scene_order
            )
        })?;
        candidates.push(scene_id);
    }
    Ok(candidates)
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::mcp::SceneContextEnvelope;
    use crate::state::{ChapterState, ChapterStatus, SceneState};
    use spindle_core::models::{
        ActiveThreadSummary, AgencyCheckSummary, ContentRating, LocationSummary,
        NarrativePromiseDueSummary, ReaderContract, SceneContextBudgetMeta, SceneContextNovelLayer,
        SceneContextSceneLayer, StoryPlacement, WorldStateSummary,
    };

    #[test]
    fn parse_model_json_tolerates_grok_narration_before_the_payload() {
        // grok-4.5 narrates before/between tool calls and places the JSON
        // document at the tail. Feeding the whole concatenation to serde would
        // fail with `expected value at line 1 column 1`; parse_model_json must
        // recover the trailing object (BUG 2).
        let raw = "I'll pull Spindle canon first, then draft the scene.\n\
             Calling search_bible for the Ash Gate.\n\n\
             {\"full_text\":\"Mara stood watch at the Ash Gate.\",\"summary\":\"Mara watch\",\"tone\":\"grim\"}";
        let package: GeneratedScenePackage =
            parse_model_json(raw).expect("grok narration + trailing JSON must parse");
        assert_eq!(package.full_text, "Mara stood watch at the Ash Gate.");
        assert_eq!(package.summary, "Mara watch");
        assert_eq!(package.tone.as_deref(), Some("grim"));
    }

    #[test]
    fn parse_model_json_still_errors_on_json_free_output() {
        // Genuinely JSON-free output must keep failing with the existing error
        // string (the salvage only fires when a balanced object exists).
        let err = parse_model_json::<GeneratedScenePackage>(
            "I'll pull Spindle canon first. No JSON here at all.",
        )
        .expect_err("json-free output must still error");
        assert!(
            err.to_string().contains("model output was not valid JSON"),
            "unexpected error: {err}"
        );
    }

    #[test]
    fn parse_model_json_accepts_clean_json_unchanged() {
        let raw = "{\"full_text\":\"clean\",\"summary\":\"s\"}";
        let package: GeneratedScenePackage =
            parse_model_json(raw).expect("clean JSON must still parse");
        assert_eq!(package.full_text, "clean");
    }

    fn sample_state() -> HarnessState {
        HarnessState {
            project_id: "project:test".to_string(),
            active_branch_id: "branch:main".to_string(),
            book_number: 1,
            range: crate::state::ChapterRange {
                start_chapter: 1,
                end_chapter: 1,
            },
            checkpoint_interval: 1,
            last_checkpoint_end_chapter: 0,
            artifacts_dir: "artifacts".to_string(),
            editorial_directives: vec!["Keep the voice sharp.".to_string()],
            mining_policy: None,
            max_revise_attempts: None,
            checkpoint_policy: None,
            replan_policy: None,
            draft_mode: None,
            resolved_editorial: None,
            editorial_controller_path: None,
            chapters: Vec::new(),
            checkpoint_history: Vec::new(),
        }
    }

    fn sample_chapter() -> ChapterState {
        ChapterState {
            chapter_number: 1,
            planned: true,
            synopsis: "A first turn in the casino.".to_string(),
            pov_character_id: Some("character:dave".to_string()),
            status: ChapterStatus::Pending,
            scenes: Vec::new(),
            summary_saved: false,
            summary_artifact_path: None,
            replan_status: None,
            replan_detail: None,
        }
    }

    fn sample_scene() -> SceneState {
        SceneState {
            scene_order: 1,
            character_ids: vec!["character:dave".to_string(), "character:ricky".to_string()],
            location_id: "location:vegas-strip".to_string(),
            content_rating: ContentRating::Mature,
            tone: Some("tense comic dread".to_string()),
            source_path: None,
            phase: ScenePhase::Pending,
            scene_id: None,
            scene_artifact_path: None,
            draft_diagnostics: None,
            blocked_reason: None,
            research_required: Some(true),
            research_tags: vec!["1970s-vegas".to_string()],
            explicit_query: None,
            research_pack_empty: false,
            research_tags_matched: true,
            mine_status: None,
            mine_detail: None,
            verify_status: None,
            verify_detail: None,
            revise_attempts: 0,
            last_finding_fingerprint: None,
            revision_directives: None,
        }
    }

    fn thread(kind: &str, name: &str, statement: &str) -> ActiveThreadSummary {
        ActiveThreadSummary {
            id: format!("{kind}:{name}"),
            kind: kind.to_string(),
            name: name.to_string(),
            statement: statement.to_string(),
            status: String::new(),
            next_expectation: None,
        }
    }

    fn promise(description: &str, urgency: &str) -> NarrativePromiseDueSummary {
        NarrativePromiseDueSummary {
            narrative_promise_id: format!("promise:{description}"),
            promise_type: "setup".to_string(),
            description: description.to_string(),
            status: "open".to_string(),
            planted_at: StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                note: None,
            },
            planned_payoff: None,
            urgency: urgency.to_string(),
            chapters_since_plant: 2,
            notes: Vec::new(),
        }
    }

    fn sample_envelope(
        active_threads: Vec<ActiveThreadSummary>,
        promises_due: Vec<NarrativePromiseDueSummary>,
    ) -> SceneContextEnvelope {
        SceneContextEnvelope {
            hard_constraints: Vec::new(),
            canonical_facts: Vec::new(),
            standards: "house standards".to_string(),
            novel: SceneContextNovelLayer {
                reader_contract: ReaderContract {
                    promise: "a tense casino noir".to_string(),
                    style_notes: Vec::new(),
                    boundaries: Vec::new(),
                },
                style_directive: None,
                world_rules: Vec::new(),
                subjects: Vec::new(),
                active_style_profile_id: None,
                system_overlays: Vec::new(),
                timeline_briefing: Vec::new(),
                future_knowledge_briefing: Vec::new(),
                pacing_directives: Vec::new(),
                realized_intensity_trend: None,
                narrative_promises_due: promises_due,
                knowledge_briefing: Vec::new(),
                semantic_references: Vec::new(),
                economy_briefing: Vec::new(),
                active_threads,
                previous_scene_tail: None,
                recent_chapter_prose: Vec::new(),
            },
            scene: SceneContextSceneLayer {
                location: LocationSummary {
                    location_id: "location:vegas-strip".to_string(),
                    name: "The Strip".to_string(),
                    kind: "district".to_string(),
                    realm: None,
                    summary: "Neon and desperation.".to_string(),
                },
                world_state: WorldStateSummary {
                    controlling_faction: None,
                    status: None,
                    prosperity: None,
                    stability: None,
                    threat_level: None,
                    sensory_details: Vec::new(),
                },
                characters: Vec::new(),
                relationships: Vec::new(),
                agency_check: AgencyCheckSummary {
                    protagonist_character_id: None,
                    scenes_since_active_choice: 0,
                    needs_active_choice: false,
                    warning: None,
                },
            },
            budget: SceneContextBudgetMeta {
                estimated_tokens: 0,
                token_budget: None,
                novel_layer_truncated: false,
            },
            compact_shelf_digest: None,
            voice_samples: Vec::new(),
            scene_negatives: Vec::new(),
        }
    }

    /// Pull the "## Threads to advance" block (header through the last consecutive
    /// bullet line) out of an assembled prompt, for byte-equality assertions.
    fn extract_threads_block(prompt: &str) -> Option<String> {
        let start = prompt.find("## Threads to advance")?;
        let tail = &prompt[start..];
        let mut end = tail.len();
        let mut seen_header = false;
        for (offset, line) in line_spans(tail) {
            if !seen_header {
                seen_header = true;
                continue;
            }
            if line.starts_with("- ") || line.starts_with("+") {
                continue;
            }
            end = offset;
            break;
        }
        Some(tail[..end].trim_end().to_string())
    }

    /// Yield (byte offset of line start, line without trailing newline).
    fn line_spans(text: &str) -> Vec<(usize, &str)> {
        let mut spans = Vec::new();
        let mut offset = 0;
        for line in text.split_inclusive('\n') {
            spans.push((offset, line.trim_end_matches('\n')));
            offset += line.len();
        }
        spans
    }

    #[test]
    fn threads_block_absent_when_no_threads_and_no_due_promises() {
        // Watch-urgency promises must not trigger the block.
        let promises = vec![promise("A slow-burn romance", "watch")];
        assert!(format_threads_to_advance(&[], &promises).is_none());
        assert!(format_threads_to_advance(&[], &[]).is_none());
    }

    #[test]
    fn host_prompt_embeds_compact_shelf_digest_and_style_hooks() {
        use spindle_core::style::antislop::{
            CompactShelfDigest, CompactShelfEntry, SceneNegative, Severity, ShelfLimit, VoiceSample,
        };

        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope.compact_shelf_digest = Some(CompactShelfDigest {
            pack_id: "fiction.default".into(),
            pack_version: "0.1.1".into(),
            catalog_uri: "bible://references/anti-slop".into(),
            profile: None,
            rewrite_max_passes: 2,
            shelves: vec![CompactShelfEntry {
                id: "solitary_fade".into(),
                severity: Severity::Soft,
                default_limit: ShelfLimit::Label("advisory_cluster".into()),
                limit_scope: "scene".into(),
                enabled: true,
                profile_overlay: None,
            }],
        });
        envelope.voice_samples = vec![VoiceSample {
            speaker: "narrator".into(),
            excerpt: "Name the tool, not the mood.".into(),
            source: "style_profile.do_rules".into(),
        }];
        envelope.scene_negatives = vec![SceneNegative {
            shelf_id: Some("emotion_cocktail".into()),
            note: "a mix of relief and dread".into(),
            source: "style_profile.avoid_rules".into(),
        }];

        let prompt = assemble_host_scene_prompt(
            &state,
            &chapter,
            &scene,
            "chapter briefing markdown",
            &envelope,
            "scene-writer skill text",
            String::new(),
        )
        .expect("host prompt assembles");

        assert!(prompt.contains("compact_shelf_digest"));
        assert!(prompt.contains("solitary_fade"));
        assert!(prompt.contains("voice_samples"));
        assert!(prompt.contains("Name the tool, not the mood."));
        assert!(prompt.contains("scene_negatives"));
        assert!(prompt.contains("emotion_cocktail"));
        assert!(prompt.contains("Rewrite-from-beats"));
        assert!(!prompt.contains("paraphrase-humanize") || prompt.contains("do not paraphrase"));
    }

    #[test]
    fn revision_directives_use_rewrite_from_beats_on_hard_anti_slop() {
        let findings = vec![
            (
                "anti_slop".to_string(),
                "hard shelf `emotion_cocktail` over limit".to_string(),
            ),
            ("tone_consistency".to_string(), "tone drifted".to_string()),
        ];
        let block = render_revision_directives(&findings, false);
        assert!(block.contains("## Revision directives"));
        assert!(block.contains("[anti_slop]"));
        assert!(block.contains("emotion_cocktail"));
        assert!(
            block.contains("from the scene beat") || block.contains("Rewrite from the scene beat")
        );
        assert!(
            block.contains("paraphrase"),
            "must forbid paraphrase-humanizer: {block}"
        );
        assert!(block.contains("Re-lint"));
        assert!(block.contains("residuals"));
        assert!(!block.contains("humanize the sentence"));
        assert!(!block.contains("BLUF"));
        assert!(!block.contains("Flesch"));
    }

    #[test]
    fn residual_detail_surfaces_hard_anti_slop_only() {
        assert_eq!(
            residual_anti_slop_detail(&[("tone_consistency".into(), "x".into())]),
            "anti_slop residuals: none"
        );
        let detail = residual_anti_slop_detail(&[(
            "anti_slop".into(),
            "hard shelf `fishing_ending` over limit".into(),
        )]);
        assert!(detail.contains("fishing_ending"));
        assert!(detail.contains("anti_slop residuals"));
    }

    #[test]
    fn revision_directives_emit_raw_prose_contract_when_decoupled() {
        let findings = vec![(
            "style_compliance".to_string(),
            "fade to black detected".to_string(),
        )];
        let legacy = render_revision_directives(&findings, false);
        assert!(legacy.contains("strict JSON package"));
        assert!(!legacy.contains("ONLY raw UTF-8 scene prose"));

        let decoupled = render_revision_directives(&findings, true);
        assert!(decoupled.contains("ONLY raw UTF-8 scene prose"));
        assert!(!decoupled.contains("strict JSON package"));
        assert!(decoupled.contains("[style_compliance] fade to black detected"));
    }

    #[test]
    fn host_prompt_carries_threads_block_after_directives_before_manifest() {
        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let envelope = sample_envelope(
            vec![
                thread("theme", "Sunk Cost", "Every chip doubles the lie."),
                thread("conflict", "Dave vs the House", "The pit boss is onto him."),
            ],
            vec![promise("Ricky's debt comes due", "due")],
        );

        let prompt = assemble_host_scene_prompt(
            &state,
            &chapter,
            &scene,
            "chapter briefing markdown",
            &envelope,
            "scene-writer skill text",
            String::new(),
        )
        .expect("host prompt assembles");

        assert!(prompt.contains("## Threads to advance"));
        assert!(prompt.contains("Sunk Cost"));
        assert!(prompt.contains("Dave vs the House"));
        assert!(prompt.contains("Ricky's debt comes due"));

        let block_pos = prompt.find("## Threads to advance").unwrap();
        let directives_pos = prompt.find("Editorial directives:").unwrap();
        let manifest_pos = prompt.find("Scene manifest:").unwrap();
        assert!(
            directives_pos < block_pos,
            "block must follow the editorial directives"
        );
        assert!(
            block_pos < manifest_pos,
            "block must precede the scene manifest JSON"
        );
    }

    #[test]
    fn mcp_pull_prompt_carries_threads_block_after_directives_before_manifest() {
        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let active_threads = vec![
            thread("theme", "Sunk Cost", "Every chip doubles the lie."),
            thread("conflict", "Dave vs the House", "The pit boss is onto him."),
        ];
        let promises = vec![promise("Ricky's debt comes due", "due")];

        let prompt =
            build_scene_mcp_pull_prompt(&state, &chapter, &scene, None, &active_threads, &promises)
                .expect("pull prompt assembles");

        assert!(prompt.contains("## Threads to advance"));
        assert!(prompt.contains("Sunk Cost"));
        assert!(prompt.contains("Ricky's debt comes due"));

        let block_pos = prompt.find("## Threads to advance").unwrap();
        let directives_pos = prompt.find("Editorial directives:").unwrap();
        let manifest_pos = prompt.find("Scene manifest:").unwrap();
        assert!(directives_pos < block_pos);
        assert!(block_pos < manifest_pos);
    }

    #[test]
    fn threads_block_absent_from_both_paths_when_empty() {
        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let watch_only = vec![promise("A slow-burn romance", "watch")];
        let envelope = sample_envelope(Vec::new(), watch_only.clone());

        let host = assemble_host_scene_prompt(
            &state,
            &chapter,
            &scene,
            "chapter briefing markdown",
            &envelope,
            "scene-writer skill text",
            String::new(),
        )
        .unwrap();
        let pull =
            build_scene_mcp_pull_prompt(&state, &chapter, &scene, None, &[], &watch_only).unwrap();

        assert!(!host.contains("## Threads to advance"));
        assert!(!pull.contains("## Threads to advance"));
    }

    #[test]
    fn threads_block_caps_at_eight_lines_with_overflow_note_and_multibyte_safe_truncation() {
        // 10 threads + 3 due promises = 13 candidates. Cap 8, then "+5 more".
        // The first thread's statement is built so that after the "- [theme]
        // First — " prefix (18 chars) a run of multibyte '★' straddles the
        // 160-char truncation frontier: char 159 (last kept) and char 160
        // (first dropped) are both '★', so a naive byte-index slice at 160
        // would split the multibyte char and panic.
        let mut long_statement = "y".repeat(140);
        long_statement.push_str("★★★★★");
        long_statement.push_str(&"z".repeat(60));
        let mut threads = vec![thread("theme", "First", &long_statement)];
        for i in 2..=10 {
            threads.push(thread("plot_line", &format!("T{i}"), "short"));
        }
        let promises = vec![
            promise("Overdue payoff", "overdue"),
            promise("Due payoff", "due"),
            promise("Soon payoff", "soon"),
        ];

        let block = format_threads_to_advance(&threads, &promises).expect("block present");
        let item_lines: Vec<&str> = block
            .lines()
            .filter(|line| line.starts_with("- "))
            .collect();
        assert_eq!(item_lines.len(), 8, "exactly 8 item lines");
        assert!(
            block.contains("+5 more in context"),
            "overflow note for the 5 dropped candidates"
        );

        // Every line is char-boundary-safe truncated to at most 160 chars.
        for line in &item_lines {
            assert!(
                line.chars().count() <= 160,
                "line exceeded 160 chars: {line}"
            );
        }
        // The long first line is truncated to exactly 160 chars and lands on a
        // whole multibyte '★', proving no byte-boundary split occurred.
        let long_line = item_lines[0];
        assert_eq!(long_line.chars().count(), 160);
        assert_eq!(long_line.chars().last(), Some('★'));
    }

    #[test]
    fn shared_formatter_produces_byte_identical_block_in_both_paths() {
        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let active_threads = vec![
            thread("theme", "Sunk Cost", "Every chip doubles the lie."),
            thread("motif", "The Red Seven", "A number that keeps recurring."),
        ];
        let promises = vec![
            promise("Ricky's debt comes due", "due"),
            promise("The marker is called", "overdue"),
        ];
        let envelope = sample_envelope(active_threads.clone(), promises.clone());

        let host = assemble_host_scene_prompt(
            &state,
            &chapter,
            &scene,
            "chapter briefing markdown",
            &envelope,
            "scene-writer skill text",
            String::new(),
        )
        .unwrap();
        let pull =
            build_scene_mcp_pull_prompt(&state, &chapter, &scene, None, &active_threads, &promises)
                .unwrap();

        let host_block = extract_threads_block(&host).expect("host block present");
        let pull_block = extract_threads_block(&pull).expect("pull block present");
        assert_eq!(
            host_block.as_bytes(),
            pull_block.as_bytes(),
            "the shared formatter must yield a byte-identical block in both paths"
        );
    }

    #[test]
    fn mcp_pull_scene_prompt_is_compact_and_context_seeking() {
        let state = HarnessState {
            project_id: "project:test".to_string(),
            active_branch_id: "branch:main".to_string(),
            book_number: 1,
            range: crate::state::ChapterRange {
                start_chapter: 1,
                end_chapter: 1,
            },
            checkpoint_interval: 1,
            last_checkpoint_end_chapter: 0,
            artifacts_dir: "artifacts".to_string(),
            editorial_directives: vec!["Keep the voice sharp.".to_string()],
            mining_policy: None,
            max_revise_attempts: None,
            checkpoint_policy: None,
            replan_policy: None,
            draft_mode: None,
            resolved_editorial: None,
            editorial_controller_path: None,
            chapters: Vec::new(),
            checkpoint_history: Vec::new(),
        };
        let chapter = ChapterState {
            chapter_number: 1,
            planned: true,
            synopsis: "A first turn in the casino.".to_string(),
            pov_character_id: Some("character:dave".to_string()),
            status: ChapterStatus::Pending,
            scenes: Vec::new(),
            summary_saved: false,
            summary_artifact_path: None,
            replan_status: None,
            replan_detail: None,
        };
        let scene = SceneState {
            scene_order: 1,
            character_ids: vec!["character:dave".to_string(), "character:ricky".to_string()],
            location_id: "location:vegas-strip".to_string(),
            content_rating: ContentRating::Mature,
            tone: Some("tense comic dread".to_string()),
            source_path: None,
            phase: ScenePhase::Pending,
            scene_id: None,
            scene_artifact_path: None,
            draft_diagnostics: None,
            blocked_reason: None,
            research_required: Some(true),
            research_tags: vec!["1970s-vegas".to_string()],
            explicit_query: None,
            research_pack_empty: false,
            research_tags_matched: true,
            mine_status: None,
            mine_detail: None,
            verify_status: None,
            verify_detail: None,
            revise_attempts: 0,
            last_finding_fingerprint: None,
            revision_directives: None,
        };

        let prompt = build_scene_mcp_pull_prompt(&state, &chapter, &scene, None, &[], &[]).unwrap();

        assert!(
            prompt.len() < 6_000,
            "prompt was too large: {}",
            prompt.len()
        );
        assert!(prompt.contains("fiction for a book project"));
        assert!(prompt.contains("\"project_id\": \"project:test\""));
        assert!(prompt.contains("get_chapter_briefing"));
        assert!(prompt.contains("get_scene_context"));
        assert!(prompt.contains("compact_shelf_digest"));
        assert!(prompt.contains("voice_samples"));
        assert!(prompt.contains("scene_negatives"));
        assert!(prompt.contains("research_pack_for_scene"));
        assert!(!prompt.contains("Scene context envelope:"));
        assert!(!prompt.contains("Scene-writer skill guidance:"));
    }

    // -- Pull-path threads fetch (T-110 asymmetry fix) --------------------
    //
    // The pull path cannot be exercised end-to-end because `McpHarnessClient`
    // is a concrete struct wrapping a live MCP transport with no trait seam to
    // fake `get_scene_context` (see the report). The testable seams are the two
    // pure helpers the pull path is built on: the sections request it issues,
    // and the "response/error -> (threads, promises)" projection that feeds the
    // shared formatter. These tests pin sections-minimality (test 2), the
    // success projection that lets the block render (test 1), and the
    // fetch-failure tolerance that yields empty slices (test 3).

    #[test]
    fn pull_path_requests_only_active_threads_and_promises_due_sections() {
        // Sections-minimality: the fetch names exactly the two sections we
        // need and nothing else, so the payload stays small.
        let sections = pull_path_threads_sections();
        assert_eq!(
            sections,
            vec![
                "active_threads".to_string(),
                "narrative_promises_due".to_string()
            ],
            "pull-path scene-context fetch must request only the two threads sections"
        );
    }

    #[test]
    fn pull_path_threads_projection_surfaces_threads_and_promises_on_success() {
        // Success flow: a scene context carrying 1 active thread + 1 due
        // promise projects to non-empty slices, so the shared formatter (and
        // therefore the pull prompt) renders the "## Threads to advance" block.
        let envelope = sample_envelope(
            vec![thread("theme", "Sunk Cost", "Every chip doubles the lie.")],
            vec![promise("Ricky's debt comes due", "due")],
        );

        let (threads, promises) = pull_path_threads_from_result(Ok(envelope));
        assert_eq!(threads.len(), 1);
        assert_eq!(promises.len(), 1);

        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let prompt =
            build_scene_mcp_pull_prompt(&state, &chapter, &scene, None, &threads, &promises)
                .expect("pull prompt assembles");
        assert!(prompt.contains("## Threads to advance"));
        assert!(prompt.contains("Sunk Cost"));
        assert!(prompt.contains("Ricky's debt comes due"));
    }

    #[test]
    fn pull_path_threads_projection_tolerates_fetch_failure_with_empty_slices() {
        // Fetch-failure tolerance: a fetch error yields empty slices (no
        // propagation), so the pull prompt still builds without the block.
        let (threads, promises) =
            pull_path_threads_from_result(Err(anyhow::anyhow!("scene context fetch failed")));
        assert!(threads.is_empty());
        assert!(promises.is_empty());

        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let prompt =
            build_scene_mcp_pull_prompt(&state, &chapter, &scene, None, &threads, &promises)
                .expect("pull prompt still assembles after a failed fetch");
        assert!(!prompt.contains("## Threads to advance"));
    }

    #[test]
    fn host_prompt_carries_hard_constraints_untruncated_when_briefing_compacts_them() {
        use spindle_core::models::HardConstraint;

        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        let secret_statement = format!(
            "Fact: Dave skimmed the Bellagio vault ({})",
            "detail-".repeat(40)
        );
        let time_statement = "Day 14, 02:15 AM — 3 hours after the pit shift changed.".to_string();
        let wealth_statement =
            "Current tracked quantities:\n- character:dave bankroll: destitute, 12 USD".to_string();
        envelope.hard_constraints = vec![
            HardConstraint {
                id: "[IN-WORLD TIME]".to_string(),
                statement: time_statement.clone(),
            },
            HardConstraint {
                id: "[WEALTH/STATE]".to_string(),
                statement: wealth_statement.clone(),
            },
            HardConstraint {
                id: "[SECRETS IN PLAY]".to_string(),
                statement: secret_statement.clone(),
            },
        ];

        // Simulate a budget-pressured chapter briefing whose hard constraints were
        // compacted/omitted.
        let truncated_briefing = "# Chapter Briefing\n\n## Hard constraints\n- **briefing_constraints_compacted**: Constraint statements omitted; increase budget_tokens for full details.";
        let prompt = assemble_host_scene_prompt(
            &state,
            &chapter,
            &scene,
            truncated_briefing,
            &envelope,
            "scene-writer skill text",
            String::new(),
        )
        .expect("host prompt assembles");

        assert!(prompt.contains("Hard constraints (non-truncatable):"));
        assert!(prompt.contains("[IN-WORLD TIME]"));
        assert!(prompt.contains(&time_statement));
        assert!(prompt.contains("[WEALTH/STATE]"));
        assert!(prompt.contains(&wealth_statement));
        assert!(prompt.contains("[SECRETS IN PLAY]"));
        assert!(prompt.contains(&secret_statement));
    }

    #[test]
    fn host_path_scene_context_sections_excludes_standards_and_prevents_duplicate_skill() {
        let sections = host_path_scene_context_sections();
        let input = GetSceneContextInput {
            project_id: "project:test".to_string(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec!["character:dave".to_string()],
            max_character_count: None,
            location_id: "location:vegas-strip".to_string(),
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: Some(sections),
        };
        assert!(
            !input.wants_standards(),
            "host-path get_scene_context must not request standards"
        );
        assert!(input.wants_novel_section("world_rules"));
        assert!(input.wants_novel_section("narrative_promises_due"));
        assert!(input.wants_scene_section("characters"));
        assert!(input.wants_scene_section("relationships"));

        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        let skill_marker = "UNIQUE_SCENE_WRITER_SKILL_BODY_MARKER";
        envelope.standards = format!("header\n\n{skill_marker}");

        let prompt = assemble_host_scene_prompt(
            &state,
            &chapter,
            &scene,
            "chapter briefing markdown",
            &envelope,
            skill_marker,
            String::new(),
        )
        .expect("host prompt assembles");

        assert_eq!(
            prompt.matches(skill_marker).count(),
            1,
            "scene-writer skill text must appear at most once in the drafter prompt"
        );
    }

    #[test]
    fn max_chapter_content_rating_picks_strictest_scene_rating() {
        let mut chapter = sample_chapter();
        let mut s1 = sample_scene();
        s1.scene_order = 1;
        s1.content_rating = ContentRating::General;
        let mut s2 = sample_scene();
        s2.scene_order = 2;
        s2.content_rating = ContentRating::Explicit;
        let mut s3 = sample_scene();
        s3.scene_order = 3;
        s3.content_rating = ContentRating::Mature;
        chapter.scenes = vec![s1, s2, s3];

        assert_eq!(
            max_chapter_content_rating(&chapter),
            Some(ContentRating::Explicit)
        );
    }

    #[test]
    fn deterministic_summary_fallback_synthesizes_from_non_prose_when_rating_not_cleared() {
        let dir = std::env::temp_dir().join(format!(
            "spindle-harness-summary-fallback-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let store = ArtifactStore::new(dir.clone());
        let mut chapter = sample_chapter();
        let mut scene1 = sample_scene();
        scene1.scene_order = 1;
        scene1.content_rating = ContentRating::Explicit;
        let rel_path = ArtifactStore::scene_relative_path(1, 1);
        scene1.scene_artifact_path = Some(rel_path.clone());

        let sensitive_prose = "SENSITIVE_EXPLICIT_PROSE_NEVER_SENT_TO_UNCLEARED_MODEL";
        let mut scene_artifact = SceneGenerationArtifact::new(
            1,
            1,
            "draft".to_string(),
            "explicit-agent".to_string(),
            Some("explicit".to_string()),
            "prompt".to_string(),
        );
        scene_artifact.package = Some(crate::artifacts::GeneratedScenePackage {
            full_text: sensitive_prose.to_string(),
            summary: "Dave reveals the ledger in the penthouse.".to_string(),
            tone: Some("tense".to_string()),
            character_states: Vec::new(),
            canonical_facts: Vec::new(),
            relationship_updates: Vec::new(),
            beats: vec![spindle_core::models::AnnotatedBeatInput {
                beat_type: "reveal".to_string(),
                summary: "The ledger names the casino owner.".to_string(),
            }],
            continuity_notes: vec!["The ledger stays in Dave's coat.".to_string()],
        });
        store.save_json(&rel_path, &scene_artifact).unwrap();
        chapter.scenes = vec![scene1];

        let clearance_err = anyhow::anyhow!(
            "route `draft` resolved to agent `default-draft`, which is not cleared for rating `explicit`"
        );
        assert!(is_summary_rating_clearance_error(&clearance_err));

        let package = synthesize_deterministic_summary_package(&store, &chapter).unwrap();
        assert!(package.summary.contains("Dave reveals the ledger"));
        assert!(!package.summary.contains(sensitive_prose));
        assert!(
            package
                .key_events
                .iter()
                .all(|event| !event.contains(sensitive_prose))
        );
        assert_eq!(
            package.arc_advances,
            vec!["Scene 1: The ledger stays in Dave's coat.".to_string()]
        );
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn decoupled_prose_prompt_renders_directors_card_chapter_prose_and_no_json_schema() {
        use spindle_core::models::{
            ChapterPlanBriefing, ChapterProseExcerpt, PlannedScene, RelationshipSummary,
            SystemOverlaySummary,
        };
        use spindle_core::style::{NarratorVoice, StyleDirective, antislop::VoiceSample};

        let mut state = sample_state();
        state.draft_mode = Some("decoupled_prose".to_string());
        let mut chapter = sample_chapter();
        let scene = sample_scene();
        chapter.scenes = vec![scene.clone()];

        let mut envelope = sample_envelope(
            vec![thread("conflict", "Pit Boss", "Louie suspects a skimmer.")],
            vec![],
        );
        envelope.novel.style_directive = Some(StyleDirective::assemble(
            "scifi-noir",
            "serial",
            "Sharp banter and brutal progression",
            vec!["Keep prose concrete and tactile".to_string()],
            vec!["No fade-to-black cuts".to_string()],
            Vec::new(),
            Some(NarratorVoice {
                pacing_feel: Some("snappy".to_string()),
                ..Default::default()
            }),
        ));
        envelope.novel.system_overlays.push(SystemOverlaySummary {
            system_name: "NeuroLink".to_string(),
            system_type: "hud".to_string(),
            visibility: "pov_only".to_string(),
            rules: "Overclocking costs stamina".to_string(),
            stats: vec!["Overclock: 2/3".to_string()],
        });
        envelope.voice_samples.push(VoiceSample {
            speaker: "Dave".to_string(),
            excerpt: "The tumbler smelled like gin and cheap alibis.".to_string(),
            source: "voice_anchor:1".to_string(),
        });
        envelope.scene.relationships.push(RelationshipSummary {
            relationship_id: "rel:1".to_string(),
            source_character_id: "character:dave".to_string(),
            target_character_id: "character:ricky".to_string(),
            relationship_type: "rival".to_string(),
            trust: 2,
            tension: 8,
            dynamics: vec!["owed blood debt".to_string()],
        });
        envelope
            .novel
            .recent_chapter_prose
            .push(ChapterProseExcerpt {
                scene_id: "scene:prev".to_string(),
                chapter_number: 1,
                scene_order: 1,
                prose: "Dave pocketed the cold chip before the elevator chimed.".to_string(),
                elided_reason: None,
                truncated: false,
            });

        let plan = ChapterPlanBriefing {
            synopsis: "Casino confrontation".to_string(),
            pov_character_id: Some("character:dave".to_string()),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![PlannedScene {
                scene_order: 1,
                summary: "Dave corners Ricky behind the cage.".to_string(),
                beat_structure: vec!["Pin Ricky".to_string(), "Extract the key".to_string()],
                character_ids: vec!["character:dave".to_string(), "character:ricky".to_string()],
                location_id: Some("location:vegas-strip".to_string()),
                content_rating: Some(ContentRating::Mature),
                purpose: "Force Ricky to flip before security arrives".to_string(),
                research_required: None,
                research_tags: Vec::new(),
                explicit_query: None,
            }],
        };

        let prompt =
            assemble_decoupled_prose_prompt(&state, &chapter, &scene, &envelope, Some(&plan), "")
                .expect("decoupled prose prompt assembles");

        assert!(prompt.contains("## DIRECTOR'S CARD"));
        assert!(prompt.contains("Dave corners Ricky behind the cage."));
        assert!(prompt.contains("owed blood debt"));
        assert!(prompt.contains("NeuroLink [stats: Overclock: 2/3]"));
        assert!(prompt.contains("## VOICE ANCHORS & ANTI-SLOP"));
        assert!(prompt.contains("> The tumbler smelled like gin and cheap alibis."));
        assert!(prompt.contains("## CHAPTER PROSE SO FAR"));
        assert!(prompt.contains("Dave pocketed the cold chip"));
        assert!(prompt.contains("Write the scene prose now."));
        assert!(!prompt.contains("Output schema:"));
        assert!(!prompt.contains("Return valid JSON only"));
        assert!(!prompt.contains("Scene-writer skill guidance:"));
    }

    #[test]
    fn decoupled_prose_prompt_respects_cross_rating_elision_in_recent_chapter_prose() {
        use spindle_core::models::ChapterProseExcerpt;

        let state = sample_state();
        let chapter = sample_chapter();
        let scene = sample_scene();
        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope
            .novel
            .recent_chapter_prose
            .push(ChapterProseExcerpt {
                scene_id: "scene:1".to_string(),
                chapter_number: 1,
                scene_order: 1,
                prose: "Dave and Mara closed the penthouse deal.".to_string(),
                elided_reason: Some("previous scene is explicit".to_string()),
                truncated: false,
            });

        let prompt = assemble_decoupled_prose_prompt(&state, &chapter, &scene, &envelope, None, "")
            .expect("prompt assembles");

        assert!(prompt.contains("[prose withheld — previous scene is explicit]"));
        assert!(prompt.contains("Summary: Dave and Mara closed the penthouse deal."));
    }

    #[test]
    fn strip_optional_prose_fence_preserves_plain_prose_and_unwraps_markdown_fence() {
        let plain = "Rain beat against the corrugated awning.\n\nShe stayed outside.";
        assert_eq!(strip_optional_prose_fence(plain), plain);

        let fenced = "```markdown\nRain beat against the awning.\n```\n";
        assert_eq!(
            strip_optional_prose_fence(fenced),
            "Rain beat against the awning."
        );
    }

    #[test]
    fn decoupled_extraction_prompt_excludes_full_text_from_schema_and_lists_allowed_ids() {
        let scene = sample_scene();
        let prompt = build_decoupled_extraction_prompt(
            1,
            2,
            &scene,
            "Dave slammed the briefcase shut.",
            &[],
            None,
            &[],
        );

        assert!(prompt.contains("Do NOT return or rewrite `full_text`"));
        assert!(prompt.contains("character:dave, character:ricky"));
        assert!(prompt.contains("location:vegas-strip"));
        assert!(prompt.contains("\"summary\":"));
        assert!(prompt.contains("1-4 concrete structural beats"));
        assert!(prompt.contains("Dave slammed the briefcase shut."));
        assert!(!prompt.contains("\"full_text\":"));
    }

    #[test]
    fn decoupled_extraction_prompt_renders_named_cast_roster_and_location_label() {
        use spindle_core::models::CharacterStateSummary;
        use std::collections::BTreeMap;

        let scene = sample_scene();
        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope.scene.characters.push(CharacterStateSummary {
            character_id: "character:dave".to_string(),
            name: "Dave".to_string(),
            role: "protagonist".to_string(),
            summary: String::new(),
            emotional_state: BTreeMap::new(),
            goals: Vec::new(),
            status: Vec::new(),
            notes: Vec::new(),
        });
        envelope.scene.characters.push(CharacterStateSummary {
            character_id: "character:ricky".to_string(),
            name: "Ricky".to_string(),
            role: "rival".to_string(),
            summary: String::new(),
            emotional_state: BTreeMap::new(),
            goals: Vec::new(),
            status: Vec::new(),
            notes: Vec::new(),
        });

        let cast_roster = format_extraction_cast_roster(&scene, &envelope);
        let location_label = format_extraction_location_label(&scene, &envelope);
        let prompt = build_decoupled_extraction_prompt(
            1,
            2,
            &scene,
            "Dave tossed the ledger onto Ricky's bunk.",
            &cast_roster,
            location_label.as_deref(),
            &[],
        );

        assert!(prompt.contains("Allowed location: The Strip (id: location:vegas-strip)"));
        assert!(prompt.contains("Dave (id: character:dave, role: protagonist)"));
        assert!(prompt.contains("Ricky (id: character:ricky, role: rival)"));
        assert!(prompt.contains("NEVER swap two character IDs"));
        assert!(!prompt.contains("- Allowed character_ids:"));
    }

    #[test]
    fn decoupled_extraction_repair_prompt_includes_previous_error_and_schema() {
        let scene = sample_scene();
        let base = build_decoupled_extraction_prompt(
            1,
            2,
            &scene,
            "Dave shut the valve.",
            &["Dave (id: character:dave, role: protagonist)".to_string()],
            Some("The Strip (id: location:vegas-strip)"),
            &[],
        );
        let repair = build_decoupled_extraction_repair_prompt(
            &base,
            "expected `,` or `}` at line 1 column 1571",
        );

        assert!(repair.contains("IMPORTANT RETRY CORRECTION"));
        assert!(repair.contains("expected `,` or `}` at line 1 column 1571"));
        assert!(repair.contains("Dave (id: character:dave, role: protagonist)"));
        assert!(repair.contains("\"canonical_facts\""));
    }

    #[test]
    fn should_preserve_revised_prose_artifact_only_when_matching_incomplete_decoupled_revision() {
        let directives = "## Revision directives\n- [temporal_coherence] Fix morning transition";
        let mut artifact = SceneGenerationArtifact::new(
            1,
            2,
            "draft".to_string(),
            "agent:venice-deepseek".to_string(),
            Some("explicit".to_string()),
            format!("Draft prompt\n\n{directives}"),
        );
        artifact.draft_mode = Some("decoupled_prose".to_string());
        artifact.plain_text_prose = Some("Revised explicit prose.".to_string());

        assert!(should_preserve_revised_prose_artifact(
            &artifact, directives
        ));

        // Wrong directives -> must regenerate
        assert!(!should_preserve_revised_prose_artifact(
            &artifact,
            "## Revision directives\n- [other] Different finding"
        ));

        // Legacy mode -> must regenerate
        let mut legacy = artifact.clone();
        legacy.draft_mode = None;
        assert!(!should_preserve_revised_prose_artifact(&legacy, directives));

        // Missing Pass-1 prose -> must regenerate
        let mut no_prose = artifact.clone();
        no_prose.plain_text_prose = None;
        assert!(!should_preserve_revised_prose_artifact(
            &no_prose, directives
        ));

        // Already packaged -> must regenerate on next revise attempt
        let mut packaged = artifact.clone();
        packaged.package = Some(GeneratedScenePackage {
            full_text: "Revised".to_string(),
            summary: "Summary".to_string(),
            tone: None,
            character_states: Vec::new(),
            canonical_facts: Vec::new(),
            relationship_updates: Vec::new(),
            beats: Vec::new(),
            continuity_notes: Vec::new(),
        });
        assert!(!should_preserve_revised_prose_artifact(
            &packaged, directives
        ));

        // Already saved draft -> must regenerate on next revise attempt
        let mut saved = artifact.clone();
        saved.save_draft_output = Some(spindle_core::models::SaveSceneDraftOutput {
            scene_id: "scene:2".to_string(),
            status: "saved".to_string(),
            draft_origin: "agent:venice-deepseek".to_string(),
            pacing_warnings: Vec::new(),
            agency_warning: None,
            tone_deviation: false,
            style_warnings: Vec::new(),
            content_rating_valid: true,
            content_rating_warnings: Vec::new(),
            diff: Vec::new(),
            byte_offsets_changed: Vec::new(),
            chars_added: 100,
            chars_deleted: 0,
            world_rule_hits: Vec::new(),
            voice_drift: Vec::new(),
            retcon_findings: Vec::new(),
            temporal_findings: Vec::new(),
            anti_slop: None,
        });
        assert!(!should_preserve_revised_prose_artifact(&saved, directives));
    }

    #[test]
    fn decoupled_prose_prompt_varies_sensory_atmosphere_after_opening_scene() {
        use spindle_core::models::{CharacterStateSummary, PacingDirectiveSummary};
        use std::collections::BTreeMap;

        let state = sample_state();
        let mut chapter1 = sample_chapter();
        chapter1.chapter_number = 1;
        let mut scene1 = sample_scene();
        scene1.scene_order = 1;

        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope.scene.world_state.sensory_details =
            vec!["green soap ground into bench stitching".to_string()];
        envelope.scene.characters.push(CharacterStateSummary {
            character_id: "character:dave".to_string(),
            name: "Dave".to_string(),
            role: "protagonist".to_string(),
            summary: String::new(),
            emotional_state: BTreeMap::new(),
            goals: Vec::new(),
            status: Vec::new(),
            notes: Vec::new(),
        });
        envelope
            .novel
            .pacing_directives
            .push(PacingDirectiveSummary {
                character_arc_id: "arc:dave".to_string(),
                tracker_id: "tracker:1".to_string(),
                character_id: "character:dave".to_string(),
                status: "overdue".to_string(),
                current_progress: 0.25,
                budget_remaining: 0.5,
                velocity: "stalled".to_string(),
                next_milestone: Some("Break lock".to_string()),
                warnings: Vec::new(),
            });

        let ch1_s1 =
            assemble_decoupled_prose_prompt(&state, &chapter1, &scene1, &envelope, None, "")
                .expect("1.1 prompt builds");
        assert!(ch1_s1.contains("green soap ground into bench stitching"));
        assert!(!ch1_s1.contains("vary your opening image"));
        assert!(ch1_s1.contains("- Pacing: Dave [overdue] (next: Break lock)"));

        let mut chapter2 = sample_chapter();
        chapter2.chapter_number = 2;
        let ch2_s1 =
            assemble_decoupled_prose_prompt(&state, &chapter2, &scene1, &envelope, None, "")
                .expect("2.1 prompt builds");
        assert!(ch2_s1.contains("vary your opening image and sensory lead"));
    }

    #[test]
    fn empty_truncated_round_retries_once_then_fails_with_reasoning_guidance() {
        let mut fragments = Vec::new();
        let mut empty_rounds = 0usize;

        let retry = handle_empty_or_push_fragment(
            &mut fragments,
            "".to_string(),
            true,
            &mut empty_rounds,
            "draft",
            2,
            1,
        )
        .expect("first empty truncated response requests retry");
        assert!(retry);
        assert!(fragments.is_empty(), "must not push empty fragment");
        assert_eq!(empty_rounds, 1);

        let err = handle_empty_or_push_fragment(
            &mut fragments,
            "   ".to_string(),
            true,
            &mut empty_rounds,
            "draft",
            2,
            1,
        )
        .unwrap_err();
        let msg = err.to_string();
        assert!(msg.contains("hidden reasoning tokens"), "{msg}");
        assert!(msg.contains("disable thinking"), "{msg}");

        // Non-empty fragment resets the consecutive empty counter and stitches cleanly.
        let retry_non_empty = handle_empty_or_push_fragment(
            &mut fragments,
            "\"Ballpark,\" she".to_string(),
            true,
            &mut empty_rounds,
            "draft",
            2,
            1,
        )
        .unwrap();
        assert!(!retry_non_empty);
        assert_eq!(empty_rounds, 0);
        assert_eq!(fragments, vec!["\"Ballpark,\" she".to_string()]);
    }

    #[test]
    fn decoupled_directors_card_includes_display_names_pov_drive_explicit_anchor_and_closer_hook() {
        use spindle_core::models::{CharacterStateSummary, RelationshipSummary};
        use spindle_core::style::{NarratorVoice, StyleDirective};
        use std::collections::BTreeMap;

        let state = sample_state();
        let mut chapter = sample_chapter();
        let mut scene = sample_scene();
        scene.content_rating = ContentRating::Explicit;
        chapter.scenes = vec![scene.clone()];

        let mut emo = BTreeMap::new();
        emo.insert(
            "focus".to_string(),
            serde_json::Value::String("razor-sharp".to_string()),
        );
        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope.novel.style_directive = Some(StyleDirective::assemble(
            "Sci-Fi Progression",
            "webseries",
            "Explicit chemistry and tactical stakes.",
            vec![],
            vec![],
            vec![],
            None,
        ));
        envelope.scene.characters.push(CharacterStateSummary {
            character_id: "character:dave".to_string(),
            name: "Dave".to_string(),
            role: "protagonist".to_string(),
            summary: "Fixer under pressure.".to_string(),
            emotional_state: emo,
            goals: vec!["Secure the cipher key before lockdown".to_string()],
            status: Vec::new(),
            notes: Vec::new(),
        });
        envelope.scene.characters.push(CharacterStateSummary {
            character_id: "character:ricky".to_string(),
            name: "Ricky".to_string(),
            role: "rival".to_string(),
            summary: "Syndicate courier.".to_string(),
            emotional_state: BTreeMap::new(),
            goals: Vec::new(),
            status: Vec::new(),
            notes: Vec::new(),
        });
        envelope.scene.relationships.push(RelationshipSummary {
            relationship_id: "rel:1".to_string(),
            source_character_id: "character:dave".to_string(),
            target_character_id: "character:ricky".to_string(),
            relationship_type: "rivalry".to_string(),
            trust: 2,
            tension: 9,
            dynamics: vec!["owed blood debt".to_string()],
        });

        let prompt = assemble_decoupled_prose_prompt(&state, &chapter, &scene, &envelope, None, "")
            .expect("decoupled prompt builds");
        assert!(prompt.contains("- POV drive: Secure the cipher key before lockdown"));
        assert!(prompt.contains("- POV entry emotion: focus=razor-sharp"));
        assert!(prompt.contains("Dave vs Ricky (owed blood debt, tension 9)"));
        assert!(
            prompt
                .contains("Explicit chemistry anchor [Dave<->Ricky (rivalry, trust 2, tension 9)]")
        );
        assert!(prompt.contains("Chapter closer hook:"));

        // General rating and declined hook endings omit both directives.
        scene.content_rating = ContentRating::General;
        envelope.novel.style_directive = Some(StyleDirective::assemble(
            "Slice of Life",
            "webseries",
            "Steady recovery.",
            vec![],
            vec![],
            vec![],
            Some(NarratorVoice {
                chapter_ending_style: Some("Quiet resolution without cliffhangers".to_string()),
                ..Default::default()
            }),
        ));
        let quiet_prompt =
            assemble_decoupled_prose_prompt(&state, &chapter, &scene, &envelope, None, "")
                .expect("quiet prompt builds");
        assert!(!quiet_prompt.contains("Explicit chemistry anchor"));
        assert!(!quiet_prompt.contains("Chapter closer hook:"));
    }

    #[test]
    fn decoupled_directors_card_surfaces_non_elided_anti_repetition_and_hides_elided() {
        use spindle_core::models::ChapterProseExcerpt;

        let state = sample_state();
        let chapter = sample_chapter();
        let mut scene = sample_scene();
        scene.scene_order = 3;

        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope
            .novel
            .recent_chapter_prose
            .push(ChapterProseExcerpt {
                scene_id: "scene:1".to_string(),
                chapter_number: 1,
                scene_order: 1,
                prose: "Cold steel corridor hummed loudly before midnight.\n\nHe locked the vault gate shut.".to_string(),
                elided_reason: None,
                truncated: false,
            });
        envelope
            .novel
            .recent_chapter_prose
            .push(ChapterProseExcerpt {
            scene_id: "scene:2".to_string(),
            chapter_number: 1,
            scene_order: 2,
            prose:
                "Cold steel corridor hummed loudly through dawn.\n\nalarms blared down the shaft."
                    .to_string(),
            elided_reason: None,
            truncated: false,
        });

        let prompt = assemble_decoupled_prose_prompt(&state, &chapter, &scene, &envelope, None, "")
            .expect("anti-repetition prompt builds");
        assert!(prompt.contains("## AVOID REPEATING (RECENT PROSE MEMORY)"));
        assert!(prompt.contains("- Recent opening (vary entry):"));
        assert!(prompt.contains("- Recent ending (vary exit):"));
        assert!(prompt.contains("- Repeated 3-word phrases (do not reuse): cold steel corridor"));

        // Elided explicit prose is strictly excluded from anti-repetition memory too.
        let mut elided_env = sample_envelope(Vec::new(), Vec::new());
        elided_env
            .novel
            .recent_chapter_prose
            .push(ChapterProseExcerpt {
                scene_id: "scene:explicit".to_string(),
                chapter_number: 1,
                scene_order: 1,
                prose: "EXPLICIT_SUMMARY_ONLY should not populate memory.".to_string(),
                elided_reason: Some("previous scene is explicit".to_string()),
                truncated: false,
            });
        let elided_prompt =
            assemble_decoupled_prose_prompt(&state, &chapter, &scene, &elided_env, None, "")
                .expect("elided prompt builds");
        assert!(!elided_prompt.contains("## AVOID REPEATING"));
        assert!(
            elided_prompt.contains("Summary: EXPLICIT_SUMMARY_ONLY should not populate memory.")
        );
    }

    #[test]
    fn decoupled_directors_card_promotes_location_transition_elided_exit_and_directives() {
        use spindle_core::models::PreviousSceneTail;

        let mut state = sample_state();
        state.editorial_directives = vec![
            "Show how Nell and Ise physically unbolt Syndicate Locker Six before reaching Reactor Bay."
                .to_string(),
        ];

        let mut ch1 = sample_chapter();
        ch1.chapter_number = 1;
        let mut ch1_sc2 = sample_scene();
        ch1_sc2.scene_order = 2;
        ch1_sc2.location_id = "location:locker".to_string();
        ch1_sc2.content_rating = ContentRating::Explicit;
        ch1.scenes = vec![ch1_sc2];

        let mut ch2 = sample_chapter();
        ch2.chapter_number = 2;
        let mut ch2_sc1 = sample_scene();
        ch2_sc1.scene_order = 1;
        ch2_sc1.location_id = "location:vegas-strip".to_string();
        ch2_sc1.content_rating = ContentRating::General;
        ch2.scenes = vec![ch2_sc1.clone()];
        state.chapters = vec![ch1, ch2.clone()];

        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope.novel.previous_scene_tail = Some(PreviousSceneTail {
            scene_id: "scene:1.2".to_string(),
            chapter_number: 1,
            scene_order: 2,
            excerpt: "Locker plate sealed from outside when auction opened.".to_string(),
            elided_reason: Some("previous scene is explicit".to_string()),
        });

        let prompt = assemble_decoupled_prose_prompt(&state, &ch2, &ch2_sc1, &envelope, None, "")
            .expect("transition prompt builds");

        let style_pos = prompt
            .find("## PROJECT STYLE & VOICE CONTRACT")
            .expect("style section");
        let directors_section = &prompt[..style_pos];
        assert!(directors_section.contains(
            "- Scene transition (MANDATORY): Previous scene (Ch 1 Sc 2) ended in a different location; bridge the physical exit/arrival into The Strip on-page"
        ));
        assert!(directors_section.contains(
            "- Prior scene ending state (Ch 1 Sc 2): Locker plate sealed from outside when auction opened. — honor every physical constraint"
        ));
        assert!(
            directors_section.contains("- Mandatory editorial directives (MUST satisfy on-page):")
        );
        assert!(directors_section.contains("physically unbolt Syndicate Locker Six"));
        assert!(!prompt.contains("## EDITORIAL DIRECTIVES"));
    }

    #[test]
    fn decoupled_directors_card_scopes_checkpoint_directives_and_ignores_truncated_openings() {
        use spindle_core::models::ChapterProseExcerpt;

        let mut state = sample_state();
        state.editorial_directives = vec![
            "Keep ledger weights exact.".to_string(),
            "[After Ch 1] Hold three-cell balance in Ch 2.".to_string(),
            "[After Ch 2] auto-approved under auto_advisory: 0 blocking findings".to_string(),
            "[After Ch 3] Fen enters Ch 4 with zero cells.".to_string(),
        ];

        let mut ch4 = sample_chapter();
        ch4.chapter_number = 4;
        let mut sc4 = sample_scene();
        sc4.scene_order = 1;

        let mut envelope = sample_envelope(Vec::new(), Vec::new());
        envelope
            .novel
            .recent_chapter_prose
            .push(ChapterProseExcerpt {
                scene_id: "scene:truncated".to_string(),
                chapter_number: 3,
                scene_order: 1,
                prose: "mid-scene fragment after tail trim.\n\nHe sealed the airlock bolt."
                    .to_string(),
                elided_reason: None,
                truncated: true,
            });
        envelope
            .novel
            .recent_chapter_prose
            .push(ChapterProseExcerpt {
                scene_id: "scene:full".to_string(),
                chapter_number: 3,
                scene_order: 2,
                prose: "Rain hammered the salvage crane.\n\nKira cut the beacon.".to_string(),
                elided_reason: None,
                truncated: false,
            });

        let prompt = assemble_decoupled_prose_prompt(&state, &ch4, &sc4, &envelope, None, "")
            .expect("ch4 prompt builds");
        assert!(prompt.contains("Keep ledger weights exact."));
        assert!(prompt.contains("Fen enters Ch 4 with zero cells."));
        assert!(!prompt.contains("Hold three-cell balance in Ch 2."));
        assert!(!prompt.contains("auto-approved under auto_advisory"));

        assert!(!prompt.contains("- Recent opening (vary entry): mid-scene fragment"));
        assert!(prompt.contains("- Recent opening (vary entry): Rain hammered the salvage crane."));
        assert!(prompt.contains("- Recent ending (vary exit): He sealed the airlock bolt."));

        let extract_prompt = build_decoupled_extraction_prompt(
            1,
            4,
            &sc4,
            "prose",
            &[],
            None,
            &["fen_fuel_cores (current: 1)".to_string()],
        );
        assert!(extract_prompt.contains("\"scope\": \"invariant|evolving\""));
        assert!(extract_prompt.contains("set \"scope\": \"evolving\""));
        assert!(extract_prompt.contains("Existing evolving canonical_fact keys"));
        assert!(extract_prompt.contains("fen_fuel_cores (current: 1)"));

        envelope
            .canonical_facts
            .push(spindle_core::models::CanonicalFactReadModel {
                canonical_fact_id: "canonical_fact:1".to_string(),
                subject_table: "project".to_string(),
                subject_id: None,
                predicate: "fen_fuel_cores".to_string(),
                value_kind: "string".to_string(),
                value_text: Some("2".to_string()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: "evolving".to_string(),
                valid_from: None,
                valid_until: None,
            });
        envelope
            .canonical_facts
            .push(spindle_core::models::CanonicalFactReadModel {
                canonical_fact_id: "canonical_fact:2".to_string(),
                subject_table: "project".to_string(),
                subject_id: None,
                predicate: "immutable_charter".to_string(),
                value_kind: "string".to_string(),
                value_text: Some("permanent".to_string()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: "invariant".to_string(),
                valid_from: None,
                valid_until: None,
            });
        let keys = format_extraction_evolving_fact_keys(&envelope);
        assert_eq!(keys, vec!["fen_fuel_cores (current: 2)"]);
    }
}
