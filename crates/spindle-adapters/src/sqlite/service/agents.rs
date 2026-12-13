use super::*;

impl SqliteSpindleService {
    // =========================================================================
    // Agent / config tools (delegate to model_router; no DB work)
    // =========================================================================

    pub fn list_agents(&self) -> Result<ListAgentsOutput> {
        self.repository.model_router().list_agents()
    }

    pub fn agent_config_error(&self) -> Result<Option<String>> {
        self.repository.model_router().config_error()
    }

    pub fn agent_routing_config(&self) -> Result<spindle_core::models::AgentRoutingConfigOutput> {
        self.repository.model_router().routing_config()
    }

    pub fn model_routes(&self) -> Result<Vec<spindle_core::models::ModelRouteSummary>> {
        use crate::ai::adapter_pulls_canon_via_mcp;
        Ok(self
            .repository
            .model_router()
            .list_route_bindings()?
            .into_iter()
            .map(|binding| {
                let caller_should_send_brief =
                    adapter_pulls_canon_via_mcp(&binding.route.adapter_kind);
                spindle_core::models::ModelRouteSummary {
                    route_name: binding.route.route_name,
                    adapter_kind: binding.route.adapter_kind,
                    model_name: binding.route.model_name,
                    purpose: binding.route.purpose,
                    rating: binding.rating,
                    caller_should_send_brief,
                }
            })
            .collect())
    }

    pub fn draft_dispatch_snapshot(
        &self,
        rating: spindle_core::models::ContentRating,
    ) -> Result<spindle_core::models::DraftDispatchSnapshot> {
        self.repository
            .model_router()
            .draft_dispatch_snapshot(rating.as_str())
    }

    pub fn configure_agents(&self, input: ConfigureAgentsInput) -> Result<ConfigureAgentsOutput> {
        self.repository
            .model_router()
            .configure(input.config_path.as_deref())
    }

    pub async fn test_agent(&self, input: TestAgentInput) -> Result<TestAgentOutput> {
        let mut context = crate::ai::RequestContext {
            project_id: input.project_id.clone(),
            book_id: input.book_id.clone(),
            chapter_id: input.chapter_id.clone(),
            scene_id: input.scene_id.clone(),
            run_id: input.run_id.clone(),
            prompt_template_id: input.prompt_template_id.clone(),
            prompt_version: input.prompt_version.clone(),
            context_packet_hash: input.context_packet_hash.clone(),
        };
        self.resolve_generation_run(&mut context).await?;
        let scope = crate::sqlite::repository::GenerationScope::from(&context);
        let context = (!context.is_empty()).then_some(context);
        let (mut output, call_id) = self
            .repository
            .model_router()
            .test_agent_with_context_and_call_id(
                &input.agent_id,
                input.test_prompt.as_deref(),
                input.route.as_deref(),
                input.rating.as_deref(),
                context,
                true,
            )
            .await?;
        if output.route_name == "draft" && !output.output.trim().is_empty() {
            let receipt = self
                .register_scoped_generation_receipt(
                    &output.route_name,
                    input.rating.as_deref(),
                    &output.model_name,
                    &output.output,
                    call_id.into_iter().collect(),
                    scope,
                    None,
                )
                .await?;
            output.generation_id = Some(receipt.id);
            output.generation_agent_id = Some(receipt.agent_id);
            output.generation_output_sha256 = Some(receipt.output_sha256);
        }
        Ok(output)
    }

    pub async fn set_arc_pacing_constraints(
        &self,
        input: SetArcPacingConstraintsInput,
    ) -> Result<SetArcPacingConstraintsOutput> {
        let pool = self.repository.pool();
        let write = || self.set_arc_pacing_constraints_on_active_branch(input);
        if pool.in_application_transaction() {
            write().await
        } else {
            pool.application_transaction(true, write).await
        }
    }

