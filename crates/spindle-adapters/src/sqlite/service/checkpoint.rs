use super::*;
use crate::sqlite::repository::CheckpointKey;
use crate::sqlite::source_bridge::{
    SourceFileObservations, observe_source_files, source_file_fingerprints,
};
use spindle_core::models::{
    CheckConsistencyInput, CheckpointReportArtifact, ConsistencyScopeInput,
    CreateSavePointResponse, StandaloneCheckpoint, StoryPlacement,
};

struct InitialCheckpointReport {
    start_chapter: i32,
    end_chapter: i32,
    consistency: serde_json::Value,
    deep_consistency_instruction: String,
    sampled_review_instruction: String,
    pacing_overview: serde_json::Value,
    chapter_summaries: serde_json::Value,
    narrative_promises: serde_json::Value,
    sampled_scene_ids: Vec<String>,
}

impl InitialCheckpointReport {
    fn complete(self, save_point: CreateSavePointOutput) -> CheckpointReportArtifact {
        CheckpointReportArtifact {
            version: 1,
            start_chapter: self.start_chapter,
            end_chapter: self.end_chapter,
            save_point,
            consistency: self.consistency,
            deep_consistency: None,
            deep_consistency_status: "pending_deep_consistency".to_owned(),
            deep_consistency_instruction: self.deep_consistency_instruction,
            sampled_reviews: Vec::new(),
            sampled_review_status: "pending_dual_persona_review".to_owned(),
            sampled_review_instruction: self.sampled_review_instruction,
            pacing_overview: self.pacing_overview,
            chapter_summaries: self.chapter_summaries,
            narrative_promises: self.narrative_promises,
            sampled_scene_ids: self.sampled_scene_ids,
            reader_sim: None,
        }
    }
}

impl SqliteSpindleService {
    pub async fn create_standalone_checkpoint(
        &self,
        input: CreateSavePointInput,
        mut scope: StandaloneCheckpoint,
    ) -> Result<CreateSavePointResponse> {
        anyhow::ensure!(
            !scope.run_id.trim().is_empty() && scope.run_id.len() <= 100,
            "invalid standalone checkpoint run ID"
        );
        scope.run_id = format!("standalone:{}", scope.run_id);
        let (response, _) = self.prepare_checkpoint(input, scope).await?;
        Ok(response)
    }

    /// Prepare one verified snapshot and the exact durable initial report
    /// that describes it. The read snapshot never holds the writer lock.
    pub async fn prepare_checkpoint(
        &self,
        input: CreateSavePointInput,
        scope: StandaloneCheckpoint,
    ) -> Result<(CreateSavePointResponse, CheckpointKey)> {
        let project_id = &input.project_id;
        let repo = &self.repository;
        let (key, prepared) = repo
            .pool()
            .read_snapshot(async {
                let key = repo.checkpoint_key(project_id, &scope).await?;
                self.validate_checkpoint_scope(project_id, &scope).await?;
                let source_files =
                    observe_source_files(repo.checkpoint_source_paths(&key).await?).await?;
                let key =
                    key.with_source_file_fingerprints(source_file_fingerprints(&source_files))?;
                let prepared = if repo
                    .checkpoint_operation(&key)
                    .await?
                    .is_none_or(|op| op.report_json.is_none())
                {
                    Some(
                        Box::pin(self.initial_checkpoint_report(project_id, &scope, &source_files))
                            .await?,
                    )
                } else {
                    None
                };
                Ok((key, prepared))
            })
            .await?;

        let operation = repo.begin_checkpoint(&key).await?;
        let save_point = self
            .create_save_point_checked(
                input,
                Some(&scope.branch_id),
                &operation.save_point_id,
                Some(&key),
            )
            .await
            .with_context(|| {
                format!(
                    "failed to create save point for checkpoint {}-{}",
                    scope.start_chapter, scope.end_chapter
                )
            })?;
        let prepared = prepared
            .map(|report| serde_json::to_string(&report.complete(save_point.clone())))
            .transpose()?;
        key.verify_source_files().await?;
        let staged = repo
            .stage_checkpoint_report(&key, &save_point.save_point_id, prepared)
            .await?;
        key.verify_source_files().await?;
        let checkpoint_report: CheckpointReportArtifact = serde_json::from_str(&staged)?;
        anyhow::ensure!(
            checkpoint_report.save_point.save_point_id == save_point.save_point_id
                && checkpoint_report.save_point.branch_id == save_point.branch_id
                && checkpoint_report.start_chapter == scope.start_chapter
                && checkpoint_report.end_chapter == scope.end_chapter,
            "staged checkpoint report does not match its operation"
        );
        Ok((
            CreateSavePointResponse {
                save_point,
                checkpoint_report: Some(checkpoint_report),
            },
            key,
        ))
    }

