use super::*;
use spindle_adapters::sqlite::error::InvalidContinuityItem;
use spindle_adapters::sqlite::repository::{
    AcceptedAuthoringRevision, AuthoringArtifactGuard, AuthoringDraftWrite, AuthoringWriteTarget,
    HostDraftSnapshot, LegacyDraftSelection,
};
use spindle_harness::execution::{
    RevisionRecovery, recover_accepted_revision, validate_revision_source_rating,
};
use std::sync::atomic::{AtomicI64, Ordering};

fn authoring_write_target(
    state: &HarnessState,
    chapter: i32,
    order: i32,
    plan_revision: Option<i64>,
) -> anyhow::Result<AuthoringWriteTarget> {
    use spindle_harness::state::ScenePhase;
    let (chapter_index, scene_index) = authoring_scene_indices(state, chapter, order)
        .context("authoring scene is missing from the selected run")?;
    let scene = &state.chapters[chapter_index].scenes[scene_index];
    let expected_phase = match scene.phase {
        ScenePhase::Pending => "pending",
        ScenePhase::DraftSaved => "draft_saved",
        ScenePhase::ChangesCommitted => "changes_committed",
        ScenePhase::BeatsAnnotated => "beats_annotated",
    };
    Ok(AuthoringWriteTarget {
        run_id: state
            .artifact_run_id
            .clone()
            .context("authoring state has no durable run identity")?,
        project_id: state.project_id.clone(),
        branch_id: state.active_branch_id.clone(),
        book_number: state.book_number,
        chapter_number: chapter,
        scene_order: order,
        expected_phase: expected_phase.to_owned(),
        expected_scene_id: scene.scene_id.clone(),
        replacement_for_revision: scene.replacement_for_revision,
        plan_revision,
        handoff_plan: None,
        draft_plan: None,
    })
}

fn issue_host_handoff(
    diagnostics: &mut spindle_harness::state::SceneDraftDiagnostics,
    plan_revision: Option<i64>,
    plan: &AuthoringHandoffPlan,
    replacement_plan: Option<AuthoringDraftPlan>,
    revision_source: Option<&str>,
) -> Option<String> {
    let handoff_id = match diagnostics.host_revision_handoff.as_ref() {
        Some(HostRevisionHandoff::Issued(id))
            if diagnostics.handoff_plan.as_ref() == Some(plan)
                && diagnostics.handoff_plan_revision == plan_revision
                && diagnostics.handoff_draft_plan == replacement_plan
                && HostDraftSnapshot::revision_handoff_source(id) == revision_source
                && diagnostics.superseded_handoff_plan_revision.is_none() =>
        {
            Some(id.clone())
        }
        None if replacement_plan.is_none() && revision_source.is_none() => None,
        _ => Some(match revision_source {
            Some(revision) => HostDraftSnapshot::new_revision_handoff_id(revision),
            None => ulid::Ulid::new().to_string(),
        }),
    };
    diagnostics.handoff_plan_revision = plan_revision;
    diagnostics.handoff_plan = Some(plan.clone());
    diagnostics.handoff_draft_plan = replacement_plan;
    diagnostics.superseded_handoff_plan_revision = None;
    diagnostics.host_revision_handoff = handoff_id.clone().map(HostRevisionHandoff::Issued);
    diagnostics.host_publishing_source_revision = None;
    diagnostics.host_draft_write_receipt = None;
    handoff_id
}

fn draft_action_position(action: &NextAction) -> Option<(i32, i32)> {
    match action {
        NextAction::DraftScene {
            chapter_number,
            scene_order,
        }
        | NextAction::ReviseScene {
            chapter_number,
            scene_order,
            ..
        } => Some((*chapter_number, *scene_order)),
        _ => None,
    }
}

fn new_host_artifact(input: &AuthoringSaveSceneDraftInput) -> SceneGenerationArtifact {
    SceneGenerationArtifact::new(
        input.chapter_number,
        input.scene_order,
        "host".to_string(),
        "interactive-host".to_string(),
        Some(input.content_rating.as_str().to_string()),
        "Host-drafted scene saved through authoring_save_scene_draft.".to_string(),
    )
}

fn prepare_host_artifact(
    artifact: &mut SceneGenerationArtifact,
    input: &AuthoringSaveSceneDraftInput,
    write: &AuthoringDraftWrite,
    plan_revision: Option<i64>,
) {
    artifact.rating = Some(input.content_rating.as_str().to_string());
    artifact.manuscript_revision = Some(write.revision.clone());
    artifact.replacement_for_revision = write.target.replacement_for_revision;
    artifact.source_plan = write.target.draft_plan.clone();
    artifact.source_revision = plan_revision.map(|revision| revision.to_string());
    artifact.completion_fragments = vec![input.full_text.clone()];
    artifact.adapter_kind = Some("host".to_string());
    artifact.host_draft_metadata = Some(spindle_harness::artifacts::HostDraftMetadata {
        source_path: input.source_path.clone(),
    });
    artifact.model_name = Some("interactive-host".to_string());
    artifact.truncated = false;
    artifact.last_parse_error = None;
    artifact.package = Some(GeneratedScenePackage {
        full_text: input.full_text.clone(),
        summary: input.summary.clone(),
        tone: input.tone.clone(),
        character_states: input.character_states.clone(),
        canonical_facts: input.canonical_facts.clone(),
        relationship_updates: input.relationship_updates.clone(),
        beats: input.beats.clone(),
        continuity_notes: input.continuity_notes.clone(),
    });
    artifact.research_source_ids = input.research_source_ids.clone();
    artifact.research_note_ids = input.research_note_ids.clone();
    artifact.research_claim_ids = input.research_claim_ids.clone();
    artifact.research_query_pack_input = input.research_query_pack_input.clone();
    artifact.research_context_hash = input.research_context_hash.clone();
}

fn apply_host_draft_metadata(
    scene: &mut spindle_harness::state::SceneState,
    artifact: &SceneGenerationArtifact,
) {
    if let Some((metadata, package)) = artifact
        .host_draft_metadata
        .as_ref()
        .zip(artifact.package.as_ref())
    {
        scene.tone = package.tone.clone();
        scene.source_path = metadata.source_path.clone();
    }
}

// Normal publication and restart must retire the same handoff. Discarding
// the diagnostics wholesale would allow an old response without an ID.
fn finish_host_selection(scene: &mut spindle_harness::state::SceneState) {
    let replaced = scene.replacement_for_revision.take().is_some();
    let diagnostics = scene.draft_diagnostics.get_or_insert_with(Default::default);
    diagnostics.handoff_plan_revision = None;
    diagnostics.handoff_plan = None;
    diagnostics.handoff_draft_plan = None;
    diagnostics.superseded_handoff_plan_revision = None;
    diagnostics.selected_draft_save = Some(SelectedDraftSave::Ordinary);
    diagnostics.host_publishing_source_revision = None;
    diagnostics.host_draft_write_receipt = None;
    if replaced || diagnostics.host_revision_handoff.is_some() {
        diagnostics.host_revision_handoff = Some(HostRevisionHandoff::Retired);
    }
}

fn recover_pending_draft(
    state: &mut HarnessState,
    pending: &spindle_harness::plan::PendingDraftRecovery,
    state_path: &Path,
    plan_revision: Option<i64>,
) -> anyhow::Result<(AuthoringArtifactGuard, Option<String>)> {
    use spindle_harness::state::ScenePhase;

    let chapter = pending.chapter_number;
    let order = pending.scene_order;
    let (chapter_index, scene_index) = authoring_scene_indices(state, chapter, order)
        .context("reconciled scene is missing from the authoring run")?;
    let scene = &state.chapters[chapter_index].scenes[scene_index];
    let path = scene
        .scene_artifact_path
        .as_ref()
        .context("pending draft lost its selected package")?;
    let artifact: SceneGenerationArtifact =
        ArtifactStore::for_state(state_path, state).load_json(path).context(
            "restore the selected draft package and call authoring_execute_next to recover the saved draft",
        )?;
    let mut target = authoring_write_target(state, chapter, order, plan_revision)?;
    if target.replacement_for_revision.is_some() {
        anyhow::ensure!(
            artifact.replacement_for_revision == target.replacement_for_revision
                && artifact.source_plan.is_some(),
            "selected package does not match the requested replacement; inspect the manuscript and use authoring_resolve_block with target_phase=redraft"
        );
        target.draft_plan = artifact.source_plan.clone();
    }
    let revision = artifact.manuscript_revision.clone().filter(|_| artifact.package.is_some()).context(
        "the selected draft has no verified manuscript identity; re-save with authoring_save_scene_draft using _keep_existing_ and the verified package",
    )?;
    let warning = scene
        .draft_diagnostics
        .as_ref()
        .filter(|diagnostics| {
            diagnostics.host_revision_handoff == Some(HostRevisionHandoff::Publishing)
        })
        .and_then(|diagnostics| diagnostics.host_draft_write_receipt.as_ref())
        .filter(|receipt| receipt.revision == revision)
        .and_then(|receipt| SpindleService::draft_displacement_warning(&receipt.displaced_arc_ids));
    let guard = AuthoringArtifactGuard {
        target,
        scene_id: pending.scene_id.clone(),
        revision: Some(revision),
        selected_path: Some(path.clone()),
    };
    let chapter = &mut state.chapters[chapter_index];
    let scene = &mut chapter.scenes[scene_index];
    scene.scene_id = Some(pending.scene_id.clone());
    apply_host_draft_metadata(scene, &artifact);
    if scene.replacement_for_revision.is_some() {
        finish_host_selection(scene);
    }
    scene.phase = ScenePhase::DraftSaved;
    scene.blocked_reason = None;
    chapter.recompute_status();
    Ok((guard, warning))
}

fn retry_artifact_pointer<'a>(
    state: &'a mut HarnessState,
    action: &NextAction,
) -> Option<&'a mut Option<String>> {
    let scene_position = draft_action_position(action).or(match action {
        NextAction::CommitSceneChanges {
            chapter_number,
            scene_order,
            ..
        } => Some((*chapter_number, *scene_order)),
        _ => None,
    });
    if let Some((chapter, order)) = scene_position {
        let (chapter, order) = authoring_scene_indices(state, chapter, order)?;
        return Some(&mut state.chapters[chapter].scenes[order].scene_artifact_path);
    }
    if let NextAction::SaveChapterSummary { chapter_number } = action {
        let chapter = state
            .chapters
            .iter_mut()
            .find(|chapter| chapter.chapter_number == *chapter_number)?;
        return Some(&mut chapter.summary_artifact_path);
    }
    None
}

