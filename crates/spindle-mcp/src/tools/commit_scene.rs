use super::*;

use spindle_core::models::{CommitSceneInput, CommitSceneOutput, CommitSceneRunPhase};

impl ToolRouter {
    /// Commit a scene through the atomic service boundary and, when the call
    /// names an authoring run, advance that run's scene phase only after the
    /// live commit succeeds. A dry run or blocked commit never advances it.
    pub(super) async fn handle_commit_scene(
        &self,
        input: CommitSceneInput,
    ) -> anyhow::Result<CommitSceneOutput> {
        let run_id = input
            .run_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_string);
        let expected_phase = input.expected_phase;
        let dry_run = input.dry_run;

        // A lost-response retry must reach its stored receipt before any live
        // phase assertion: the first success already advanced the run phase.
        if let Some(replay) = self.service.commit_scene_replay(&input).await? {
            // The receipt commits with the scene, but the harness update is a
            // later write. Reconcile it on replay so a crash between the two
            // cannot strand a pending run scene; an already-advanced run is
            // left untouched.
            if let Some(run_id) = run_id.as_deref() {
                self.service
                    .repository()
                    .advance_run_for_scene_commit(run_id, &replay)
                    .await?;
            }
            return Ok(replay);
        }

        if let Some(run_id) = run_id.as_deref() {
            self.validate_commit_scene_run(run_id, &input, expected_phase)
                .await?;
        } else if expected_phase.is_some() {
            anyhow::bail!("expected_phase requires run_id");
        }

        let output = self.service.commit_scene(input).await?;

        if !dry_run
            && output.blocking_count == 0
            && let Some(run_id) = run_id.as_deref()
        {
            self.service
                .repository()
                .advance_run_for_scene_commit(run_id, &output)
                .await?;
        }
        Ok(output)
    }

    /// Preflight the run phase assertion BEFORE the prose transaction opens, so
    /// a mismatched expected phase cannot leave a live commit behind.
    async fn validate_commit_scene_run(
        &self,
        run_id: &str,
        input: &CommitSceneInput,
        expected_phase: Option<CommitSceneRunPhase>,
    ) -> anyhow::Result<()> {
        let repo = self.service.repository();
        let (run, chapters, scenes, checkpoints) = repo
            .get_authoring_run(run_id)
            .await?
            .with_context(|| format!("authoring run {run_id} not found"))?;
        if matches!(run.status.as_str(), "completed" | "paused" | "cancelled") {
            anyhow::bail!(
                "authoring run {run_id} is {}; cannot commit a scene into it",
                run.status
            );
        }
        if input.project_id != run.project_id {
            anyhow::bail!(
                "commit_scene run integration requires project {} but the payload targets {}",
                run.project_id,
                input.project_id
            );
        }
        let branch_id = match input
            .branch_id
            .as_deref()
            .map(str::trim)
            .filter(|branch| !branch.is_empty())
        {
            Some(branch_id) => branch_id.to_string(),
            None => repo.active_branch_id_public(&input.project_id).await?,
        };
        if branch_id != run.active_branch_id {
            anyhow::bail!(
                "commit_scene run integration requires branch {} but the payload targets {}",
                run.active_branch_id,
                branch_id
            );
        }
        let (book_number, chapter_number, scene_order) = match input.scene_id.as_deref() {
            Some(scene_id) => {
                let scene = repo.get_scene(scene_id).await?;
                if scene.project_id != run.project_id {
                    anyhow::bail!(
                        "scene {scene_id} does not belong to authoring run {run_id}'s project"
                    );
                }
                if scene.branch_id != run.active_branch_id {
                    anyhow::bail!(
                        "scene {scene_id} does not belong to authoring run {run_id}'s branch"
                    );
                }
                (scene.book_number, scene.chapter_number, scene.scene_order)
            }
            None => (
                input
                    .book_number
                    .context("commit_scene run integration requires book_number or scene_id")?,
                input
                    .chapter_number
                    .context("commit_scene run integration requires chapter_number or scene_id")?,
                input
                    .scene_order
                    .context("commit_scene run integration requires scene_order or scene_id")?,
            ),
        };
        if book_number != run.book_number {
            anyhow::bail!(
                "commit_scene run integration requires book {} but the payload targets {}",
                run.book_number,
                book_number
            );
        }
        let state = map_records_to_harness(&run, &chapters, &scenes, &checkpoints);
        let (chapter_index, scene_index) =
            authoring_scene_indices(&state, chapter_number, scene_order).with_context(|| {
                format!(
                    "scene {chapter_number}.{scene_order} is not part of authoring run {run_id}"
                )
            })?;
        let current = &state.chapters[chapter_index].scenes[scene_index];
        anyhow::ensure!(
            current.replacement_for_revision.is_none(),
            "authoring scene has a pending replacement; call authoring_execute_next before committing"
        );
        let revision_pending = current.verify_status.as_deref() == Some("findings")
            || current
                .draft_diagnostics
                .as_ref()
                .is_some_and(|diagnostics| {
                    diagnostics.host_revision_handoff == Some(HostRevisionHandoff::Publishing)
                });
        anyhow::ensure!(
            input.dry_run || !revision_pending,
            "authoring scene has a pending revision. Call authoring_execute_next and use authoring_save_scene_draft if it issues a host revision handoff"
        );
        if let Some(expected) = expected_phase {
            let actual = serde_json::to_value(current.phase)?
                .as_str()
                .unwrap_or_default()
                .to_string();
            let expected = serde_json::to_value(expected)?
                .as_str()
                .unwrap_or_default()
                .to_string();
            if actual != expected {
                anyhow::bail!(
                    "expected_phase {expected:?} does not match the run scene's current phase {actual:?}"
                );
            }
        }
        Ok(())
    }
}