    async fn validate_checkpoint_scope(
        &self,
        project_id: &str,
        scope: &StandaloneCheckpoint,
    ) -> Result<()> {
        let StandaloneCheckpoint {
            book_number,
            start_chapter,
            end_chapter,
            branch_id,
            sampled_scene_ids,
            ..
        } = scope;
        let sampled_scene_ids = sampled_scene_ids
            .as_deref()
            .context("missing checkpoint sample")?;
        for chapter in [*start_chapter, *end_chapter] {
            self.repository
                .get_chapter_by_number(project_id, *book_number, chapter)
                .await
                .with_context(|| format!("checkpoint chapter {chapter} does not exist"))?;
        }
        let effective_scenes = self
            .repository
            .list_scenes_resolved_for_branch(project_id, branch_id)
            .await?;
        anyhow::ensure!(
            sampled_scene_ids
                .iter()
                .all(|id| effective_scenes.iter().any(|scene| {
                    scene.id == *id
                        && scene.book_number == *book_number
                        && (*start_chapter..=*end_chapter).contains(&scene.chapter_number)
                })),
            "checkpoint sampled scene is outside the effective chapter range"
        );

        Ok(())
    }

    async fn initial_checkpoint_report(
        &self,
        project_id: &str,
        scope: &StandaloneCheckpoint,
        source_files: &SourceFileObservations,
    ) -> Result<InitialCheckpointReport> {
        let StandaloneCheckpoint {
            book_number,
            start_chapter,
            end_chapter,
            branch_id,
            sampled_scene_ids,
            ..
        } = scope;
        let sampled_scene_ids = sampled_scene_ids
            .as_ref()
            .context("missing checkpoint sample")?;
        let consistency = self
            .check_checkpoint_consistency(
                CheckConsistencyInput {
                    deep_scan_offset: None,
                    project_id: project_id.to_owned(),
                    scope: ConsistencyScopeInput::chapter_range(
                        *book_number,
                        *start_chapter,
                        *book_number,
                        *end_chapter,
                    ),
                    checks: Vec::new(),
                    severity_filter: Vec::new(),
                    deep_check: Some(false),
                    semantic_mode: None,
                    semantic_host_reports: Vec::new(),
                    subjects: Vec::new(),
                    format: None,
                    budget_tokens: None,
                },
                source_files,
            )
            .await
            .with_context(|| {
                format!(
                    "failed to run consistency check for chapters {start_chapter}-{end_chapter}"
                )
            })?;

        Ok(InitialCheckpointReport {
            start_chapter: *start_chapter,
            end_chapter: *end_chapter,
            consistency: serde_json::to_value(consistency)?,
            deep_consistency_instruction: format!(
                "Run check_consistency for project {project_id} over book {book_number} chapters {start_chapter}-{end_chapter} with deep_check=true, \
                 then call authoring_record_checkpoint_audit with the returned consistency payload."
            ),
            sampled_review_instruction: format!(
                "Run dual-persona review for sampled scenes [{}], inspect this checkpoint report, \
                 revise any fixable local craft/continuity/system-UI findings before approval, \
                 then call authoring_review_checkpoint with operator directives. Do not ask \
                 'revise or approve?' unless the finding requires an operator plot, canon, \
                 content-boundary, relationship-direction, or author-intent decision.",
                sampled_scene_ids.join(", ")
            ),
            pacing_overview: self
                .pacing_overview_at(
                    project_id,
                    branch_id,
                    Some(StoryPlacement {
                        book_number: *book_number,
                        chapter_number: *end_chapter,
                        scene_order: None,
                        note: None,
                    }),
                )
                .await?,
            chapter_summaries: self
                .read_project_resource(project_id, "chapter-summaries")
                .await?,
            narrative_promises: self
                .read_project_resource(project_id, "narrative-promises")
                .await?,
            sampled_scene_ids: sampled_scene_ids.clone(),
        })
    }
}