fn adopt_retry_artifact(
    state: &mut HarnessState,
    recovery: &HarnessState,
    state_path: &Path,
    action: &NextAction,
) -> anyhow::Result<bool> {
    let Some(previous) = retry_artifact_pointer(state, action) else {
        return Ok(false);
    };
    let mut recovered = recovery.clone();
    let Some(candidate) = retry_artifact_pointer(&mut recovered, action)
        .and_then(|path| path.as_ref())
        .filter(|path| previous.as_ref() != Some(*path))
    else {
        return Ok(false);
    };
    ArtifactStore::for_state(state_path, recovery).verify(candidate)?;
    *previous = Some(candidate.clone());
    Ok(true)
}

/// Resolve a plan scene's seed location + rating for `authoring_start_run`.
///
/// `prepare` normally blocks incomplete plans first; this is the
/// defense-in-depth guard so a plan that drifts between prepare and start
/// fails with a chapter/scene-addressed error instead of panicking the
/// handler. Never defaults: silent defaults corrupt fiction canon.
pub(super) fn require_planned_scene_location_and_rating(
    chapter_number: i32,
    scene_order: i32,
    location_id: Option<&str>,
    content_rating: Option<&ContentRating>,
    summary: &str,
    purpose: &str,
) -> anyhow::Result<(String, ContentRating)> {
    let (loc_id, rating) = spindle_core::models::planned_scene_location_and_rating(
        location_id,
        content_rating,
        summary,
        purpose,
    );
    let loc_id = loc_id.with_context(|| {
        format!(
            "Chapter {chapter_number} scene {scene_order}: missing location ID; \
             set location_id on the plan scene before starting the run"
        )
    })?;
    let rating = rating.with_context(|| {
        format!(
            "Chapter {chapter_number} scene {scene_order}: missing content rating; \
             set content_rating on the plan scene before starting the run"
        )
    })?;
    Ok((loc_id, rating))
}

enum DraftOwner {
    Host { rating: &'static str },
    Agent,
}

fn draft_owner(
    state: &HarnessState,
    action: &NextAction,
    mode: Option<AuthoringMode>,
) -> anyhow::Result<Option<DraftOwner>> {
    let Some((chapter, order)) = draft_action_position(action) else {
        return Ok(None);
    };
    let scene = find_harness_scene(state, chapter, order)
        .context("authoring scene is missing from the selected run")?;
    let rating = &scene.content_rating;
    if rating == &spindle_core::models::ContentRating::Explicit
        || mode.unwrap_or_default().uses_agent_drafting()
    {
        Ok(Some(DraftOwner::Agent))
    } else {
        Ok(Some(DraftOwner::Host {
            rating: rating.as_str(),
        }))
    }
}

pub(super) fn find_harness_scene(
    state: &spindle_harness::state::HarnessState,
    chapter_number: i32,
    scene_order: i32,
) -> Option<&spindle_harness::state::SceneState> {
    state
        .chapters
        .iter()
        .find(|chapter| chapter.chapter_number == chapter_number)?
        .scenes
        .iter()
        .find(|scene| scene.scene_order == scene_order)
}

pub(super) fn authoring_commit_output_has_errors(output: &CommitSceneChangesOutput) -> bool {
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

/// A continuity step can finish without being safe to advance. Only these
/// domain outcomes may publish a blocked run. Storage/provider failures keep
/// the original selection and retry through the existing continuity receipt.
enum ContinuityStep {
    Advanced {
        step: ExecutionResult,
        guard: Box<AuthoringArtifactGuard>,
    },
    Blocked {
        state: HarnessState,
        guard: Box<AuthoringArtifactGuard>,
        problem: ContinuityProblem,
    },
}

enum ContinuityProblem {
    MissingPackage,
    PartialResults,
    InvalidPackage {
        diagnosis: &'static str,
        error: anyhow::Error,
    },
}

impl ContinuityProblem {
    fn code(&self) -> &'static str {
        match self {
            Self::MissingPackage => "missing_continuity_package",
            Self::PartialResults => "continuity_item_errors",
            Self::InvalidPackage { .. } => "invalid_continuity_package",
        }
    }

    fn reason(&self) -> String {
        match self {
            Self::MissingPackage => {
                "This scene is missing its structured continuity package. Call authoring_save_scene_draft with full_text set to _keep_existing_ and the verified continuity package before resuming.".to_owned()
            }
            Self::PartialResults => {
                "commit_scene_changes reported per-item errors and saved partial results. Inspect commit_output in the selected scene artifact. Call authoring_save_scene_draft with full_text set to _keep_existing_ and only the remaining corrections before resuming.".to_owned()
            }
            Self::InvalidPackage { diagnosis, .. } => format!(
                "The continuity transaction rolled back because the structured continuity package contains an {diagnosis}. Call authoring_save_scene_draft with full_text set to _keep_existing_ and the complete corrected package before resuming."
            ),
        }
    }
}

pub(super) fn authoring_save_scene_input(
    input: &AuthoringSaveSceneDraftInput,
) -> SaveSceneDraftInput {
    SaveSceneDraftInput {
        save_operation: None,
        project_id: input.project_id.clone(),
        book_number: input.book_number,
        chapter_number: input.chapter_number,
        chapter_id: input.chapter_id.clone(),
        scene_order: input.scene_order,
        full_text: input.full_text.clone(),
        authorship: input.authorship,
        summary: input.summary.clone(),
        content_rating: input.content_rating.clone(),
        tone: input.tone.clone(),
        generation_id: input.generation_id.clone(),
        source_path: input.source_path.clone(),
        location_id: input.location_id.clone(),
        research_source_ids: input.research_source_ids.clone(),
        research_note_ids: input.research_note_ids.clone(),
        research_claim_ids: input.research_claim_ids.clone(),
        research_query_pack_input: input.research_query_pack_input.clone(),
        research_context_hash: input.research_context_hash.clone(),
        knowledge_learned: input.knowledge_learned.clone(),
    }
}

pub(super) fn authoring_structured_update_count(input: &AuthoringSaveSceneDraftInput) -> usize {
    input.character_states.len()
        + input.canonical_facts.len()
        + input.relationship_updates.len()
        + input.beats.len()
        + input.continuity_notes.len()
        + input.knowledge_learned.len()
}

impl ToolRouter {
    pub(super) async fn handle_authoring_execute_next(
        &self,
        input: AuthoringExecuteNextInput,
    ) -> anyhow::Result<AuthoringExecuteNextOutput> {
        self.handle_authoring_execute_next_with_seam(input, || async {})
            .await
    }

    pub(crate) async fn handle_authoring_execute_next_with_seam<H, Fut>(
        &self,
        input: AuthoringExecuteNextInput,
        mut before_publish: H,
    ) -> anyhow::Result<AuthoringExecuteNextOutput>
    where
        H: FnMut() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        let project_id = input.project_id.clone();
        let repo = self.service.repository();

        let run_id = match input.run_id {
            Some(rid) if !rid.is_empty() => rid,
            _ => repo
                .find_latest_authoring_run_id(&project_id)
                .await?
                .context("No active or latest authoring run found for project")?,
        };

        let data_dir = repo.data_dir();
        let mut handoff_seam_fired = false;
        let mut attempts = 0usize;