    async fn set_arc_pacing_constraints_on_active_branch(
        &self,
        input: SetArcPacingConstraintsInput,
    ) -> Result<SetArcPacingConstraintsOutput> {
        let branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        let arc = self
            .repository
            .list_character_arcs_by_project_and_branch(&input.project_id, &branch_id)
            .await?
            .into_iter()
            .find(|arc| arc.id == input.character_arc_id && arc.archived_at.is_none())
            .context("character arc is unavailable on the requested project's active branch")?;
        let tracker = self
            .repository
            .list_pacing_trackers_by_project_and_branch(&input.project_id, &branch_id)
            .await?
            .into_iter()
            .find(|tracker| tracker.character_arc_id == arc.id && tracker.branch_id == branch_id);
        let tracker = if let Some(tracker) = tracker {
            tracker
        } else {
            self.repository
                .create_pacing_tracker_on_branch(&branch_id, &input.project_id, &arc.id)
                .await?
        };
        self.repository
            .set_arc_pacing_constraints(
                &tracker.id,
                input.per_book_budget,
                input.max_progress_per_chapter,
                input.milestone_spacing,
                input.sprint_allowance,
                input.regression_budget,
            )
            .await?;
        self.repository
            .recompute_pacing_for_arc(arc, &branch_id, None)
            .await?;
        Ok(SetArcPacingConstraintsOutput {
            pacing_tracker_id: tracker.id,
        })
    }

    /// UPSERT a character's voice profile + clear voice_drift validator
    /// findings on the active branch + log a session_activity. Mirrors the
    /// SurrealDB service flow, simplified by skipping the
    /// voice_profile_affected_scene_ids helper (which isn't ported) — the
    /// findings clear runs branch-wide for the voice_drift validator instead.
    pub async fn set_character_voice_profile(
        &self,
        input: SetCharacterVoiceProfileInput,
    ) -> Result<SetCharacterVoiceProfileOutput> {
        if input.profile.updated_at.is_some() {
            anyhow::bail!("voice profile updated_at is server-managed and must be omitted");
        }

        let character = self.repository.get_character(&input.character_id).await?;
        if character.project_id != input.project_id {
            anyhow::bail!("character does not belong to the requested project");
        }
        let active_branch_id = self
            .repository
            .active_branch_id_public(&input.project_id)
            .await?;
        // Profiles are keyed only by character_id; inherited writes would
        // mutate the parent and every sibling that reads this character.
        if character.branch_id != active_branch_id {
            anyhow::bail!("character must belong to the active branch");
        }

        // Validate established_in_scene_id if present.
        if let Some(scene_id) = input.profile.established_in_scene_id.as_deref() {
            let scene = self.repository.get_scene(scene_id).await?;
            if scene.project_id != input.project_id {
                anyhow::bail!("established_in_scene_id must belong to the requested project");
            }
            if !self
                .repository
                .branch_inherits_from(&input.project_id, &active_branch_id, &scene.branch_id)
                .await?
            {
                anyhow::bail!("established_in_scene_id must belong to the active branch");
            }
        }

        let stored = self
            .repository
            .set_character_voice_profile(&character.id, &input.profile)
            .await?;
        // Branch-wide voice_drift resolution as a simplification of the
        // SurrealDB voice_profile_affected_scene_ids helper.
        self.resolve_phase_four_caches(
            &input.project_id,
            &active_branch_id,
            &[PhaseFourCacheId::VoiceDrift],
        )
        .await?;
        let _ = self
            .repository
            .append_session_activity(AppendSessionActivityParams {
                project_id: input.project_id.clone(),
                branch_id: active_branch_id.clone(),
                kind: "voice_profile_set".to_string(),
                subject_table: Some("character".to_string()),
                subject_id: Some(character.id.clone()),
                summary: format!("updated voice profile for {}", character.name),
                details_json: Some(serde_json::json!({
                    "character_id": character.id,
                    "character_name": character.name,
                    "tone": stored.tone,
                    "vocabulary_count": stored.vocabulary.len(),
                    "sentence_structure_count": stored.sentence_structure.len(),
                    "tics_count": stored.tics.len(),
                    "forbidden_words_count": stored.forbidden_words.len(),
                    "example_lines_count": stored.example_lines.len(),
                    "established_in_scene_id": stored.established_in_scene_id,
                })),
            })
            .await;

        Ok(SetCharacterVoiceProfileOutput {
            character_id: input.character_id,
            branch_id: active_branch_id,
            profile: CharacterVoiceProfileData {
                tone: stored.tone,
                vocabulary: stored.vocabulary,
                sentence_structure: stored.sentence_structure,
                tics: stored.tics,
                forbidden_words: stored.forbidden_words,
                example_lines: stored.example_lines,
                established_in_scene_id: stored.established_in_scene_id,
                updated_at: stored.updated_at.map(|t| t.to_rfc3339()),
            },
            activity_id: None,
        })
    }
}