        let (
            run,
            dispatch_state,
            action_to_execute,
            run_updated_at_micros,
            plan_revisions,
            draft_plan,
            recovered_revision,
        ) = loop {
            attempts += 1;
            if attempts > 4 {
                anyhow::bail!(
                    "authoring_execute_next failed to persist a consistent run/plan handoff snapshot after {} attempts due to concurrent plan, run, or manuscript updates",
                    attempts - 1
                );
            }

            let (run, chapters, scenes, checkpoints, run_updated_at_micros, plan_revisions) = repo
                .get_authoring_run_with_plan_revisions(&run_id)
                .await?
                .with_context(|| format!("Authoring run {} not found", run_id))?;

            if run.status == "completed" {
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id: None,
                    run_id: run_id.clone(),
                    next_action: "complete".to_string(),
                    executed_action: "none".to_string(),
                    message: "Authoring run is already completed.".to_string(),
                    status: run.status,
                });
            }
            if run.status == "paused" {
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id: None,
                    run_id: run_id.clone(),
                    next_action: "paused".to_string(),
                    executed_action: "none".to_string(),
                    message:
                        "Authoring run is paused; start or select another run before executing."
                            .to_string(),
                    status: run.status,
                });
            }

            let mut harness_state = map_records_to_harness(&run, &chapters, &scenes, &checkpoints);

            let snapshot = self.authoring_project_snapshot(&harness_state).await?;
            let mut outcome = reconcile_state(harness_state.clone(), &snapshot);

            // The reconciler can see a saved manuscript before the staged
            // package's final run update committed. Publish that transition
            // against the still-pending row before dispatching any consumer.
            if let Some(pending) = outcome.pending_draft_recovery() {
                let chapter = pending.chapter_number;
                let order = pending.scene_order;
                let (guard, warning) = recover_pending_draft(
                    &mut harness_state,
                    pending,
                    &authoring_state_path(data_dir, &run_id),
                    plan_revisions.get(&chapter).copied(),
                )?;
                let recovered = reconcile_state(harness_state.clone(), &snapshot);
                let status = if recovered.has_errors()
                    || matches!(
                        recovered.next_action,
                        NextAction::AwaitCheckpointReview { .. } | NextAction::AwaitResearch { .. }
                    ) {
                    "blocked"
                } else if recovered.next_action == NextAction::Complete {
                    "completed"
                } else {
                    "active"
                };
                let (updated_run, updated_ch, updated_sc, updated_cp) =
                    map_harness_to_records(&run_id, &harness_state, status, Some(run.created_at));
                if !repo
                    .try_publish_authoring_run(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions,
                        Some(guard),
                    )
                    .await?
                {
                    continue;
                }
                let action = NextAction::DraftScene {
                    chapter_number: chapter,
                    scene_order: order,
                };
                authoring_emit_step_events(
                    repo,
                    &run_id,
                    &action,
                    &harness_state,
                    &run.status,
                    status,
                )
                .await;
                let mut message =
                    format!("Recovered saved draft for chapter {chapter} scene {order}");
                if let Some(warning) = warning {
                    message.push_str(". ");
                    message.push_str(&warning);
                }
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id: None,
                    run_id,
                    next_action: recovered.next_action.to_string(),
                    executed_action: action.to_string(),
                    message,
                    status: status.to_owned(),
                });
            }

            if outcome.has_errors() {
                let (updated_run, updated_ch, updated_sc, updated_cp) = map_harness_to_records(
                    &run_id,
                    &outcome.state,
                    "blocked",
                    Some(run.created_at),
                );
                if !repo
                    .try_save_authoring_run_handoff(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions,
                    )
                    .await?
                {
                    continue;
                }
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id: None,
                    run_id: run_id.clone(),
                    next_action: outcome.next_action.to_string(),
                    executed_action: "none".to_string(),
                    message: outcome
                        .findings
                        .iter()
                        .find(|finding| finding.code == "replacement_source_changed")
                        .map_or_else(
                            || "Execution blocked by errors.".to_owned(),
                            |finding| finding.message.clone(),
                        ),
                    status: "blocked".to_string(),
                });
            }

            // Preserve the normal next action when all scenes have already
            // completed their own pipeline. Guard adoption against the exact
            // manual review before any next action consumes that state.
            if let Some((chapter, id)) = harness_state.chapters.iter().find_map(|chapter| {
                use spindle_harness::{plan::AuthorReview, state::ScenePhase};
                let number = chapter.chapter_number;
                if !chapter.summary_saved
                    && !chapter.scenes.is_empty()
                    && chapter
                        .scenes
                        .iter()
                        .all(|scene| scene.phase == ScenePhase::BeatsAnnotated)
                    && outcome
                        .state
                        .chapters
                        .iter()
                        .any(|live| live.chapter_number == number && live.summary_saved)
                    && let Some(AuthorReview::Current(id)) = snapshot.author_reviews.get(&number)
                {
                    return Some((number, id));
                }
                None
            }) {
                let selected = harness_state
                    .chapters
                    .iter_mut()
                    .find(|candidate| candidate.chapter_number == chapter)
                    .context("reviewed chapter disappeared from the authoring run")?;
                selected.summary_saved = true;
                selected.recompute_status();
                let (updated_run, updated_ch, updated_sc, updated_cp) = map_harness_to_records(
                    &run_id,
                    &harness_state,
                    &run.status,
                    Some(run.created_at),
                );
                if !handoff_seam_fired {
                    handoff_seam_fired = true;
                    before_publish().await;
                }
                if repo
                    .try_publish_authoring_review(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions,
                        chapter,
                        id.clone(),
                    )
                    .await?
                {
                    attempts -= 1;
                }
                continue;
            }

            // Auto-checkpoint interception (evolution §3.3, K3). A run whose
            // checkpoint_policy is auto_advisory/auto_strict does NOT surface
            // `AwaitCheckpointReview` — instead the harness performs the checkpoint
            // work in-process (deep consistency + sampled dual-persona reviews) and
            // self-clears on a severity threshold. `manual` (None) is untouched and
            // byte-identical to today (I1). Runs before the block match so an
            // approval lets the loop continue in the same call; a block falls
            // through to the existing AwaitCheckpointReview path.
            if let NextAction::AwaitCheckpointReview {
                start_chapter,
                end_chapter,
                ..
            } = &outcome.next_action
                && let Some(policy) = auto_checkpoint_policy(run.checkpoint_policy.as_deref())
            {
                let start_chapter = *start_chapter;
                let end_chapter = *end_chapter;
                let mut auto_state = outcome.state.clone();
                let auto = Box::pin(self.run_auto_checkpoint(
                    &run_id,
                    policy,
                    &mut auto_state,
                    start_chapter,
                    end_chapter,
                ))
                .await?;

                if auto.approved {
                    // The checkpoint self-cleared. Re-reconcile the post-review state
                    // and persist; the run continues (or completes) exactly as a
                    // manual review would leave it. Journal the auto-approval.
                    let auto_snapshot = self.authoring_project_snapshot(&auto_state).await?;
                    let auto_outcome = reconcile_state(auto_state.clone(), &auto_snapshot);
                    let auto_status = if auto_outcome.next_action == NextAction::Complete {
                        "completed"
                    } else if matches!(
                        auto_outcome.next_action,
                        NextAction::AwaitCheckpointReview { .. } | NextAction::AwaitResearch { .. }
                    ) {
                        "blocked"
                    } else {
                        "active"
                    };
                    let (updated_run, updated_ch, updated_sc, updated_cp) = map_harness_to_records(
                        &run_id,
                        &auto_outcome.state,
                        auto_status,
                        Some(run.created_at),
                    );
                    if !repo
                        .try_save_authoring_checkpoint_review(
                            updated_run,
                            updated_ch,
                            updated_sc,
                            updated_cp,
                            run_updated_at_micros,
                            plan_revisions,
                            auto.sampled_review_fingerprints,
                            CHECKPOINT_REVIEW_ROUNDS,
                        )
                        .await?
                    {
                        anyhow::bail!(
                            "authoring run or sampled reviews changed while publishing checkpoint approval; reload before retrying"
                        );
                    }

                    let journal = RunJournal::new(repo);
                    journal
                        .emit(
                            &run_id,
                            "checkpoint_auto_approved",
                            run_journal::checkpoint_auto_approved_payload(
                                start_chapter,
                                end_chapter,
                                policy,
                                &auto.finding_counts,
                            ),
                        )
                        .await;
                    if run.status == "blocked" || run.status == "paused" {
                        journal
                            .emit(
                                &run_id,
                                "run_resumed",
                                run_journal::run_status_payload(None),
                            )
                            .await;
                    }
                    if auto_status == "completed" {
                        journal
                            .emit(
                                &run_id,
                                "run_completed",
                                run_journal::run_status_payload(None),
                            )
                            .await;
                    }

                    return Ok(AuthoringExecuteNextOutput {
                        handoff_id: None,
                        run_id: run_id.clone(),
                        next_action: auto_outcome.next_action.to_string(),
                        executed_action: format!(
                            "auto-checkpoint approved chapters {start_chapter}-{end_chapter} under {policy}"
                        ),
                        message: format!(
                            "Checkpoint {start_chapter}-{end_chapter} auto-approved under {policy} (0 blocking findings)."
                        ),
                        status: auto_status.to_string(),
                    });
                }

                // Not approved: the checkpoint stays pending_review exactly as
                // manual, with the auto_outcome + pending-manual scenes stamped on
                // it. Persist and journal `checkpoint_blocked`, then return blocked
                // with the prose-free reason. The manual escape hatch still works —
                // an operator can still call authoring_review_checkpoint.
                let reason = auto
                    .blocked_reason
                    .clone()
                    .unwrap_or_else(|| "auto_checkpoint_blocked".to_string());
                let (updated_run, updated_ch, updated_sc, updated_cp) =
                    map_harness_to_records(&run_id, &auto_state, "blocked", Some(run.created_at));
                if !repo
                    .try_save_authoring_run_handoff(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions,
                    )
                    .await?
                {
                    anyhow::bail!(
                        "authoring run changed while publishing checkpoint artifacts; reload before retrying"
                    );
                }

                let journal = RunJournal::new(repo);
                journal
                    .emit(
                        &run_id,
                        "checkpoint_blocked",
                        run_journal::checkpoint_blocked_payload(
                            start_chapter,
                            end_chapter,
                            &reason,
                        ),
                    )
                    .await;
                if run.status != "blocked" {
                    journal
                        .emit(
                            &run_id,
                            "run_blocked",
                            run_journal::run_status_payload(Some("blocked")),
                        )
                        .await;
                }

                let manual_note = if auto.pending_manual_scene_ids.is_empty() {
                    String::new()
                } else {
                    format!(
                        " Scenes awaiting manual dual-persona review: [{}].",
                        auto.pending_manual_scene_ids.join(", ")
                    )
                };
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id: None,
                    run_id: run_id.clone(),
                    next_action: outcome.next_action.to_string(),
                    executed_action: format!(
                        "auto-checkpoint blocked chapters {start_chapter}-{end_chapter} under {policy}"
                    ),
                    message: format!(
                        "Checkpoint {start_chapter}-{end_chapter} blocked under {policy}: {reason}.{manual_note} \
                         Review it manually with authoring_review_checkpoint."
                    ),
                    status: "blocked".to_string(),
                });
            }

            match &outcome.next_action {
                NextAction::Blocked
                | NextAction::AwaitCheckpointReview { .. }
                | NextAction::AwaitResearch { .. }
                | NextAction::Complete => {
                    let status_str = match &outcome.next_action {
                        NextAction::Complete => "completed",
                        NextAction::Blocked => "blocked",
                        NextAction::AwaitCheckpointReview { .. } => "blocked",
                        NextAction::AwaitResearch { .. } => "blocked",
                        _ => &run.status,
                    };
                    if status_str != run.status {
                        let (updated_run, updated_ch, updated_sc, updated_cp) =
                            map_harness_to_records(
                                &run_id,
                                &outcome.state,
                                status_str,
                                Some(run.created_at),
                            );
                        if !repo
                            .try_save_authoring_run_handoff(
                                updated_run,
                                updated_ch,
                                updated_sc,
                                updated_cp,
                                run_updated_at_micros,
                                plan_revisions,
                            )
                            .await?
                        {
                            continue;
                        }

                        // Journal (ADR D2): a genuine run-status transition persisted
                        // WITHOUT executing a step. Diff-derived from prev vs new
                        // status; emitted AFTER the save commits (D3.3). An
                        // AwaitCheckpointReview block is a `checkpoint_blocked`;
                        // Complete is `run_completed`; any other block is
                        // `run_blocked`.
                        let journal = RunJournal::new(repo);
                        match &outcome.next_action {
                            NextAction::AwaitCheckpointReview {
                                start_chapter,
                                end_chapter,
                                ..
                            } => {
                                journal
                                    .emit(
                                        &run_id,
                                        "checkpoint_blocked",
                                        run_journal::checkpoint_blocked_payload(
                                            *start_chapter,
                                            *end_chapter,
                                            "await_checkpoint_review",
                                        ),
                                    )
                                    .await;
                            }
                            NextAction::Complete => {
                                journal
                                    .emit(
                                        &run_id,
                                        "run_completed",
                                        run_journal::run_status_payload(None),
                                    )
                                    .await;
                            }
                            _ => {
                                let reason = match &outcome.next_action {
                                    NextAction::AwaitResearch { .. } => "await_research",
                                    _ => "blocked",
                                };
                                journal
                                    .emit(
                                        &run_id,
                                        "run_blocked",
                                        run_journal::run_status_payload(Some(reason)),
                                    )
                                    .await;
                            }
                        }
                    }
                    return Ok(AuthoringExecuteNextOutput {
                        handoff_id: None,
                        run_id: run_id.clone(),
                        next_action: outcome.next_action.to_string(),
                        executed_action: "none".to_string(),
                        message: format!(
                            "No action executed (action state is {:?})",
                            outcome.next_action
                        ),
                        status: status_str.to_string(),
                    });
                }
                _ => {}
            }

            let action_to_execute = outcome.next_action.clone();
            if let Some((chapter, order)) = draft_action_position(&action_to_execute)
                && let Some(scene) = find_harness_scene(&outcome.state, chapter, order)
                && let Some(diagnostics) = scene.draft_diagnostics.as_ref()
                && diagnostics.host_revision_handoff == Some(HostRevisionHandoff::Publishing)
            {
                if scene.replacement_for_revision.is_some() {
                    anyhow::bail!(
                        "the saved host replacement for scene {chapter}.{order} is awaiting publication; restore its selected draft package and call authoring_execute_next"
                    );
                }
                let accepted_source = diagnostics.host_publishing_source_revision.as_deref()
                    .context("the interrupted host save has no verified manuscript revision. Review the current manuscript before recovering or redrafting")?;
                let scene_id = scene.scene_id.as_deref().or_else(|| {
                    snapshot.chapters.get(&chapter)
                        .and_then(|placement| placement.scenes.get(&order))
                        .map(|saved| saved.scene_id.as_str())
                }).context("the interrupted host save has no scene. Review the current manuscript before recovering or redrafting")?;
                let (_, current_source) = repo.get_scene_draft_source(scene_id).await?;
                anyhow::ensure!(
                    current_source == accepted_source,
                    "saved host manuscript changed after the interrupted write. Review the current manuscript before recovering or redrafting"
                );
                anyhow::bail!(
                    "the saved host draft for scene {chapter}.{order} is awaiting publication. Use authoring_save_scene_draft with _keep_existing_ and the original metadata and continuity package"
                );
            }
            let (recovered_revision, awaiting_receipt) = match recover_accepted_revision(
                &authoring_state_path(data_dir, &run_id),
                &mut outcome.state,
                &action_to_execute,
                |project, resource| async move {
                    self.service
                        .read_project_resource(&project, &resource)
                        .await
                },
                |scene_id| async move { self.service.read_entity_by_id(&scene_id).await },
            )
            .await?
            {
                RevisionRecovery::Recovered { message, receipt } => {
                    (Some((message, receipt)), None)
                }
                RevisionRecovery::AwaitingReceipt { operation_id } => (None, Some(operation_id)),
                RevisionRecovery::NoPendingSave => (None, None),
            };
            let owner = if recovered_revision.is_some() {
                None
            } else {
                draft_owner(&outcome.state, &action_to_execute, input.mode)?
            };
            if let NextAction::DraftScene {
                chapter_number,
                scene_order,
            } = &action_to_execute
                && let Some(DraftOwner::Host {
                    rating: scene_rating,
                }) = owner
            {
                let current_plan_revision = plan_revisions.get(chapter_number).copied();
                let chapter_snapshot = snapshot.chapters.get(chapter_number);
                let handoff_plan = AuthoringHandoffPlan::from(
                    chapter_snapshot
                        .and_then(|chapter| chapter.chapter_plan.as_ref())
                        .and_then(|plan| plan.plan_id.clone()),
                );
                let mut handoff_state = outcome.state.clone();
                let mut handoff_id = None;
                if let Some(ch_state) = handoff_state
                    .chapters
                    .iter_mut()
                    .find(|ch| ch.chapter_number == *chapter_number)
                {
                    for sc_state in &mut ch_state.scenes {
                        if sc_state.scene_order == *scene_order {
                            let replacement_plan = if sc_state.replacement_for_revision.is_some() {
                                Some(
                                    chapter_snapshot
                                        .and_then(|chapter| chapter.draft_plan.clone())
                                        .context(
                                            "cannot verify the plan for the host replacement",
                                        )?,
                                )
                            } else {
                                None
                            };
                            let diag = sc_state
                                .draft_diagnostics
                                .get_or_insert_with(Default::default);
                            handoff_id = issue_host_handoff(
                                diag,
                                current_plan_revision,
                                &handoff_plan,
                                replacement_plan,
                                None,
                            );
                        } else if let Some(ref mut diag) = sc_state.draft_diagnostics {
                            diag.superseded_handoff_plan_revision = None;
                        }
                    }
                }
                let (updated_run, updated_ch, updated_sc, updated_cp) = map_harness_to_records(
                    &run_id,
                    &handoff_state,
                    &run.status,
                    Some(run.created_at),
                );
                if !handoff_seam_fired {
                    handoff_seam_fired = true;
                    before_publish().await;
                }
                if !repo
                    .try_issue_authoring_run_handoff(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions,
                        (*chapter_number, handoff_plan),
                    )
                    .await?
                {
                    continue;
                }
                let handoff_hint = handoff_id.as_ref().map_or_else(String::new, |id| {
                    format!(" Pass handoff_id={id} with this fresh host draft.")
                });
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id,
                    run_id: run_id.clone(),
                    next_action: action_to_execute.to_string(),
                    executed_action: "none".to_string(),
                    message: format!(
                        "Host draft required for non-explicit scene {chapter_number}.{scene_order}. \
                         Call prepare_scene (which loads recent_chapter_prose, voice_samples, style_directive, \
                         and drafting_packet_v1) first, draft this scene in the active assistant chat using \
                         Spindle context, then call authoring_save_scene_draft \
                         with project_id={}, run_id={}, book_number={}, chapter_number={}, \
                         scene_order={}, content_rating={}, full_text, summary, character_states, canonical_facts, \
                         relationship_updates, beats, and continuity_notes. This structured continuity package is required; \
                         use continuity_notes to explicitly say when the scene introduces no durable canon changes. \
                         Then call authoring_execute_next again. Use mode='agent' only when you explicitly \
                         want Spindle to offload non-explicit drafting to the configured draft route.{handoff_hint}",
                        project_id,
                        run_id,
                        outcome.state.book_number,
                        chapter_number,
                        scene_order,
                        scene_rating
                    ),
                    status: run.status.clone(),
                });
            }

            // A host re-save counts the attempt and resets verification.
            // Routed revisions use the executor below, just like initial drafts.
            if let NextAction::ReviseScene {
                chapter_number,
                scene_order,
                attempt,
            } = &action_to_execute
                && let Some(DraftOwner::Host {
                    rating: scene_rating,
                }) = owner
            {
                let run_scene = find_harness_scene(&outcome.state, *chapter_number, *scene_order)
                    .context("authoring scene is missing from the selected run")?;
                let scene_id = run_scene
                    .scene_id
                    .as_deref()
                    .context("host revision requires a saved manuscript scene")?;
                let book_number = outcome.state.book_number;
                let branch_id = &outcome.state.active_branch_id;
                let (source, source_revision) =
                    repo.get_scene_draft_source(scene_id).await.context(
                        "cannot read the revision source. Reload or restore the manuscript scene",
                    )?;
                anyhow::ensure!(
                    source.project_id == project_id
                        && &source.branch_id == branch_id
                        && source.book_number == book_number
                        && source.chapter_number == *chapter_number
                        && source.scene_order == *scene_order,
                    "revision source no longer belongs to the selected run slot. Reload the manuscript scene"
                );
                anyhow::ensure!(
                    !source.full_text.trim().is_empty(),
                    "revision source has no saved prose. Restore the manuscript scene"
                );
                let source_rating = serde_json::from_value(serde_json::Value::String(
                    source.content_rating,
                ))
                .context(
                    "revision source has an invalid content rating. Reload the manuscript scene",
                )?;
                validate_revision_source_rating(&source_rating, &run_scene.content_rating)?;
                let current_plan_revision = plan_revisions.get(chapter_number).copied();
                let handoff_plan = AuthoringHandoffPlan::from(
                    snapshot
                        .chapters
                        .get(chapter_number)
                        .and_then(|chapter| chapter.chapter_plan.as_ref())
                        .and_then(|plan| plan.plan_id.clone()),
                );
                let mut handoff_state = outcome.state.clone();
                let mut handoff_id = None;
                if let Some(ch_state) = handoff_state
                    .chapters
                    .iter_mut()
                    .find(|ch| ch.chapter_number == *chapter_number)
                {
                    for sc_state in &mut ch_state.scenes {
                        if sc_state.scene_order == *scene_order {
                            let diag = sc_state
                                .draft_diagnostics
                                .get_or_insert_with(Default::default);
                            handoff_id = issue_host_handoff(
                                diag,
                                current_plan_revision,
                                &handoff_plan,
                                None,
                                Some(&source_revision),
                            );
                        } else if let Some(ref mut diag) = sc_state.draft_diagnostics {
                            diag.superseded_handoff_plan_revision = None;
                        }
                    }
                }
                let (updated_run, updated_ch, updated_sc, updated_cp) = map_harness_to_records(
                    &run_id,
                    &handoff_state,
                    &run.status,
                    Some(run.created_at),
                );
                if !handoff_seam_fired {
                    handoff_seam_fired = true;
                    before_publish().await;
                }
                if !repo
                    .try_issue_authoring_revision_handoff(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions,
                        (*chapter_number, handoff_plan),
                        awaiting_receipt,
                        Some((scene_id.to_string(), source_revision.clone())),
                    )
                    .await?
                {
                    continue;
                }
                let findings = self
                    .authoring_scene_verify_findings(
                        data_dir,
                        &project_id,
                        outcome.state.book_number,
                        *chapter_number,
                        *scene_order,
                    )
                    .await
                    .unwrap_or_default();
                let findings_block = if findings.is_empty() {
                    "(no findings resolved at read time)".to_string()
                } else {
                    findings
                        .iter()
                        .take(12)
                        .map(|(check_type, message)| format!("- [{check_type}] {message}"))
                        .collect::<Vec<_>>()
                        .join("\n")
                };
                let handoff_hint = handoff_id.as_ref().map_or_else(String::new, |id| {
                    format!(" Pass handoff_id={id} with this fresh host draft.")
                });
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id,
                    run_id: run_id.clone(),
                    next_action: action_to_execute.to_string(),
                    executed_action: "none".to_string(),
                    message: format!(
                        "Host revision required for scene {chapter_number}.{scene_order} \
                         (revision attempt {attempt}). The saved draft tripped these scene-scoped \
                         checks:\n{findings_block}\n\nCall prepare_scene with intent=revise, \
                         project_id={project_id}, branch_id={branch_id}, scene_id={scene_id}, \
                         book_number={book_number}, chapter_number={chapter_number}, and scene_order={scene_order}. \
                         Read bible://{scene_id} and confirm draft_source_revision={source_revision}. \
                         Use its full_text as the revision source, including when existing_prose is missing \
                         or listed in coverage.truncated_sections. \
                         If the revision differs, call authoring_execute_next to get a fresh handoff before editing. \
                         Preserve unaffected passages and make localized changes that resolve the findings. \
                         Re-save with authoring_save_scene_draft using the same placement, \
                         run_id={run_id}, and content_rating={scene_rating}, then call authoring_execute_next. \
                         The re-save queues verification. If the same findings persist, the run \
                         parks the scene at the checkpoint.{handoff_hint}",
                    ),
                    status: run.status.clone(),
                });
            }

            let mut dispatch_state = outcome.state;
            if recovered_revision.is_none()
                && let Some((chapter_number, _)) = draft_action_position(&action_to_execute)
            {
                let mut cleared = false;
                if let Some(ch_state) = dispatch_state
                    .chapters
                    .iter_mut()
                    .find(|ch| ch.chapter_number == chapter_number)
                {
                    for sc_state in &mut ch_state.scenes {
                        if let Some(ref mut diag) = sc_state.draft_diagnostics
                            && (diag.handoff_plan_revision.is_some()
                                || diag.handoff_plan.is_some()
                                || diag.handoff_draft_plan.is_some()
                                || diag.superseded_handoff_plan_revision.is_some())
                        {
                            diag.handoff_plan_revision = None;
                            diag.handoff_plan = None;
                            diag.handoff_draft_plan = None;
                            diag.superseded_handoff_plan_revision = None;
                            if diag.host_revision_handoff.is_some() {
                                diag.host_revision_handoff = Some(HostRevisionHandoff::Retired);
                            }
                            cleared = true;
                        }
                    }
                }
                if cleared {
                    let (updated_run, updated_ch, updated_sc, updated_cp) = map_harness_to_records(
                        &run_id,
                        &dispatch_state,
                        &run.status,
                        Some(run.created_at),
                    );
                    repo.try_save_authoring_run_handoff(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions,
                    )
                    .await?;
                    continue;
                }
            }

            let plan_chapter = match &action_to_execute {
                NextAction::CommitSceneChanges { chapter_number, .. } => Some(*chapter_number),
                action => draft_action_position(action).map(|(chapter, _)| chapter),
            };
            let draft_plan = plan_chapter
                .and_then(|chapter| snapshot.chapters.get(&chapter))
                .and_then(|chapter| chapter.draft_plan.clone());
            break (
                run,
                dispatch_state,
                action_to_execute,
                run_updated_at_micros,
                plan_revisions,
                draft_plan,
                recovered_revision,
            );
        };

        let state_path = temporary_authoring_state_path(data_dir, &run_id);
        let mut before = dispatch_state.clone();
        dispatch_state.save(&state_path)?;

        let draft_target = draft_action_position(&action_to_execute)
            .map(|(chapter, order)| -> anyhow::Result<_> {
                let mut target = authoring_write_target(
                    &before,
                    chapter,
                    order,
                    plan_revisions.get(&chapter).copied(),
                )?;
                target.draft_plan = Some(
                    draft_plan
                        .clone()
                        .context("authoring draft has no observed plan source")?,
                );
                Ok(target)
            })
            .transpose()?;

        let expected_run_revision = std::sync::Arc::new(AtomicI64::new(run_updated_at_micros));
        let mut checkpoint_key = None;
        let mut continuity_guard = None;
        let (recovery_message, accepted_receipt) = match recovered_revision {
            Some((message, receipt)) => (Some(message), Some(receipt)),
            None => (None, None),
        };
        let exec_result = match (&action_to_execute, recovery_message) {
            (_, Some(message)) => Ok(ExecutionResult {
                state: dispatch_state,
                message,
            }),
            (
                NextAction::RunCheckpoint {
                    start_chapter,
                    end_chapter,
                },
                None,
            ) => {
                before_publish().await;
                Box::pin(self.execute_authoring_run_checkpoint(
                    &state_path,
                    dispatch_state,
                    &run_id,
                    *start_chapter,
                    *end_chapter,
                ))
                .await
                .map(|(step, key)| {
                    checkpoint_key = Some(key);
                    step
                })
            }
            (
                NextAction::CommitSceneChanges {
                    chapter_number,
                    scene_order,
                    ..
                },
                None,
            ) => {
                let mut target = authoring_write_target(
                    &before,
                    *chapter_number,
                    *scene_order,
                    plan_revisions.get(chapter_number).copied(),
                )?;
                target.draft_plan =
                    Some(draft_plan.context("continuity step has no observed plan source")?);
                match self
                    .execute_authoring_commit_scene_changes(&state_path, dispatch_state, target)
                    .await
                {
                    Ok(ContinuityStep::Advanced { step, guard }) => {
                        continuity_guard = Some(*guard);
                        Ok(step)
                    }
                    Ok(ContinuityStep::Blocked {
                        state,
                        guard,
                        problem,
                    }) => {
                        // This path publishes the last safe phase, not a successful
                        // step. Never allow generic artifact recovery to select a
                        // partial result separately from its review requirement.
                        before_publish().await;
                        let (blocked, chapters, scenes, checkpoints) = map_harness_to_records(
                            &run_id,
                            &state,
                            "blocked",
                            Some(run.created_at),
                        );
                        let published = repo
                            .try_publish_authoring_continuity_block(
                                blocked,
                                chapters,
                                scenes,
                                checkpoints,
                                run_updated_at_micros,
                                plan_revisions,
                                *guard,
                            )
                            .await;
                        let _ = std::fs::remove_file(&state_path);
                        anyhow::ensure!(
                            published?,
                            "authoring run changed while recording the continuity block; reload before retrying"
                        );
                        if run.status != "blocked" {
                            RunJournal::new(repo)
                                .emit(
                                    &run_id,
                                    "run_blocked",
                                    run_journal::run_status_payload(Some(problem.code())),
                                )
                                .await;
                        }
                        let message = format!(
                            "authoring scene {chapter_number}.{scene_order}: {}",
                            problem.reason()
                        );
                        if let ContinuityProblem::InvalidPackage { error, .. } = problem {
                            return Err(error.context(message));
                        }
                        anyhow::bail!("{message}");
                    }
                    Err(error) => Err(error),
                }
            }
            (
                NextAction::AnnotateSceneBeats {
                    chapter_number,
                    scene_order,
                    ..
                },
                None,
            ) => {
                self.execute_authoring_annotate_scene_beats(
                    &state_path,
                    dispatch_state,
                    *chapter_number,
                    *scene_order,
                )
                .await
            }
            (NextAction::SaveChapterSummary { chapter_number }, None) => {
                self.execute_authoring_save_chapter_summary(
                    &state_path,
                    dispatch_state,
                    *chapter_number,
                    &run_id,
                )
                .await
            }
            _ => {
                // Lazy primacy claim (bug 4a): if no live primary owns the addr
                // file yet, claim it here (bind the internal listener, write the
                // addr file) and proceed. Idempotent + race-safe.
                let active_addr =
                    crate::internal_listener::ensure_primary_addr(&self.service, data_dir).await?;
                let internal_token_guard = self
                    .serialization_state
                    .issue_internal_token(ToolSerializationScope::Project(project_id.clone()));
                let url = format!(
                    "http://{}/mcp?internal_token={}",
                    active_addr,
                    internal_token_guard.token()
                );
                let client = McpHarnessClient::connect(&TransportConfig::Http { url }).await?;
                let client = if let Some(target) = draft_target.clone() {
                    let service = self.service.clone();
                    let expected_revision = expected_run_revision.clone();
                    let (chapter, order) =
                        authoring_scene_indices(&before, target.chapter_number, target.scene_order)
                            .context("missing selected authoring draft slot")?;
                    let selected = before.chapters[chapter].scenes[order]
                        .scene_artifact_path
                        .clone();
                    let briefing_service = service.clone();
                    let client = client
                        .with_authoring_plan_revision(target.plan_revision)
                        .with_authoring_draft_plan(
                            target
                                .draft_plan
                                .clone()
                                .context("authoring draft has no observed plan source")?,
                            move |input| {
                                let briefing_service = briefing_service.clone();
                                async move {
                                    briefing_service.get_authoring_chapter_briefing(input).await
                                }
                            },
                        );
                    client.with_authoring_draft_writer(move |input, revision, path| {
                        let service = service.clone();
                        let expected_revision = expected_revision.clone();
                        let selected = selected.clone();
                        let operation = AuthoringDraftWrite {
                            target: target.clone(),
                            revision,
                            staged_path: Some(path.clone()),
                            host: None,
                            manuscript_to_keep: None,
                        };
                        async move {
                            let current = expected_revision.load(Ordering::Acquire);
                            let revision_operation =
                                input.save_operation.as_ref().map(|save| save.id.clone());
                            let new_revision = service
                                .repository()
                                .select_generated_authoring_draft(
                                    operation.target.clone(),
                                    current,
                                    selected,
                                    path,
                                    revision_operation,
                                )
                                .await?;
                            expected_revision.store(new_revision, Ordering::Release);
                            #[cfg(test)]
                            if let Ok(barrier) =
                                AUTHORING_DRAFT_SELECTION_BARRIER.try_with(Clone::clone)
                            {
                                barrier.wait().await;
                                barrier.wait().await;
                            }
                            operation.scope(service.save_scene_draft(input)).await
                        }
                    })
                } else {
                    client
                };
                execute_one(
                    &state_path,
                    dispatch_state,
                    &client,
                    action_to_execute.clone(),
                )
                .await
            }
        };

        // A handled provider failure may have left a verified, complete
        // recovery generation in the temporary state. Only its pointer can be
        // adopted here. An interrupted publication never reaches this step.
        let current_run_revision = expected_run_revision.load(Ordering::Acquire);
        let recovery = exec_result
            .is_err()
            .then(|| HarnessState::load(&state_path))
            .and_then(Result::ok);
        let _ = std::fs::remove_file(&state_path);
        if current_run_revision == run_updated_at_micros
            && let Some(recovery) = recovery
        {
            let previous = retry_artifact_pointer(&mut before, &action_to_execute)
                .cloned()
                .flatten();
            if adopt_retry_artifact(&mut before, &recovery, &state_path, &action_to_execute)? {
                if let Some(target) = draft_target.clone() {
                    let candidate = retry_artifact_pointer(&mut before, &action_to_execute)
                        .cloned()
                        .flatten()
                        .context("draft recovery has no artifact generation")?;
                    repo.select_generated_authoring_draft(
                        target,
                        run_updated_at_micros,
                        previous,
                        candidate,
                        None,
                    )
                    .await?;
                } else {
                    let (updated_run, updated_ch, updated_sc, updated_cp) =
                        map_harness_to_records(&run_id, &before, &run.status, Some(run.created_at));
                    repo.try_save_authoring_run_handoff(
                        updated_run,
                        updated_ch,
                        updated_sc,
                        updated_cp,
                        run_updated_at_micros,
                        plan_revisions.clone(),
                    )
                    .await?;
                }
            }
        }
        let exec_res = exec_result?;

        let updated_snapshot = self.authoring_project_snapshot(&exec_res.state).await?;
        let updated_outcome = reconcile_state(exec_res.state.clone(), &updated_snapshot);

        let mut final_status = "active".to_string();
        if updated_outcome.has_errors() {
            final_status = "blocked".to_string();
        } else {
            for ch in &exec_res.state.chapters {
                for sc in &ch.scenes {
                    if sc.blocked_reason.is_some() {
                        final_status = "blocked".to_string();
                    }
                }
            }
        }
        if updated_outcome.next_action == NextAction::Complete {
            final_status = "completed".to_string();
        }
        if matches!(
            updated_outcome.next_action,
            NextAction::AwaitCheckpointReview { .. } | NextAction::AwaitResearch { .. }
        ) {
            final_status = "blocked".to_string();
        }

        let artifact_guard = draft_target
            .map(|target| -> anyhow::Result<_> {
                let (chapter, order) = authoring_scene_indices(
                    &exec_res.state,
                    target.chapter_number,
                    target.scene_order,
                )
                .context("saved draft is missing from the run state")?;
                let scene = &exec_res.state.chapters[chapter].scenes[order];
                let scene_id = scene
                    .scene_id
                    .clone()
                    .context("saved draft has no scene ID")?;
                let relative = scene
                    .scene_artifact_path
                    .as_deref()
                    .context("saved draft has no selected package")?;
                let store = ArtifactStore::for_state(&state_path, &exec_res.state);
                let artifact: SceneGenerationArtifact = store.load_json(relative)?;
                if target.replacement_for_revision.is_some() {
                    anyhow::ensure!(
                        artifact.replacement_for_revision == target.replacement_for_revision,
                        "saved package does not match the requested replacement; reopen the run"
                    );
                }
                let revision = artifact
                    .manuscript_revision
                    .context("saved draft has no manuscript write identity")?;
                Ok(AuthoringArtifactGuard {
                    target,
                    scene_id,
                    revision: Some(revision),
                    selected_path: None,
                })
            })
            .transpose()?
            .or(continuity_guard);

        let (updated_run, updated_ch, updated_sc, updated_cp) = map_harness_to_records(
            &run_id,
            &exec_res.state,
            &final_status,
            Some(run.created_at),
        );
        let published = if let Some(key) = checkpoint_key {
            let save_point_id = updated_cp
                .iter()
                .find(|checkpoint| {
                    checkpoint.start_chapter == key.start_chapter
                        && checkpoint.end_chapter == key.end_chapter
                })
                .context("new checkpoint was missing from the run")?
                .save_point_id
                .clone();
            if repo
                .try_publish_authoring_checkpoint(
                    updated_run,
                    updated_ch,
                    updated_sc,
                    updated_cp,
                    current_run_revision,
                    plan_revisions,
                    key,
                    save_point_id.clone(),
                )
                .await?
            {
                true
            } else if let Some((current, chapters, scenes, checkpoints)) =
                repo.get_authoring_run(&run_id).await?
                && checkpoints
                    .iter()
                    .any(|checkpoint| checkpoint.save_point_id == save_point_id)
            {
                let state = map_records_to_harness(&current, &chapters, &scenes, &checkpoints);
                let snapshot = self.authoring_project_snapshot(&state).await?;
                let outcome = reconcile_state(state, &snapshot);
                return Ok(AuthoringExecuteNextOutput {
                    handoff_id: None,
                    run_id,
                    next_action: outcome.next_action.to_string(),
                    executed_action: "none".to_string(),
                    message: format!("Checkpoint already created ({save_point_id})"),
                    status: current.status,
                });
            } else {
                false
            }
        } else if let Some(receipt) = accepted_receipt {
            let mut artifact =
                artifact_guard.context("accepted revision has no authoring artifact guard")?;
            artifact.selected_path = Some(receipt.staged_path);
            if !handoff_seam_fired {
                before_publish().await;
            }
            repo.try_publish_accepted_authoring_revision(
                updated_run,
                updated_ch,
                updated_sc,
                updated_cp,
                current_run_revision,
                plan_revisions,
                AcceptedAuthoringRevision {
                    artifact,
                    attempt: receipt.attempt,
                    operation_id: receipt.save.operation_id,
                    request_digest: receipt.save.request_digest,
                },
            )
            .await?
        } else {
            repo.try_publish_authoring_run(
                updated_run,
                updated_ch,
                updated_sc,
                updated_cp,
                current_run_revision,
                plan_revisions,
                artifact_guard,
            )
            .await?
        };
        anyhow::ensure!(
            published,
            "authoring run changed while publishing artifacts; reload the run before retrying"
        );

        // Journal (ADR D2): step events derived from the executed action + the
        // committed after-state, plus any run-status transition. Emitted AFTER
        // the save commits (D3.3); a journal error never fails the step.
        authoring_emit_step_events(
            repo,
            &run_id,
            &action_to_execute,
            &exec_res.state,
            &run.status,
            &final_status,
        )
        .await;

        Ok(AuthoringExecuteNextOutput {
            handoff_id: None,
            run_id: run_id.clone(),
            next_action: updated_outcome.next_action.to_string(),
            executed_action: action_to_execute.to_string(),
            message: exec_res.message,
            status: final_status,
        })
    }

    pub(super) async fn handle_authoring_save_scene_draft(
        &self,
        input: AuthoringSaveSceneDraftInput,
    ) -> anyhow::Result<AuthoringSaveSceneDraftOutput> {
        self.handle_authoring_save_scene_draft_with_seam(input, || async {})
            .await
    }

    pub(crate) async fn handle_authoring_save_scene_draft_with_seam<H, Fut>(
        &self,
        input: AuthoringSaveSceneDraftInput,
        before_scene_write: H,
    ) -> anyhow::Result<AuthoringSaveSceneDraftOutput>
    where
        H: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
    {
        self.handle_authoring_save_scene_draft_with_seams(input, before_scene_write, || async {})
            .await
    }

    pub(crate) async fn handle_authoring_save_scene_draft_with_seams<H, Fut, P, After>(
        &self,
        mut input: AuthoringSaveSceneDraftInput,
        before_scene_write: H,
        after_manuscript_write: P,
    ) -> anyhow::Result<AuthoringSaveSceneDraftOutput>
    where
        H: FnOnce() -> Fut,
        Fut: std::future::Future<Output = ()>,
        P: FnOnce() -> After,
        After: std::future::Future<Output = ()>,
    {
        let structured_update_count = authoring_structured_update_count(&input);
        if structured_update_count == 0 {
            anyhow::bail!(
                "authoring_save_scene_draft requires a structured continuity package: \
                 provide character_states, canonical_facts, relationship_updates, beats, \
                 or continuity_notes. If the scene introduces no durable canon changes, \
                 add a continuity_notes entry saying that explicitly."
            );
        }

        let project_id = input.project_id.clone();
        let repo = self.service.repository();
        let run_id = match input.run_id.clone() {
            Some(rid) if !rid.is_empty() => rid,
            _ => repo
                .find_latest_authoring_run_id(&project_id)
                .await?
                .context("No active or latest authoring run found for project")?,
        };

        let (run, chapters, scenes, checkpoints, run_revision, expected_plans) = repo
            .get_authoring_run_with_plan_revisions(&run_id)
            .await?
            .with_context(|| format!("Authoring run {} not found", run_id))?;
        if input.book_number <= 0 && input.chapter_id.is_some() {
            // The draft service verifies the chapter record against the resolved book.
            input.book_number = run.book_number;
        }
        anyhow::ensure!(
            run.project_id == project_id && run.book_number == input.book_number,
            "authoring run does not match the requested project and book"
        );
        if run.status == "completed" || run.status == "paused" {
            anyhow::bail!(
                "authoring run {} is {}; cannot save a scene draft",
                run_id,
                run.status
            );
        }

        let harness_state = map_records_to_harness(&run, &chapters, &scenes, &checkpoints);
        let (chapter_index, scene_index) =
            authoring_scene_indices(&harness_state, input.chapter_number, input.scene_order)
                .with_context(|| {
                    format!(
                        "scene {}.{} not found in authoring run {}",
                        input.chapter_number, input.scene_order, run_id
                    )
                })?;

        let run_scene = &harness_state.chapters[chapter_index].scenes[scene_index];
        let expected_rating = &run_scene.content_rating;
        if expected_rating != &input.content_rating {
            anyhow::bail!(
                "scene {}.{} is planned as {}, but draft was saved as {}",
                input.chapter_number,
                input.scene_order,
                expected_rating.as_str(),
                input.content_rating.as_str()
            );
        }

        let mut target = authoring_write_target(
            &harness_state,
            input.chapter_number,
            input.scene_order,
            expected_plans.get(&input.chapter_number).copied(),
        )?;
        target.handoff_plan = Some(repo.authoring_handoff_plan(&target).await?);
        let keep_existing = input.full_text.trim() == "_keep_existing_";
        let replacing = target.replacement_for_revision.is_some();
        let diagnostics = run_scene.draft_diagnostics.as_ref();
        anyhow::ensure!(
            !replacing || !keep_existing,
            "call authoring_execute_next to recover an interrupted replacement or retrieve its handoff_id for fresh prose"
        );
        let previous_path = run_scene.scene_artifact_path.clone();
        let manuscript_to_keep = if keep_existing {
            let (full_text, manuscript) = repo
                .authoring_manuscript_to_keep(target.clone(), previous_path.clone())
                .await?;
            input.full_text = full_text;
            Some(manuscript)
        } else {
            None
        };

        // Older selections predate the database receipt locator. Read those
        // packages when available; the writer checks any ambiguous loss in SQLite.
        let legacy_selection = if let Some(path) = previous_path.as_deref()
            && run_scene.phase == ScenePhase::DraftSaved
            && run_scene.verify_status.as_deref() == Some("findings")
            && run_scene
                .draft_diagnostics
                .as_ref()
                .is_none_or(|diag| diag.selected_draft_save.is_none())
        {
            let state_path = authoring_state_path(repo.data_dir(), &run_id);
            let store = ArtifactStore::for_state(&state_path, &harness_state);
            match store.load_optional_json::<SceneGenerationArtifact>(path) {
                Ok(Some(artifact)) => artifact
                    .revision_save
                    .filter(|_| {
                        artifact.save_draft_output.is_none()
                            && artifact.revision_identity.as_ref().is_some_and(|identity| {
                                let slot = &identity.slot;
                                slot.run_id == run_id
                                    && slot.project_id == project_id
                                    && slot.branch_id == run.active_branch_id
                                    && slot.book_number == input.book_number
                                    && slot.chapter_number == input.chapter_number
                                    && slot.scene_order == input.scene_order
                                    && Some(slot.attempt)
                                        == run_scene.revise_attempts.checked_add(1)
                                    && Some(&slot.scene_id) == run_scene.scene_id.as_ref()
                            })
                    })
                    .map(|save| LegacyDraftSelection::PreparedRevision(save.operation_id)),
                Ok(None) => Some(LegacyDraftSelection::MissingLogicalPath),
                Err(_) => Some(LegacyDraftSelection::Unreadable),
            }
        } else {
            None
        };
        let host = HostDraftSnapshot {
            selected_path: previous_path.clone(),
            legacy_selection,
            handoff_id: input.handoff_id.clone(),
        };
        if replacing {
            host.verify_reply(
                diagnostics.and_then(|diag| diag.host_revision_handoff.as_ref()),
                true,
            )?;
            target.draft_plan = Some(
                diagnostics
                    .and_then(|diag| diag.handoff_draft_plan.clone())
                    .context("call authoring_execute_next for a fresh host replacement handoff before saving")?,
            );
        }
        // A publication recovery submits the same metadata and continuity
        // using the saved prose. Its run may be explicit and its offer is spent.
        let mut recovery_input = input.clone();
        recovery_input.run_id = Some(run_id.clone());
        recovery_input.handoff_id = None;
        let revision = spindle_harness::artifacts::new_manuscript_revision(&recovery_input)?;
        let mut draft_write = AuthoringDraftWrite {
            target,
            revision,
            staged_path: None,
            host: Some(host),
            manuscript_to_keep,
        };
        if replacing {
            // Make the replacement recoverable if the manuscript commits
            // before this process can publish the final run phase.
            let state_path = authoring_state_path(repo.data_dir(), &run_id);
            let store = ArtifactStore::for_state(&state_path, &harness_state);
            let relative = ArtifactStore::scene_path_for_plan_revision(
                input.chapter_number,
                input.scene_order,
                draft_write.target.plan_revision,
            );
            let mut artifact = new_host_artifact(&input);
            prepare_host_artifact(
                &mut artifact,
                &input,
                &draft_write,
                draft_write.target.plan_revision,
            );
            store.save_json(&relative, &artifact)?;
            let staged_path = store
                .published_path(&relative)
                .context("replacement scene package was not published")?;
            draft_write = repo
                .select_host_replacement(draft_write, run_revision, staged_path)
                .await?;
        }
        let save_output = if let Some((scene, receipt)) = repo
            .recover_ordinary_host_draft(draft_write.clone())
            .await?
        {
            draft_write.revision.clone_from(&receipt.revision);
            self.service
                .recovered_host_draft_output(&scene, &receipt)
                .await
        } else {
            draft_write
                .clone()
                .scope(self.service.save_scene_draft_with_seam(
                    authoring_save_scene_input(&input),
                    before_scene_write,
                ))
                .await?
        };

        after_manuscript_write().await;

        let (run, chapters, scenes, checkpoints, revision, plan_revisions) = repo
            .get_authoring_run_with_plan_revisions(&run_id)
            .await?
            .with_context(|| format!("Authoring run {} not found", run_id))?;
        let mut harness_state = map_records_to_harness(&run, &chapters, &scenes, &checkpoints);
        let (chapter_index, scene_index) =
            authoring_scene_indices(&harness_state, input.chapter_number, input.scene_order)
                .with_context(|| {
                    format!(
                        "scene {}.{} not found in authoring run {}",
                        input.chapter_number, input.scene_order, run_id
                    )
                })?;

        let state_path = authoring_state_path(repo.data_dir(), &run_id);
        let artifact_store = ArtifactStore::for_state(&state_path, &harness_state);
        let selected_path =
            &harness_state.chapters[chapter_index].scenes[scene_index].scene_artifact_path;
        let expected_path = if replacing {
            &draft_write.staged_path
        } else {
            &previous_path
        };
        anyhow::ensure!(
            !(replacing || keep_existing) || selected_path == expected_path,
            "selected authoring scene artifact changed; reopen the run before retrying"
        );
        let plan_revision = plan_revisions.get(&input.chapter_number).copied();
        let artifact_rel = selected_path.clone().unwrap_or_else(|| {
            ArtifactStore::scene_path_for_plan_revision(
                input.chapter_number,
                input.scene_order,
                plan_revision,
            )
        });

        let mut artifact = artifact_store
            .load_json::<SceneGenerationArtifact>(&artifact_rel)
            .unwrap_or_else(|_| new_host_artifact(&input));
        prepare_host_artifact(&mut artifact, &input, &draft_write, plan_revision);
        // A keep-existing repair submits only outstanding corrections. Carry
        // the successful pairs across provisional repair packages so their
        // existing ledger entries survive reconciliation.
        let repairing = keep_existing
            && harness_state.chapters[chapter_index].scenes[scene_index].phase
                == ScenePhase::DraftSaved;
        if repairing {
            if let Some(output) = artifact
                .commit_output
                .as_ref()
                .filter(|output| authoring_commit_output_has_errors(output))
            {
                artifact.preserved_relationship_pairs.extend(
                    output
                        .relationship_updates
                        .iter()
                        .filter(|item| item.error.is_none() && item.relationship_id.is_some())
                        .map(|item| (item.character_a_id.clone(), item.character_b_id.clone())),
                );
                artifact.preserved_relationship_pairs.sort_unstable();
                artifact.preserved_relationship_pairs.dedup();
            }
        } else {
            artifact.preserved_relationship_pairs.clear();
        }
        artifact.save_draft_output = Some(save_output.clone());
        artifact.revision_identity = None;
        artifact.revision_save = None;
        artifact.commit_output = None;
        artifact.beat_annotation_output = None;
        artifact_store.save_json(&artifact_rel, &artifact)?;
        let artifact_rel = artifact_store
            .published_path(&artifact_rel)
            .context("scene artifact was not published")?;

        let live_scene = &mut harness_state.chapters[chapter_index].scenes[scene_index];
        // In-run verify/revise (evolution §3.2, hybrid mode): a re-save that
        // follows a `findings` verify IS the host's revision. Reset verify_status
        // so the scheduler re-verifies the revised draft, and count the attempt
        // so the bounded budget is honored. Any other prior verify state (clean,
        // parked, error, or none) leaves the counters untouched — a first save,
        // or a save after the loop already converged, must not spend budget.
        let host_revision_attempt = if live_scene.verify_status.as_deref() == Some("findings") {
            live_scene.revise_attempts += 1;
            live_scene.verify_status = None;
            live_scene.verify_detail = None;
            Some(live_scene.revise_attempts)
        } else {
            None
        };
        live_scene.phase = ScenePhase::DraftSaved;
        live_scene.scene_id = Some(save_output.scene_id.clone());
        live_scene.scene_artifact_path = Some(artifact_rel.clone());
        apply_host_draft_metadata(live_scene, &artifact);
        live_scene.blocked_reason = None;
        finish_host_selection(live_scene);

        // The manuscript transaction detached the previous local row.
        // Release only the old artifact here. Another session may already
        // have recorded a review of the new prose during publication.
        if !replacing {
            let chapter_state = &mut harness_state.chapters[chapter_index];
            chapter_state.summary_saved = false;
            chapter_state.summary_artifact_path = None;
        }

        let (updated_run, updated_ch, updated_sc, updated_cp) =
            map_harness_to_records(&run_id, &harness_state, &run.status, Some(run.created_at));
        if !repo
            .try_publish_authoring_run(
                updated_run,
                updated_ch,
                updated_sc,
                updated_cp,
                revision,
                plan_revisions,
                Some(AuthoringArtifactGuard {
                    target: draft_write.target,
                    scene_id: save_output.scene_id.clone(),
                    revision: Some(draft_write.revision),
                    selected_path: draft_write.staged_path.or(previous_path),
                }),
            )
            .await?
        {
            anyhow::bail!(
                "authoring run changed while publishing the draft artifact; reload the run before retrying"
            );
        }

        // Journal (ADR D2, emitted AFTER the save commits — D3.3). The host path
        // always persists a draft; a re-save after a `findings` verify is ALSO
        // the host's revision, so emit `scene_revised` in that case. Ordering:
        // draft first, then revised (the revision is a property of this save).
        let journal = RunJournal::new(repo);
        let anti_slop = save_output
            .anti_slop
            .as_ref()
            .map(spindle_core::style::antislop::journal_summary);
        journal
            .emit(
                &run_id,
                "scene_drafted",
                run_journal::scene_drafted_payload(
                    input.chapter_number,
                    input.scene_order,
                    &save_output.scene_id,
                    "host",
                    anti_slop.as_ref(),
                ),
            )
            .await;
        if let Some(attempt) = host_revision_attempt {
            journal
                .emit(
                    &run_id,
                    "scene_revised",
                    run_journal::scene_revised_payload(
                        input.chapter_number,
                        input.scene_order,
                        &save_output.scene_id,
                        attempt,
                        // The host authored the revision off the listed findings;
                        // the directive count is not re-plumbed here (0 = "count
                        // not recorded on the host path" — additive, prose-free).
                        0,
                    ),
                )
                .await;
        }

        Ok(AuthoringSaveSceneDraftOutput {
            run_id,
            scene_id: save_output.scene_id.clone(),
            scene_artifact_path: artifact_rel,
            status: save_output.status.clone(),
            structured_update_count,
            save_output,
        })
    }

    /// Run the scene-scoped deterministic check subset for one scene and return
    /// its actionable (severity ≥ warning) findings as `(check_type, message)`
    /// pairs, sorted and deduplicated (evolution §3.2). Used by the hybrid-mode
    /// revision hand-off to list findings for the host. Connects to the running
    /// HTTP MCP server (same transport the executor uses); the check is
    /// deterministic and issues zero model calls (`deep_check = false`).
    pub(super) async fn authoring_scene_verify_findings(
        &self,
        data_dir: &Path,
        project_id: &str,
        book_number: i32,
        chapter_number: i32,
        scene_order: i32,
    ) -> anyhow::Result<Vec<(String, String)>> {
        // Lazy primacy claim (bug 4a) — see the sibling call in
        // authoring_execute_next's dispatch arm.
        let active_addr =
            crate::internal_listener::ensure_primary_addr(&self.service, data_dir).await?;
        let internal_token_guard = self
            .serialization_state
            .issue_internal_token(ToolSerializationScope::Project(project_id.to_string()));
        let url = format!(
            "http://{}/mcp?internal_token={}",
            active_addr,
            internal_token_guard.token()
        );
        let client = McpHarnessClient::connect(&TransportConfig::Http { url }).await?;
        let scope = spindle_core::models::ConsistencyScopeInput {
            scene_order: Some(scene_order),
            ..spindle_core::models::ConsistencyScopeInput::chapter_range(
                book_number,
                chapter_number,
                book_number,
                chapter_number,
            )
        };
        let output = client
            .check_consistency(&spindle_core::models::CheckConsistencyInput {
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
            .filter(|issue| matches!(issue.severity.as_str(), "warning" | "error"))
            .map(|issue| (issue.check_type, issue.message))
            .collect();
        findings.sort();
        findings.dedup();
        Ok(findings)
    }

    async fn verify_authoring_scene_artifact_prose(
        &self,
        state: &HarnessState,
        scene_id: &str,
        artifact: &SceneGenerationArtifact,
    ) -> anyhow::Result<()> {
        if artifact.package.is_some() {
            let saved = self.service.repository().get_scene(scene_id).await?;
            artifact.verify_saved_prose(scene_id, &saved.full_text)?;
            let run_id = state
                .artifact_run_id
                .as_deref()
                .context("authoring state has no run identity")?;
            self.service
                .repository()
                .verify_authoring_manuscript_revision(
                    run_id,
                    scene_id,
                    artifact.manuscript_revision.as_deref(),
                )
                .await?;
        }
        Ok(())
    }

    async fn execute_authoring_commit_scene_changes(
        &self,
        state_path: &Path,
        mut state: HarnessState,
        target: AuthoringWriteTarget,
    ) -> anyhow::Result<ContinuityStep> {
        let (chapter_number, scene_order) = (target.chapter_number, target.scene_order);
        let artifact_store = ArtifactStore::for_state(state_path, &state);
        let (chapter_index, scene_index) =
            authoring_scene_indices(&state, chapter_number, scene_order).with_context(|| {
                format!("scene {chapter_number}.{scene_order} not found in authoring run state")
            })?;
        let scene = state.chapters[chapter_index].scenes[scene_index].clone();
        let scene_id = scene
            .scene_id
            .clone()
            .with_context(|| format!("scene_id missing for {chapter_number}.{scene_order}"))?;
        let artifact_path = scene.scene_artifact_path.clone();
        let mut artifact = artifact_path
            .as_ref()
            .map(|path| artifact_store.load_json::<SceneGenerationArtifact>(path))
            .transpose()?;
        if let Some(artifact) = artifact.as_ref() {
            self.verify_authoring_scene_artifact_prose(&state, &scene_id, artifact)
                .await?;
        }
        let guard = AuthoringArtifactGuard {
            target,
            scene_id: scene_id.clone(),
            revision: artifact
                .as_ref()
                .and_then(|artifact| artifact.manuscript_revision.clone()),
            selected_path: artifact_path.clone(),
        };
        let mut commit_output = artifact
            .as_ref()
            .and_then(|artifact| artifact.commit_output.clone());

        if commit_output.is_none() {
            let (package, preserved_relationship_pairs) =
                match artifact.as_ref().and_then(|artifact| {
                    artifact
                        .package
                        .as_ref()
                        .map(|package| (package, artifact.preserved_relationship_pairs.clone()))
                }) {
                    Some(package) => package,
                    None => {
                        let problem = ContinuityProblem::MissingPackage;
                        state.chapters[chapter_index].scenes[scene_index].blocked_reason =
                            Some(problem.reason());
                        // An independently adopted manuscript may have no selected
                        // generation. It can be blocked, but it cannot commit changes.
                        return Ok(ContinuityStep::Blocked {
                            state,
                            problem,
                            guard: Box::new(guard),
                        });
                    }
                };
            let (character_states, canonical_facts, relationship_updates) = (
                package.character_states.clone(),
                package.canonical_facts.clone(),
                package.relationship_updates.clone(),
            );
            let result = self
                .service
                .commit_authoring_scene_changes_with_preserved_relationships(CommitSceneChangesInput {
                    project_id: state.project_id.clone(),
                    scene_id: scene_id.clone(),
                    character_states,
                    canonical_facts,
                    relationship_updates,
                    accept_world_rule_risks: true,
                    // Autonomous supervisor commit: surface continuity findings on
                    // the output without halting the run.
                    accept_continuity_risks: false,
                    continuity_gate: Some(spindle_core::models::CommitContinuityGate::WarnOnly),
                }, guard.clone(), preserved_relationship_pairs)
                .await
                .with_context(|| {
                    format!(
                        "failed to commit scene changes for chapter {chapter_number} scene {scene_order}"
                    )
                });
            let new_commit_output = match result {
                Ok(output) => output,
                Err(error) => {
                    let Some(invalid) = error.downcast_ref::<InvalidContinuityItem>() else {
                        return Err(error);
                    };
                    let problem = ContinuityProblem::InvalidPackage {
                        diagnosis: invalid.diagnosis(),
                        error,
                    };
                    state.chapters[chapter_index].scenes[scene_index].blocked_reason =
                        Some(problem.reason());
                    return Ok(ContinuityStep::Blocked {
                        state,
                        problem,
                        guard: Box::new(guard),
                    });
                }
            };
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
        if authoring_commit_output_has_errors(commit_output) {
            let problem = ContinuityProblem::PartialResults;
            live_scene.blocked_reason = Some(problem.reason());
            state.save_with_artifacts(state_path, &artifact_store)?;
            return Ok(ContinuityStep::Blocked {
                state,
                problem,
                guard: Box::new(guard),
            });
        }

        live_scene.phase = ScenePhase::ChangesCommitted;
        live_scene.blocked_reason = None;
        state.save_with_artifacts(state_path, &artifact_store)?;
        Ok(ContinuityStep::Advanced {
            step: ExecutionResult {
                state,
                message: format!(
                    "Committed scene changes for chapter {chapter_number} scene {scene_order}"
                ),
            },
            guard: Box::new(guard),
        })
    }

    pub(super) async fn execute_authoring_annotate_scene_beats(
        &self,
        state_path: &Path,
        mut state: HarnessState,
        chapter_number: i32,
        scene_order: i32,
    ) -> anyhow::Result<ExecutionResult> {
        let artifact_store = ArtifactStore::for_state(state_path, &state);
        let (chapter_index, scene_index) =
            authoring_scene_indices(&state, chapter_number, scene_order).with_context(|| {
                format!("scene {chapter_number}.{scene_order} not found in authoring run state")
            })?;
        let scene = state.chapters[chapter_index].scenes[scene_index].clone();
        let scene_id = scene
            .scene_id
            .clone()
            .with_context(|| format!("scene_id missing for {chapter_number}.{scene_order}"))?;
        let artifact_path = scene.scene_artifact_path.clone();
        let mut artifact = artifact_path
            .as_ref()
            .map(|path| artifact_store.load_json::<SceneGenerationArtifact>(path))
            .transpose()?;
        if let Some(artifact) = artifact.as_ref() {
            self.verify_authoring_scene_artifact_prose(&state, &scene_id, artifact)
                .await?;
        }
        let mut beat_annotation_output = artifact
            .as_ref()
            .and_then(|artifact| artifact.beat_annotation_output.clone());

        if beat_annotation_output.is_none() {
            let beats = artifact
                .as_ref()
                .and_then(|artifact| artifact.package.as_ref())
                .map(|package| package.beats.clone())
                .unwrap_or_default();
            let annotation_output = self
                .service
                .annotate_scene_beats(AnnotateSceneBeatsInput {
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
                    format!(
                        "failed to annotate beats for chapter {chapter_number} scene {scene_order}"
                    )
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
        state.save_with_artifacts(state_path, &artifact_store)?;
        Ok(ExecutionResult {
            state,
            message: format!("Annotated beats for chapter {chapter_number} scene {scene_order}"),
        })
    }

    pub(super) async fn execute_authoring_save_chapter_summary(
        &self,
        state_path: &Path,
        mut state: HarnessState,
        chapter_number: i32,
        run_id: &str,
    ) -> anyhow::Result<ExecutionResult> {
        let artifact_store = ArtifactStore::for_state(state_path, &state);
        let chapter_index = state
            .chapters
            .iter()
            .position(|chapter| chapter.chapter_number == chapter_number)
            .with_context(|| {
                format!("chapter {chapter_number} not found in authoring run state")
            })?;

        for scene in &state.chapters[chapter_index].scenes {
            if let (Some(path), Some(scene_id)) = (&scene.scene_artifact_path, &scene.scene_id) {
                let artifact = artifact_store.load_json::<SceneGenerationArtifact>(path)?;
                self.verify_authoring_scene_artifact_prose(&state, scene_id, &artifact)
                    .await?;
            }
        }

        if state.chapters[chapter_index]
            .summary_artifact_path
            .is_none()
        {
            state.chapters[chapter_index].summary_artifact_path =
                Some(ArtifactStore::summary_relative_path(chapter_number));
        }

        let mut artifact_path = state.chapters[chapter_index]
            .summary_artifact_path
            .clone()
            .context("summary artifact path missing after initialization")?;
        let source_revision =
            ArtifactStore::summary_source_revision(&state.chapters[chapter_index]);
        let mut artifact = artifact_store
            .load_optional_json::<ChapterSummaryArtifact>(&artifact_path)
            .unwrap_or_default()
            .unwrap_or_else(|| {
                ChapterSummaryArtifact::new(
                    chapter_number,
                    "in-process".to_string(),
                    "deterministic-summary".to_string(),
                    "Synthesized from saved scene packages by authoring_execute_next.".to_string(),
                )
            });
        if artifact.chapter_number != chapter_number {
            anyhow::bail!(
                "summary artifact is for chapter {}, expected chapter {}",
                artifact.chapter_number,
                chapter_number
            );
        }

        // Stale-artifact guard (defect item 2): an on-disk artifact counts as
        // idempotency proof ONLY if it belongs to this run and the
        // chapter_summary row its save_summary_output references still exists
        // on the run's branch. An artifact from an earlier pass (different or
        // unstamped run_id, row since deleted) would otherwise mark
        // summary_saved without persisting anything AND silently reuse old-pass
        // summary content for new prose. Discard its outputs and regenerate
        // from the current scene packages.
        let foreign_run = artifact.run_id.as_deref().is_some_and(|id| id != run_id);
        let dangling_output = match artifact.save_summary_output.as_ref() {
            Some(output) if !foreign_run => {
                let existing = self
                    .service
                    .repository()
                    .get_chapter_summary(
                        &state.project_id,
                        &state.active_branch_id,
                        state.book_number,
                        chapter_number,
                    )
                    .await?;
                existing.is_none_or(|row| row.id != output.chapter_summary_id)
            }
            _ => false,
        };
        let stale_input = artifact
            .source_revision
            .as_ref()
            .is_some_and(|revision| revision != &source_revision);
        if foreign_run || dangling_output || stale_input {
            artifact.clear_generation();
            artifact.save_summary_output = None;
            artifact.last_parse_error = None;
        }
        artifact.run_id = Some(run_id.to_string());
        artifact.source_revision = Some(source_revision);

        let package = match artifact.package.clone() {
            Some(package) => package,
            None => {
                let package = authoring_build_chapter_summary_package(
                    &artifact_store,
                    &state.chapters[chapter_index],
                )?;
                artifact.package = Some(package.clone());
                artifact.truncated = false;
                artifact.last_parse_error = None;
                artifact_store.save_json(&artifact_path, &artifact)?;
                package
            }
        };

        if artifact.save_summary_output.is_none() {
            if let Some(published) = artifact_store.published_path(&artifact_path) {
                state.save_with_artifacts(state_path, &artifact_store)?;
                artifact_path = published;
            }
            let save_output = self
                .service
                .save_summary(SaveSummaryInput {
                    generated_for_branch: Some(state.active_branch_id.clone()),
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
        state.save_with_artifacts(state_path, &artifact_store)?;
        Ok(ExecutionResult {
            state,
            message: format!("Saved chapter summary for chapter {chapter_number}"),
        })
    }
}
