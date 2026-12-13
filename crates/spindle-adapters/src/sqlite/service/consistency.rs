use super::consistency_jobs::{
    ConsistencyJob, ConsistencyJobState, ConsistencyJobTracker, ConsistencyProgressSink,
};
use super::*;
use crate::sqlite::source_bridge::{
    SourceFileObservations, evaluate_observed_scene_divergence, evaluate_scene_divergence,
};

use spindle_core::canon::{
    KnowledgeValidationFactV1, SceneValidationInputV1, SecretValidationCandidateV1,
    detect_knowledge_dialogue_reference, detect_knowledge_reference,
    detect_secret_generic_disclosure, detect_secret_narration_leak,
    folded_dialogue_speaker_candidates, secret_dialogue_assertion_with_folded_antecedent,
    secret_dialogue_assertion_with_resolver,
};
use spindle_core::character_mentions::{CharacterMentionRecord, CharacterMentionResolver};
use spindle_core::models::PriceMention;

impl SqliteSpindleService {
    /// Run the consistency validator suite over a project.
    ///
    /// Fast (`deep_check = false`) audits run inline and always return
    /// `status: "complete"`. Deep audits run as a detached job: this call
    /// starts or joins the job for this exact scope and audit-input fingerprint
    /// (including prose inherited from parent branches), waits briefly, then
    /// returns either the finished audit or
    /// `status: "in_progress"` with the job id and the deep checks finished so
    /// far. A retry with the same scope and audit inputs joins the same job or
    /// collects its result. Jobs are in-memory: a server restart drops the job
    /// and the next call starts fresh; per-scene deep-tier cache rows survive,
    /// so already-analyzed scenes are not re-paid.
    ///
    /// Phase-4 fan-out (`canonical_fact_prose_drift`,
    /// `world_rule_semantic_drift`, `voice_drift`, `retcon_reachability`)
    /// is wired through `run_phase_four_validator_checks_for_scenes` and
    /// the results are grouped into `report_sections`. Setting
    /// `deep_check = true` additionally invokes the model-router-driven
    /// `deep_world_rule_compliance_issues` audit on top of the pattern-
    /// based path. `scene_divergence` is wired through
    /// `evaluate_scene_divergence` in `super::source_bridge`.
    pub async fn check_consistency(
        &self,
        input: spindle_core::models::CheckConsistencyInput,
    ) -> Result<spindle_core::models::CheckConsistencyOutput> {
        self.check_consistency_with_progress(input, None).await
    }

    /// Same as [`Self::check_consistency`], with an optional progress sink
    /// used by the MCP layer to forward `notifications/progress` after each
    /// deep-tier check.
    pub async fn check_consistency_with_progress(
        &self,
        input: spindle_core::models::CheckConsistencyInput,
        progress_sink: Option<ConsistencyProgressSink>,
    ) -> Result<spindle_core::models::CheckConsistencyOutput> {
        let planned = if input.deep_check.unwrap_or(false) {
            planned_deep_stages(&requested_checks(&input.checks), input.semantic_mode)
        } else {
            Vec::new()
        };
        if planned.is_empty() {
            // Fast audits and deep audits without a deep stage finish inline.
            // Keep the large scan future out of the MCP and checkpoint futures.
            let mut output = Box::pin(self.run_consistency_checks(input, None, None)).await?;
            output.status = spindle_core::models::ConsistencyStatus::Complete;
            return Ok(output);
        }

        let (job_key, scoped) = self.consistency_job_key(&input).await?;
        let existing = self.lookup_consistency_job(&job_key)?;
        let (job, started) = match existing {
            Some(job) => (job, false),
            None => {
                self.spawn_consistency_job(&job_key, input.clone(), planned, progress_sink.clone())?
            }
        };
        if !started && let Some(sink) = progress_sink {
            job.add_sink(sink)?;
        }

        // A finished job stays collectable for a short retention window.
        if let Some(output) = job.completed_output()? {
            return Ok(output);
        }

        let mut state = job.state.clone();
        let terminal: Option<ConsistencyJobState> = {
            let settled = tokio::time::timeout(
                self.consistency_job_join_wait,
                state.wait_for(|state| !matches!(state, ConsistencyJobState::Running)),
            )
            .await;
            match settled {
                Ok(Ok(guard)) => Some(guard.clone()),
                // Sender dropped without a terminal state (the job task was
                // torn down, e.g. a panic). Surface it as a failure and clear
                // the registry entry instead of joining a corpse forever.
                Ok(Err(_)) => Some(ConsistencyJobState::Failed(
                    "job task ended without a result".to_string(),
                )),
                Err(_) => None,
            }
        };

        if let Some(terminal) = terminal {
            match terminal {
                ConsistencyJobState::Done => {
                    if let Some(output) = job.completed_output()? {
                        return Ok(output);
                    }
                }
                ConsistencyJobState::Failed(message) => {
                    // Only remove THIS job. A replacement may already have
                    // taken the key after the failed task published its state.
                    self.clear_consistency_job(&job_key, &job.job_id)?;
                    anyhow::bail!("deep consistency check failed: {message}");
                }
                ConsistencyJobState::Running => {}
            }
        }

        self.consistency_partial_output(&input, &job, &scoped)
    }

    /// Start a detached deep-check job. Returns the job and whether this call
    /// created it; a racing caller gets the existing job and must register its
    /// own progress sink.
    fn spawn_consistency_job(
        &self,
        job_key: &str,
        input: spindle_core::models::CheckConsistencyInput,
        planned: Vec<String>,
        progress_sink: Option<ConsistencyProgressSink>,
    ) -> Result<(ConsistencyJob, bool)> {
        let job_id = format!("consistency-{}", ulid::Ulid::new());
        let (tx, rx) = tokio::sync::watch::channel(ConsistencyJobState::Running);
        let shared = std::sync::Arc::new(std::sync::Mutex::new(
            super::consistency_jobs::ConsistencyJobShared {
                checks_completed: Vec::new(),
                checks_pending: planned,
                issues: Vec::new(),
                audit_coverage: Vec::new(),
                result: None,
                sinks: progress_sink.into_iter().collect(),
            },
        ));
        let job = ConsistencyJob {
            job_id: job_id.clone(),
            state: rx,
            shared: shared.clone(),
        };
        {
            let mut guard = self
                .consistency_jobs
                .lock()
                .map_err(|_| poisoned_lock("consistency job registry lock"))?;
            // Re-check under the lock: another caller may have registered a job
            // for this key between our lookup and here.
            if let Some(existing) = guard.get(job_key) {
                return Ok((existing.clone(), false));
            }
            guard.insert(job_key.to_string(), job.clone());
        }

        let service = self.clone();
        let job_key_owned = job_key.to_string();
        let job_id_owned = job_id.clone();
        let tracker = ConsistencyJobTracker::new(job_id, shared);
        tokio::spawn(async move {
            #[cfg(any(test, feature = "test-support"))]
            if let Some(gate) = service.consistency_job_gate.clone()
                && let Ok(permit) = gate.acquire().await
            {
                drop(permit);
            }

            #[cfg(any(test, feature = "test-support"))]
            let outcome = if service
                .consistency_job_fail_next
                .swap(false, std::sync::atomic::Ordering::SeqCst)
            {
                Err(anyhow::anyhow!("injected deep consistency failure"))
            } else {
                service
                    .run_consistency_checks(input, Some(&tracker), None)
                    .await
            };
            #[cfg(not(any(test, feature = "test-support")))]
            let outcome = service
                .run_consistency_checks(input, Some(&tracker), None)
                .await;
            let terminal = match outcome {
                Ok(mut output) => {
                    output.status = spindle_core::models::ConsistencyStatus::Complete;
                    output.job_id = Some(tracker.job_id().to_string());
                    output.checks_completed = tracker.completed_checks();
                    output.checks_pending.clear();
                    tracker.complete(output);
                    ConsistencyJobState::Done
                }
                Err(error) => {
                    tracing::warn!(
                        job_id = %tracker.job_id(),
                        error = %format!("{error:#}"),
                        "deep consistency job failed"
                    );
                    tracker.fail();
                    ConsistencyJobState::Failed(format!("{error:#}"))
                }
            };
            // Best-effort: a dropped receiver just means nobody is waiting.
            let _ = tx.send(terminal);
            // Leave the finished result for a retry to collect, then reap it so
            // the registry cannot grow without bound.
            tokio::time::sleep(service.consistency_job_retention).await;
            if let Err(error) = service.clear_consistency_job(&job_key_owned, &job_id_owned) {
                tracing::warn!(
                    error = %format!("{error:#}"),
                    "consistency job reaper could not clear its registry entry"
                );
            }
        });

        Ok((job, true))
    }

    pub(super) fn lookup_consistency_job(&self, job_key: &str) -> Result<Option<ConsistencyJob>> {
        Ok(self
            .consistency_jobs
            .lock()
            .map_err(|_| poisoned_lock("consistency job registry lock"))?
            .get(job_key)
            .cloned())
    }

    /// Remove a registry entry only when it still belongs to `job_id`. A
    /// failed task's reaper must not evict a replacement that reused the key.
    pub(super) fn clear_consistency_job(&self, job_key: &str, job_id: &str) -> Result<bool> {
        let mut guard = self
            .consistency_jobs
            .lock()
            .map_err(|_| poisoned_lock("consistency job registry lock"))?;
        let matches = guard.get(job_key).is_some_and(|job| job.job_id == job_id);
        if matches {
            guard.remove(job_key);
        }
        Ok(matches)
    }

    /// Key a job by the request scope plus a fingerprint of the scoped prose
    /// and the non-prose records the audit reads. A retry over unchanged audit
    /// inputs joins the same job; an edit, scope change, or check-selection
    /// change starts a separate audit.
    async fn consistency_job_key(
        &self,
        input: &spindle_core::models::CheckConsistencyInput,
    ) -> Result<(String, Vec<crate::sqlite::records::Scene>)> {
        use sha2::{Digest, Sha256};

        let branch = self.repository.get_active_branch(&input.project_id).await?;
        let scope = input
            .scope
            .to_scope()
            .map_err(|error| anyhow::anyhow!("{error}"))?;
        let scenes = crate::format::scoped_scenes(
            self.repository
                .list_scenes_by_project_and_branch(&input.project_id, &branch.id)
                .await?,
            &scope,
        );
        // `retcon_reachability` scans the resolved spine, which includes
        // inherited parent scenes. Fingerprint those too: editing an inherited
        // parent scene changes the audit without changing any child-branch row.
        let resolved_scenes = crate::format::scoped_scenes(
            self.repository
                .list_scenes_resolved_for_branch(&input.project_id, &branch.id)
                .await?,
            &scope,
        );

        let mut checks = input.checks.clone();
        checks.sort();
        checks.dedup();
        let mut severities = input.severity_filter.clone();
        severities.sort();
        severities.dedup();
        let mut subjects = input.subjects.clone();
        subjects.sort();
        subjects.dedup();
        let semantic_reports = serde_json::to_vec(&input.semantic_host_reports)?;

        let dependency_fingerprint = self
            .consistency_dependency_fingerprint(&input.project_id, &branch.id)
            .await?;

        let mut hasher = Sha256::new();
        hasher.update(b"spindle-deep-consistency-job-v2\n");
        hasher.update(input.project_id.as_bytes());
        hasher.update(b"\n");
        hasher.update(branch.id.as_bytes());
        hasher.update(b"\n");
        hasher.update(&dependency_fingerprint);
        hasher.update(b"\n");
        hasher.update(serde_json::to_vec(&(
            &input.scope,
            &checks,
            &severities,
            input.deep_scan_offset,
            &subjects,
            input.semantic_mode,
            &semantic_reports,
            input.format,
            input.budget_tokens,
        ))?);
        for scene in &resolved_scenes {
            hasher.update(scene.id.as_bytes());
            hasher.update(b"\0");
            hasher.update(scene_revision_fingerprint(scene).as_bytes());
            hasher.update(b"\n");
        }
        Ok((
            format!("{}|{}|{:x}", input.project_id, branch.id, hasher.finalize()),
            scenes,
        ))
    }

    /// Fingerprint the non-prose records the audit reads. The job key already
    /// covers the scoped prose; this covers plans, promises, rules, canon,
    /// character state, and the other inputs a deep check can depend on, so a
    /// non-prose edit starts a fresh audit instead of collecting a stale
    /// result. Keep this list in sync with the repository reads in the check
    /// suite.
    async fn consistency_dependency_fingerprint(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<u8>> {
        use sha2::{Digest, Sha256};

        let mut hasher = Sha256::new();
        hasher.update(b"spindle-consistency-dependencies-v1\n");
        macro_rules! hash_records {
            ($label:literal, $records:expr) => {{
                hasher.update($label.as_bytes());
                hasher.update(b"\0");
                hasher.update(serde_json::to_vec(&$records)?);
                hasher.update(b"\n");
            }};
        }
        // A few storage-only records do not derive Serialize; their Debug
        // representation still covers every field for a change fingerprint.
        macro_rules! hash_debug {
            ($label:literal, $records:expr) => {{
                hasher.update($label.as_bytes());
                hasher.update(b"\0");
                hasher.update(format!("{:?}", $records).as_bytes());
                hasher.update(b"\n");
            }};
        }

        hash_records!("project", self.repository.get_project(project_id).await?);
        hash_records!("branch", self.repository.get_branch(branch_id).await?);
        hash_debug!(
            "project_calendar",
            self.repository.get_project_calendar(project_id).await?
        );
        hash_records!(
            "books",
            self.repository.list_books_by_project(project_id).await?
        );
        hash_records!(
            "chapter_summaries",
            self.repository
                .list_chapter_summaries_by_project(project_id)
                .await?
        );
        hash_records!(
            "chapter_plans",
            self.repository
                .list_chapter_plans_by_project(project_id)
                .await?
        );
        hash_records!(
            "scene_beat_annotations",
            self.repository
                .list_scene_beat_annotations_by_project(project_id)
                .await?
        );
        hash_records!(
            "narrative_promises",
            self.repository
                .list_narrative_promises_by_project(project_id)
                .await?
        );
        hash_records!(
            "pacing_configs",
            self.repository
                .list_pacing_configs_by_project(project_id)
                .await?
        );
        hash_records!(
            "pacing_curves",
            self.repository
                .list_pacing_curves_by_project(project_id)
                .await?
        );
        hash_records!(
            "pacing_trackers",
            self.repository
                .list_pacing_trackers_by_project(project_id)
                .await?
        );
        hash_records!(
            "characters",
            self.repository
                .list_characters_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "character_states",
            self.repository
                .list_character_states_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "character_arcs",
            self.repository
                .list_character_arcs_by_project(project_id)
                .await?
        );
        hash_records!(
            "voice_profiles",
            self.repository
                .list_voice_profiles_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "emotional_profiles",
            self.repository
                .list_all_character_emotional_profiles(project_id)
                .await?
        );
        hash_records!(
            "relationships",
            self.repository
                .list_relationships_by_branch(branch_id)
                .await?
        );
        hash_records!(
            "locations",
            self.repository
                .list_locations_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "factions",
            self.repository
                .list_factions_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "religions",
            self.repository
                .list_religions_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "economies",
            self.repository
                .list_economies_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "terms",
            self.repository
                .list_terms_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "world_rules",
            self.repository
                .list_world_rules_by_project(project_id)
                .await?
        );
        hash_records!(
            "canonical_facts",
            self.repository
                .list_active_canonical_facts_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "knowledge_facts",
            self.repository
                .list_knowledge_facts_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "future_knowledge",
            self.repository
                .list_future_knowledge_by_project(project_id)
                .await?
        );
        hash_debug!(
            "quantity_schemes",
            self.repository
                .list_project_quantity_schemes(project_id, branch_id)
                .await?
        );
        hash_records!(
            "quantity_states",
            self.repository
                .list_quantity_states_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "timeline_events",
            self.repository
                .list_timeline_events_by_project(project_id)
                .await?
        );
        hash_records!(
            "scene_clocks",
            self.repository
                .list_scene_clocks_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "temporal_interventions",
            self.repository
                .list_temporal_interventions_by_project(project_id)
                .await?
        );
        hash_records!(
            "plot_lines",
            self.repository
                .list_plot_lines_by_project(project_id)
                .await?
        );
        hash_records!(
            "conflicts",
            self.repository
                .list_conflicts_by_project(project_id)
                .await?
        );
        hash_records!(
            "themes",
            self.repository.list_themes_by_project(project_id).await?
        );
        hash_records!(
            "motifs",
            self.repository.list_motifs_by_project(project_id).await?
        );
        hash_records!(
            "scene_source_links",
            self.repository
                .list_scene_source_links_by_project(project_id)
                .await?
        );
        hash_records!(
            "research_sources",
            self.repository
                .list_research_sources_by_project(project_id)
                .await?
        );
        hash_records!(
            "research_notes",
            self.repository
                .list_research_notes_by_project(project_id)
                .await?
        );
        hash_records!(
            "research_claims",
            self.repository
                .list_research_claims_by_project(project_id)
                .await?
        );
        hash_records!(
            "research_usages",
            self.repository
                .list_research_usages_by_project(project_id)
                .await?
        );
        hash_records!(
            "world_states",
            self.repository
                .list_world_states_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "system_overlays",
            self.repository
                .list_system_overlays_by_project_and_branch(project_id, branch_id)
                .await?
        );
        hash_records!(
            "style_directive",
            self.style_directive_for(project_id, branch_id).await?
        );
        Ok(hasher.finalize().to_vec())
    }

    /// Build the honest partial response for a still-running job: findings
    /// banked so far, the deep checks already finished, and the checks still
    /// pending. Markdown is omitted because a partial report must not read like
    /// a finished one.
    fn consistency_partial_output(
        &self,
        input: &spindle_core::models::CheckConsistencyInput,
        job: &ConsistencyJob,
        scenes: &[crate::sqlite::records::Scene],
    ) -> Result<spindle_core::models::CheckConsistencyOutput> {
        use spindle_core::models::{ConsistencyStatus, ConsistencySummary};

        let snapshot = job.snapshot()?;
        let mut issues = snapshot.issues;
        if let Some(allowed) = requested_severities(&input.severity_filter)? {
            issues.retain(|issue| allowed.contains(issue.severity.as_str()));
        }
        let summary = ConsistencySummary {
            error_count: issues
                .iter()
                .filter(|issue| issue.severity == "error")
                .count(),
            warning_count: issues
                .iter()
                .filter(|issue| issue.severity == "warning")
                .count(),
            info_count: issues
                .iter()
                .filter(|issue| issue.severity == "info")
                .count(),
        };
        Ok(spindle_core::models::CheckConsistencyOutput {
            status: ConsistencyStatus::InProgress,
            job_id: Some(job.job_id.clone()),
            checks_completed: snapshot.checks_completed,
            checks_pending: snapshot.checks_pending,
            audit_coverage: snapshot.audit_coverage,
            report_sections: build_consistency_report_sections(&issues, scenes),
            issues,
            summary,
            markdown: None,
            semantic_summary: None,
            semantic_scene_summaries: Vec::new(),
        })
    }

    /// Evaluate a checkpoint with the linked source bytes captured for its key.
    pub(super) async fn check_checkpoint_consistency(
        &self,
        input: spindle_core::models::CheckConsistencyInput,
        source_files: &SourceFileObservations,
    ) -> Result<spindle_core::models::CheckConsistencyOutput> {
        Box::pin(self.run_consistency_checks(input, None, Some(source_files))).await
    }

    /// The full consistency suite. When `tracker` is set, each deep-tier check
    /// records its completion so a detached job can report progress.
    async fn run_consistency_checks(
        &self,
        input: spindle_core::models::CheckConsistencyInput,
        tracker: Option<&ConsistencyJobTracker>,
        source_files: Option<&SourceFileObservations>,
    ) -> Result<spindle_core::models::CheckConsistencyOutput> {
        use crate::format::{
            DEFAULT_CHECK_CONSISTENCY_BUDGET_TOKENS, chapter_keys_from_scenes, end_scope_index,
            scope_contains_chapter, scope_contains_position, scoped_chapter_plans,
            scoped_chapter_summaries, scoped_narrative_promises, scoped_scenes,
            story_index_from_placement,
        };
        use spindle_core::models::{ConsistencyIssue, ConsistencySummary, ContextFormat};
        use std::collections::{BTreeMap, BTreeSet};

        let project_id = input.project_id.clone();
        let project = self.repository.get_project(&project_id).await?;
        let active_branch = self.repository.get_active_branch(&project_id).await?;
        let mut issues: Vec<ConsistencyIssue> = Vec::new();
        let requested_checks_set = requested_checks(&input.checks);
        let requested_severities_set = requested_severities(&input.severity_filter)?;
        let scope = input.scope.to_scope().map_err(|e| anyhow::anyhow!("{e}"))?;
        let deep_check = input.deep_check.unwrap_or(false);
        let deep_offset = input.deep_scan_offset.unwrap_or(0);
        let mut audit_coverage = Vec::new();

        let scenes_raw = self
            .repository
            .list_scenes_by_project_and_branch(&project_id, &active_branch.id)
            .await?;
        // A target scene may need its previous in-thread clock outside the
        // requested chapter or subject filter. Only emit for scoped scenes.
        let chronology_scene_ids = if should_run_check(&requested_checks_set, "chronology") {
            scenes_raw.iter().map(|scene| scene.id.clone()).collect()
        } else {
            Vec::new()
        };
        let scenes_scoped = scoped_scenes(scenes_raw, &scope);
        let scenes = self
            .narrow_scenes_by_subjects(
                &project_id,
                &active_branch.id,
                scenes_scoped,
                &input.subjects,
            )
            .await?;

        let scene_ids: BTreeSet<String> = scenes.iter().map(|scene| scene.id.clone()).collect();
        let scoped_summaries = scoped_chapter_summaries(
            self.repository
                .list_chapter_summaries_by_project(&project_id)
                .await?,
            &scope,
        );
        let scoped_plans = scoped_chapter_plans(
            self.repository
                .list_chapter_plans_by_project(&project_id)
                .await?,
            &scope,
        );
        let scoped_annotations = self
            .repository
            .list_scene_beat_annotations_by_project(&project_id)
            .await?
            .into_iter()
            .filter(|annotation| scene_ids.contains(&annotation.scene_id))
            .collect::<Vec<_>>();

        if should_run_check(&requested_checks_set, "scene_spine_integrity") {
            for issue in self
                .find_orphan_scenes(&project_id, &active_branch.id)
                .await?
                .into_iter()
                .filter(|issue| {
                    scope_contains_position(
                        &scope,
                        issue.book_number,
                        issue.chapter_number,
                        issue.scene_order,
                    )
                })
            {
                issues.push(ConsistencyIssue {
                    severity: issue.severity.to_string(),
                    check_type: "scene_spine_integrity".to_string(),
                    message: issue.message,
                    entity_ids: issue.entity_ids,
                    suggested_action: issue.suggested_action,
                    evidence: None,
                });
            }
        }

        // Stub-scene gate (migration V0036): placeholder bodies and prose
        // below the project word floor. A live run shipped such scenes to
        // EPUB while consistency reported clean. Severity is `info`, not
        // `warning`: stubbiness is a manuscript-readiness state observation,
        // not an in-story consistency violation, and the authoring loop's
        // checkpoint policies approve/block on errors+warnings — the HARD
        // gate against shipping stubs is the Blocking `scene_stub_text`
        // preflight issue, which export enforces.
        if should_run_check(&requested_checks_set, "anti_slop")
            && let Some(pack) = load_anti_slop_pack()
        {
            let overlay = project_anti_slop_overlay();
            let suppressions =
                load_suppression_store(&self.repository, &project_id, &active_branch.id).await;
            let experimental = project_anti_slop_experimental_structural();
            let mut chapter_priors: std::collections::BTreeMap<
                (i32, i32),
                spindle_core::style::antislop::ChapterCounters,
            > = std::collections::BTreeMap::new();
            for scene in &scenes {
                let key = (scene.book_number, scene.chapter_number);
                let prior = chapter_priors.get(&key);
                let report = spindle_core::style::antislop::scan_with_options(
                    &pack,
                    &spindle_core::style::antislop::ScanInput::fiction(&scene.full_text),
                    spindle_core::style::antislop::ScanOptions {
                        overlay: overlay.as_ref(),
                        chapter_prior: prior,
                        suppressions: Some(&suppressions),
                        experimental_structural: experimental,
                    },
                );
                for finding in spindle_core::style::antislop::verify_findings(&report) {
                    issues.push(ConsistencyIssue {
                        severity: finding.severity,
                        check_type: finding.check_type,
                        message: finding.message,
                        entity_ids: vec![scene.id.clone()],
                        suggested_action: Some(finding.suggested_action),
                        evidence: None,
                    });
                }
                chapter_priors
                    .entry(key)
                    .or_default()
                    .add_scene(&pack, &scene.full_text);
            }
        }

        if should_run_check(&requested_checks_set, "scene_stub_text") {
            let min_scene_words = project
                .min_scene_word_count
                .and_then(|n| usize::try_from(n).ok())
                .filter(|n| *n > 0)
                .unwrap_or(DEFAULT_MIN_SCENE_WORD_COUNT);
            for scene in &scenes {
                if let Some(reason) = scene_stub_reason(&scene.full_text, min_scene_words) {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "scene_stub_text".to_string(),
                        message: format!(
                            "Book {} chapter {} scene {} looks like a stub: {reason}",
                            scene.book_number, scene.chapter_number, scene.scene_order
                        ),
                        entity_ids: vec![scene.id.clone()],
                        suggested_action: Some(
                            "Draft the scene fully, or delete it if it is abandoned.".to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "narrative_promise_tracking") {
            let promises = scoped_narrative_promises(
                self.repository
                    .list_narrative_promises_by_project(&project_id)
                    .await?,
                &scope,
            );
            if let Some(current_index) = end_scope_index(&scope, &scenes) {
                for promise in promises {
                    let verdict = crate::format::promise_timing_verdict(&promise, current_index);
                    let (severity, message, suggested_action) = match verdict.urgency {
                        crate::format::PromiseUrgency::Overdue => (
                            "warning",
                            format!(
                                "promise '{}' is {} chapter(s) past its planned payoff and still open",
                                promise.description, verdict.overdue_by_chapters
                            ),
                            Some(
                                "pay it off, reinforce it, call update_promise_status, or \
                                 retarget it with update_entity(narrative_promise, \
                                 changes={planned_payoff: {book_number, chapter_number}})"
                                    .to_string(),
                            ),
                        ),
                        crate::format::PromiseUrgency::Due => (
                            "warning",
                            format!(
                                "promise '{}' has reached its planned payoff point but is still open",
                                promise.description
                            ),
                            Some("pay it off now or move its planned_payoff".to_string()),
                        ),
                        crate::format::PromiseUrgency::Soon => (
                            "info",
                            format!(
                                "promise '{}' is approaching payoff ({} chapter(s) open)",
                                promise.description, verdict.chapters_since_plant
                            ),
                            Some("begin landing this promise".to_string()),
                        ),
                        crate::format::PromiseUrgency::Watch
                        | crate::format::PromiseUrgency::Resolved => continue,
                    };
                    issues.push(ConsistencyIssue {
                        severity: severity.to_string(),
                        check_type: "narrative_promise_tracking".to_string(),
                        message,
                        entity_ids: vec![promise.id.clone()],
                        suggested_action,
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "pacing_budget_audit") {
            let arcs = self
                .repository
                .list_character_arcs_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            let trackers = self
                .repository
                .list_pacing_trackers_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            let advances = self
                .repository
                .chapter_arc_advances(&project_id, &active_branch.id, None, None)
                .await?;
            let tracker_by_arc = trackers
                .iter()
                .map(|tracker| (tracker.character_arc_id.as_str(), tracker))
                .collect::<BTreeMap<_, _>>();
            let pacing_configs = self
                .repository
                .list_pacing_configs_by_project(&project_id)
                .await?;
            let pacing_curves = self
                .repository
                .list_pacing_curves_by_project(&project_id)
                .await?;

            if pacing_configs.is_empty() && !arcs.is_empty() {
                issues.push(ConsistencyIssue {
                    severity: "warning".to_string(),
                    check_type: "pacing_budget_audit".to_string(),
                    message: "project has character arcs but no pacing configuration".to_string(),
                    entity_ids: arcs.iter().map(|arc| arc.id.clone()).collect(),
                    suggested_action: Some(
                        "create_pacing_config before using arc pacing checks".to_string(),
                    ),
                    evidence: None,
                });
            }

            for arc in arcs.iter().filter(|arc| arc.archived_at.is_none()) {
                let arc_id = arc.id.clone();
                let Some(tracker) = tracker_by_arc.get(arc_id.as_str()) else {
                    issues.push(ConsistencyIssue {
                        severity: "error".to_string(),
                        check_type: "pacing_budget_audit".to_string(),
                        message: format!("character arc '{}' is missing a pacing tracker", arc_id),
                        entity_ids: vec![arc_id],
                        suggested_action: Some(
                            "create_character_arc should seed a pacing tracker".to_string(),
                        ),
                        evidence: None,
                    });
                    continue;
                };

                let chapters = crate::format::evidenced_arc_chapters(
                    arc,
                    &advances,
                    |book, chapter| scope_contains_chapter(&scope, book, chapter),
                    |placement| {
                        scope_contains_position(
                            &scope,
                            placement.book_number,
                            placement.chapter_number,
                            placement.scene_order.unwrap_or(i32::MAX),
                        )
                    },
                );
                let mut chapters_by_book = BTreeMap::<i32, usize>::new();
                for (book, _) in chapters {
                    *chapters_by_book.entry(book).or_default() += 1;
                }
                for (book_number, chapter_count) in chapters_by_book {
                    let tracker = crate::format::evidenced_pacing_tracker(
                        tracker,
                        book_number,
                        chapter_count,
                    );
                    if tracker.budget_remaining < 0.0 {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "pacing_budget_audit".to_string(),
                            message: format!(
                                "arc '{}' is over budget by {:.2} in book {book_number}",
                                tracker.character_arc_id,
                                tracker.budget_remaining.abs()
                            ),
                            entity_ids: vec![tracker.id.clone(), tracker.character_arc_id.clone()],
                            suggested_action: Some(
                                "slow the arc or rebalance pacing constraints".to_string(),
                            ),
                            evidence: None,
                        });
                    }

                    if tracker.current_progress > 1.0 {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "pacing_budget_audit".to_string(),
                            message: format!(
                                "arc '{}' exceeds 100% progress in book {book_number}",
                                tracker.character_arc_id
                            ),
                            entity_ids: vec![tracker.id.clone()],
                            suggested_action: Some(
                                "recalculate progress or mark the arc complete".to_string(),
                            ),
                            evidence: None,
                        });
                    }

                    if tracker.status == "ahead" {
                        issues.push(ConsistencyIssue {
                            severity: "info".to_string(),
                            check_type: "pacing_budget_audit".to_string(),
                            message: format!(
                                "arc '{}' is ahead of its planned pacing in book {book_number}",
                                tracker.character_arc_id
                            ),
                            entity_ids: vec![tracker.id.clone()],
                            suggested_action: Some(
                                "consider cooling the arc before the next milestone".to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }

            if !pacing_configs.is_empty() {
                let planned_books: BTreeSet<i32> = self
                    .repository
                    .list_books_by_project(&project_id)
                    .await?
                    .into_iter()
                    .map(|book| book.book_number)
                    .collect();
                let curve_books: BTreeSet<i32> = pacing_curves
                    .into_iter()
                    .map(|curve| curve.book_number)
                    .collect();
                for missing_book in planned_books.difference(&curve_books) {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "pacing_budget_audit".to_string(),
                        message: format!("book {} has no pacing curve", missing_book),
                        entity_ids: vec![],
                        suggested_action: Some("create_pacing_curve for this book".to_string()),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "timeline_continuity") {
            let mut previous: Option<&crate::sqlite::records::Scene> = None;
            for scene in &scenes {
                if let Some(prev) = previous
                    && scene.book_number == prev.book_number
                    && scene.chapter_number == prev.chapter_number
                    && scene.scene_order != prev.scene_order + 1
                {
                    issues.push(ConsistencyIssue {
                        severity: "error".to_string(),
                        check_type: "timeline_continuity".to_string(),
                        message: format!(
                            "scene order jumps from {} to {} in book {}, chapter {}",
                            prev.scene_order,
                            scene.scene_order,
                            scene.book_number,
                            scene.chapter_number
                        ),
                        entity_ids: vec![prev.id.clone(), scene.id.clone()],
                        suggested_action: Some(
                            "fill the missing scene order or renumber the chapter".to_string(),
                        ),
                        evidence: None,
                    });
                }
                previous = Some(scene);
            }

            let summary_keys = scoped_summaries
                .iter()
                .map(|summary| (summary.book_number, summary.chapter_number))
                .collect::<BTreeSet<_>>();
            for chapter in chapter_keys_from_scenes(&scenes) {
                if !summary_keys.contains(&chapter) {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "timeline_continuity".to_string(),
                        message: format!(
                            "book {}, chapter {} has scenes but no chapter summary",
                            chapter.0, chapter.1
                        ),
                        entity_ids: vec![],
                        suggested_action: Some(
                            "save_summary after the chapter draft stabilizes".to_string(),
                        ),
                        evidence: None,
                    });
                }
            }

            let timeline_events = self
                .repository
                .list_timeline_events_by_project(&project_id)
                .await?
                .into_iter()
                .filter(|event| {
                    scope_contains_position(
                        &scope,
                        event.placement.book_number,
                        event.placement.chapter_number,
                        event.placement.scene_order.unwrap_or(0),
                    )
                })
                .collect::<Vec<_>>();
            let event_ids = timeline_events
                .iter()
                .map(|event| event.id.clone())
                .collect::<BTreeSet<_>>();

            let mut previous_event: Option<&crate::sqlite::records::TimelineEvent> = None;
            for event in &timeline_events {
                if let Some(prev) = previous_event
                    && story_index_from_placement(&event.placement)
                        == story_index_from_placement(&prev.placement)
                    && spindle_core::models::normalize_name(&event.title)
                        == spindle_core::models::normalize_name(&prev.title)
                {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "timeline_continuity".to_string(),
                        message: format!(
                            "timeline event '{}' overlaps another event at the same story position",
                            event.title
                        ),
                        entity_ids: vec![prev.id.clone(), event.id.clone()],
                        suggested_action: Some(
                            "merge duplicate events or differentiate their placement".to_string(),
                        ),
                        evidence: None,
                    });
                }
                previous_event = Some(event);
            }

            let interventions = self
                .repository
                .list_temporal_interventions_by_project(&project_id)
                .await?;
            for intervention in &interventions {
                let Some(source_event_id) = intervention.source_event_id.as_ref() else {
                    continue;
                };
                let Some(target_event_id) = intervention.target_event_id.as_ref() else {
                    continue;
                };
                let source_event = self.repository.get_timeline_event(source_event_id).await?;
                let target_event = self.repository.get_timeline_event(target_event_id).await?;
                if !event_ids.contains(&source_event.id) && !event_ids.contains(&target_event.id) {
                    continue;
                }

                let source_index = story_index_from_placement(&source_event.placement);
                let target_index = story_index_from_placement(&target_event.placement);
                if source_index < target_index {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "timeline_continuity".to_string(),
                        message: format!(
                            "temporal intervention '{}' points from an earlier event to a later one",
                            intervention.title
                        ),
                        entity_ids: vec![
                            intervention.id.clone(),
                            source_event.id.clone(),
                            target_event.id.clone(),
                        ],
                        suggested_action: Some(
                            "verify source and target events are oriented correctly for time travel"
                                .to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        // ── Chronology: in-world time monotonicity ───────────────────
        // When a project declares a calendar and scene clocks, flag any scene
        // set earlier in story time than its predecessor on the same timeline
        // thread that is not marked as a flashback. Deterministic; a no-op for
        // projects that never declare story-time.
        if should_run_check(&requested_checks_set, "chronology")
            && let Some(calendar) = self.repository.get_project_calendar(&project_id).await?
        {
            let clocks = self
                .repository
                .list_scene_clocks_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            let clock_by_scene: BTreeMap<String, &crate::sqlite::records::StoredSceneClock> =
                clocks
                    .iter()
                    .map(|clock| (clock.scene_id.clone(), clock))
                    .collect();
            let mut last_linear: BTreeMap<String, (i64, String)> = BTreeMap::new();
            for scene_id in &chronology_scene_ids {
                let Some(scene_clock) = clock_by_scene.get(scene_id) else {
                    continue;
                };
                let Some(index) = scene_clock.clock.total_index(&calendar.calendar) else {
                    continue;
                };
                let thread = scene_clock
                    .thread_key
                    .clone()
                    .unwrap_or_else(|| "main".to_string());
                let is_out_of_line = matches!(
                    scene_clock.temporal_mode.as_deref(),
                    Some("flashback") | Some("flashforward") | Some("concurrent")
                );
                if !is_out_of_line
                    && scene_ids.contains(scene_id)
                    && let Some((prev_index, prev_scene_id)) = last_linear.get(&thread)
                    && index < *prev_index
                {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "chronology".to_string(),
                        message: format!(
                            "scene is set earlier in story time (day {}) than the previous scene on thread '{}' but is not marked as a flashback",
                            scene_clock.clock.day_index.unwrap_or_default(),
                            thread
                        ),
                        entity_ids: vec![prev_scene_id.clone(), scene_id.clone()],
                        suggested_action: Some(
                            "set temporal_mode to 'flashback'/'concurrent' or correct the scene's day_index"
                                .to_string(),
                        ),
                        evidence: None,
                    });
                }
                if !is_out_of_line {
                    last_linear.insert(thread, (index, scene_id.clone()));
                }
            }
        }

        // ── Temporal coherence: intra-scene time jumps ─────────────────
        // The within-scene, forward-looking analog of the chronology check:
        // scan each scene's prose for an unsignaled time-of-day skip (morning →
        // night with no transition), an internal time-of-day contradiction, or
        // a declared multi-day span rendered as one unbroken block. Prose-only
        // and calendar-free; a no-op for scenes with no detectable problem. The
        // scene clock (when set) only suppresses: a flashback/coarse-precision
        // scene, or the declared `duration_days`.
        if should_run_check(&requested_checks_set, "temporal_coherence") {
            let clocks = self
                .repository
                .list_scene_clocks_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            let clock_by_scene: BTreeMap<String, &crate::sqlite::records::StoredSceneClock> =
                clocks
                    .iter()
                    .map(|clock| (clock.scene_id.clone(), clock))
                    .collect();
            for scene in &scenes {
                issues.extend(scan_temporal_findings(
                    &scene.id,
                    &scene.full_text,
                    clock_by_scene.get(&scene.id).copied(),
                ));
            }
            // Explicit elapsed-time phrases after a recorded death: compare
            // the prose's elapsed claim with the scene clocks that place the
            // death. This is the recorded-clock counterpart to the prose-only
            // band scan; clean controls that state the true gap stay silent.
            let death_states = self
                .repository
                .list_character_states_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            if !death_states.is_empty() {
                let death_characters = self
                    .repository
                    .list_characters_by_project_and_branch(&project_id, &active_branch.id)
                    .await?;
                let character_by_id: BTreeMap<String, &crate::sqlite::records::Character> =
                    death_characters
                        .iter()
                        .map(|character| (character.id.clone(), character))
                        .collect();
                let mut death_day_by_character: BTreeMap<String, f64> = BTreeMap::new();
                for state in &death_states {
                    if !state
                        .status
                        .iter()
                        .any(|status| status.to_ascii_lowercase().contains("dead"))
                    {
                        continue;
                    }
                    let Some(death_scene_id) = state.scene_id.as_deref() else {
                        continue;
                    };
                    let Some(death_clock) = clock_by_scene.get(death_scene_id) else {
                        continue;
                    };
                    let Some(death_day) = death_clock.clock.day_index else {
                        continue;
                    };
                    death_day_by_character
                        .entry(state.character_id.clone())
                        .or_insert(death_day as f64);
                }
                for scene in &scenes {
                    let Some(scene_clock) = clock_by_scene.get(&scene.id) else {
                        continue;
                    };
                    let Some(scene_day) = scene_clock.clock.day_index else {
                        continue;
                    };
                    for (character_id, death_day) in &death_day_by_character {
                        let gap_days = scene_day as f64 - death_day;
                        if gap_days <= 0.0 {
                            continue;
                        }
                        let Some(character) = character_by_id.get(character_id) else {
                            continue;
                        };
                        let Some(aliases) = death_aliases(character) else {
                            continue;
                        };
                        let Some((phrase, claimed_days)) =
                            elapsed_days_after_death(&scene.full_text, &aliases)
                        else {
                            continue;
                        };
                        if !elapsed_claim_conflicts(claimed_days, gap_days) {
                            continue;
                        }
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "temporal_coherence".to_string(),
                            message: format!(
                                "scene says '{}' since {} died, but the recorded clocks place the death {gap_days} days before this scene",
                                phrase, character.name
                            ),
                            entity_ids: vec![scene.id.clone()],
                            suggested_action: Some(
                                "correct the elapsed-time phrase or the scene clock so the claimed gap matches the recorded timeline"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }

            // Tier 2 (opt-in): a model-backed semantic pass that catches the
            // idiomatic time jumps the deterministic lexicon cannot (meals,
            // light, errands, "three cigarettes later"). Falls back to nothing
            // when no review model is configured, so the deterministic scan
            // above stands alone.
            if deep_check {
                let mut coverage = spindle_core::models::AuditCoverage::default();
                issues.extend(
                    self.deep_temporal_coherence_issues(&scenes, &mut coverage)
                        .await?,
                );
                audit_coverage.push(coverage);
                record_deep_stage(tracker, "temporal_coherence.deep", &issues, &audit_coverage);
            }
        }

        // ── Promise-payoff candidate detection (T-106, Tier 2) ──────────
        // Deep-only, opt-in. Propose (never write) that an unresolved promise the
        // scoped prose already delivered be confirmed with update_promise_status.
        // Runs ONLY when deep_check is set AND the check is requested, mirroring
        // the temporal Tier-2 gating shape.
        if deep_check && should_run_check(&requested_checks_set, "promise_payoff_detection") {
            let mut candidates = scoped_narrative_promises(
                self.repository
                    .list_narrative_promises_by_project(&project_id)
                    .await?,
                &scope,
            )
            .into_iter()
            .filter(|promise| {
                promise.archived_at.is_none()
                    && promise.status != "paid_off"
                    && promise.status != "abandoned"
            })
            .collect::<Vec<_>>();

            // Rank by urgency (overdue > due > soon > watch), tiebreak id asc, so
            // the most pressing unresolved threads are audited first under the cap.
            if let Some(current_index) = end_scope_index(&scope, &scenes) {
                candidates.sort_by(|a, b| {
                    let ua = crate::format::promise_timing_verdict(a, current_index)
                        .urgency
                        .rank();
                    let ub = crate::format::promise_timing_verdict(b, current_index)
                        .urgency
                        .rank();
                    ub.cmp(&ua).then_with(|| a.id.cmp(&b.id))
                });
            } else {
                candidates.sort_by(|a, b| a.id.cmp(&b.id));
            }

            const PROMISE_PAYOFF_SCAN_CAP: usize = 10;
            let mut coverage = spindle_core::models::AuditCoverage::new(
                "promise_payoff_detection",
                candidates.iter().map(|p| p.id.clone()),
            );
            coverage.window(deep_offset, PROMISE_PAYOFF_SCAN_CAP);
            candidates = candidates
                .into_iter()
                .skip(deep_offset)
                .take(PROMISE_PAYOFF_SCAN_CAP)
                .collect();
            let unscanned = coverage.eligible.saturating_sub(candidates.len());

            issues.extend(
                self.deep_promise_payoff_issues(&candidates, &scenes, unscanned, &mut coverage)
                    .await?,
            );
            audit_coverage.push(coverage);
            record_deep_stage(
                tracker,
                "promise_payoff_detection",
                &issues,
                &audit_coverage,
            );
        }

        // ── Scene-purpose fulfillment (P3.3, deep tier) ─────────────────
        // Deep-only, opt-in advisory: did the drafted scene accomplish its
        // chapter-plan `purpose`? For each scoped persisted scene that has BOTH
        // non-empty prose AND a plan scene entry with a non-empty `purpose`, one
        // model call on `review` carries THAT scene's rating (per-scene pattern,
        // mirroring the behavioral secret-leak audit). A `fulfilled:false`
        // verdict emits one `info` finding; silence is the pass. Skipped
        // silently for scenes with no plan/purpose (nothing to audit).
        if deep_check && should_run_check(&requested_checks_set, "scene_purpose_fulfillment") {
            // Story order is preserved by `scenes`; join each to its planned
            // purpose (find the plan by (book, chapter), then the planned scene
            // by scene_order — the same join agency_tracking / research use).
            let mut units: Vec<ScenePurposeScanUnit> = Vec::new();
            for scene in &scenes {
                if scene.full_text.trim().is_empty() {
                    continue;
                }
                let Some(purpose) = scoped_plans
                    .iter()
                    .find(|plan| {
                        plan.book_number == scene.book_number
                            && plan.chapter_number == scene.chapter_number
                    })
                    .and_then(|plan| {
                        plan.scenes
                            .iter()
                            .find(|s| s.scene_order == scene.scene_order)
                    })
                    .map(|planned| planned.purpose.trim())
                    .filter(|purpose| !purpose.is_empty())
                else {
                    continue;
                };
                units.push(ScenePurposeScanUnit {
                    scene_id: scene.id.clone(),
                    scene_ref: format!(
                        "book {}, chapter {} scene {}",
                        scene.book_number, scene.chapter_number, scene.scene_order
                    ),
                    scene_rating: scene.content_rating.clone(),
                    scene_text: scene.full_text.clone(),
                    purpose: purpose.to_string(),
                });
            }
            let mut coverage = spindle_core::models::AuditCoverage::new(
                "scene_purpose_fulfillment",
                units.iter().map(|u| u.scene_id.clone()),
            );
            coverage.window(deep_offset, SCENE_PURPOSE_SCAN_CAP);
            units = units
                .into_iter()
                .skip(deep_offset)
                .take(SCENE_PURPOSE_SCAN_CAP)
                .collect();
            let unscanned = coverage.eligible.saturating_sub(units.len());
            issues.extend(
                self.deep_scene_purpose_issues(&units, unscanned, &mut coverage)
                    .await?,
            );
            audit_coverage.push(coverage);
            record_deep_stage(
                tracker,
                "scene_purpose_fulfillment",
                &issues,
                &audit_coverage,
            );
        }

        // ── Quantity drift: unexplained tier jumps and native-unit overspends ──
        // Declared bands retain their existing transition rule. A native unit
        // uses the character's prior numeric state without denomination conversion.
        if should_run_check(&requested_checks_set, "quantity_drift") {
            let schemes = self
                .repository
                .list_project_quantity_schemes(&project_id, &active_branch.id)
                .await?;
            // Rows arrive grouped by account and ordered by story position.
            let states = self
                .repository
                .list_quantity_states_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            if !schemes.is_empty() {
                let scheme_by_measure: BTreeMap<String, &spindle_core::models::QuantityScheme> =
                    schemes
                        .iter()
                        .map(|stored| (stored.scheme.measure.clone(), &stored.scheme))
                        .collect();
                let mut prev: Option<&crate::sqlite::records::StoredQuantityState> = None;
                for state in &states {
                    if let Some(previous) = prev
                        && previous.subject_table == state.subject_table
                        && previous.subject_id == state.subject_id
                        && previous.measure == state.measure
                        && state.state.change_reason.is_none()
                        && let Some(scheme) = scheme_by_measure.get(state.measure.as_str())
                        && let (Some(from), Some(to)) =
                            (previous.state.band.as_deref(), state.state.band.as_deref())
                        && let Some(jump) = scheme.band_jump(from, to)
                        && jump > scheme.max_band_jump_or_default()
                    {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "quantity_drift".to_string(),
                            message: format!(
                                "{} for '{}' jumped {jump} tiers ({from} → {to}) without a change_reason",
                                state.measure, state.subject_id
                            ),
                            entity_ids: vec![state.subject_id.clone()],
                            suggested_action: Some(
                                "record a change_reason for the jump or stage it across intermediate bands"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                    prev = Some(state);
                }
            }
            let denominated_measures: BTreeSet<&str> = schemes
                .iter()
                .filter(|scheme| !scheme.scheme.denominations.is_empty())
                .map(|scheme| scheme.scheme.measure.as_str())
                .collect();
            let denominations: BTreeSet<String> = schemes
                .iter()
                .flat_map(|scheme| &scheme.scheme.denominations)
                .map(|denomination| denomination.name.to_ascii_lowercase())
                .collect();
            let accounts: Vec<_> = states
                .iter()
                .filter(|state| {
                    state.subject_table == "character"
                        && !denominated_measures.contains(state.measure.as_str())
                })
                .collect();
            if accounts
                .iter()
                .any(|state| state.state.amount.is_some() && state.state.unit.is_some())
            {
                let characters = self
                    .repository
                    .list_characters_by_project_and_branch(&project_id, &active_branch.id)
                    .await?;
                let records: Vec<_> = characters
                    .into_iter()
                    .map(|character| CharacterMentionRecord {
                        id: character.id,
                        name: character.name,
                        aliases: character.aliases,
                    })
                    .collect();
                let resolver = CharacterMentionResolver::new(&records);
                for scene in &scenes {
                    audit_native_unit_spend(
                        scene,
                        &accounts,
                        &denominations,
                        &resolver,
                        &mut issues,
                    );
                }
            }
        }

        // ── Currency consistency: price facts that disagree once converted ──
        // Two numeric price facts for the same good in different denominations
        // must reduce to the same base value under the scheme. Deterministic.
        if should_run_check(&requested_checks_set, "currency_consistency") {
            let mut unit_base: BTreeMap<String, f64> = BTreeMap::new();
            for stored in &self
                .repository
                .list_project_quantity_schemes(&project_id, &active_branch.id)
                .await?
            {
                for denom in &stored.scheme.denominations {
                    unit_base.insert(denom.name.to_ascii_lowercase(), denom.per_base as f64);
                }
            }
            if !unit_base.is_empty() {
                let facts = self
                    .repository
                    .list_canonical_facts_for_currency_audit(&project_id, &active_branch.id)
                    .await?;
                let mut groups: PriceFactGroups = BTreeMap::new();
                for fact in &facts {
                    if fact.value_kind != "number" {
                        continue;
                    }
                    let (Some(number), Some(unit)) = (fact.value_number, fact.unit.as_deref())
                    else {
                        continue;
                    };
                    let Some(per_base) = unit_base.get(&unit.to_ascii_lowercase()) else {
                        continue;
                    };
                    let key = (
                        fact.subject_table.clone(),
                        fact.subject_id.clone().unwrap_or_default(),
                        fact.predicate.clone(),
                    );
                    groups.entry(key).or_default().push((
                        number * per_base,
                        unit.to_string(),
                        fact.id.clone(),
                    ));
                }
                for ((_table, _id, predicate), entries) in &groups {
                    if entries.len() < 2 {
                        continue;
                    }
                    let first = entries[0].0;
                    if entries
                        .iter()
                        .any(|(base, _, _)| (base - first).abs() > f64::EPSILON)
                    {
                        let detail = entries
                            .iter()
                            .map(|(base, unit, _)| format!("{base} base (as {unit})"))
                            .collect::<Vec<_>>()
                            .join(", ");
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "currency_consistency".to_string(),
                            message: format!(
                                "'{predicate}' has prices that disagree once converted to base units: {detail}"
                            ),
                            entity_ids: entries.iter().map(|(_, _, id)| id.clone()).collect(),
                            suggested_action: Some(
                                "reconcile the prices or correct the denomination used".to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
        }

        // ── Affordability: a resolved spender exceeding tracked wealth ──
        // A resolved owner spending more than their tracked balance is a
        // contradiction (warning). Ambiguous spenders stay advisory (info);
        // unresolved or untracked spenders stay silent.
        if should_run_check(&requested_checks_set, "affordability") {
            let schemes = self
                .repository
                .list_project_quantity_schemes(&project_id, &active_branch.id)
                .await?;
            let mut unit_base: BTreeMap<String, f64> = BTreeMap::new();
            for stored in &schemes {
                for denom in &stored.scheme.denominations {
                    unit_base.insert(denom.name.to_ascii_lowercase(), denom.per_base as f64);
                }
            }
            if !unit_base.is_empty() {
                let units: Vec<String> = unit_base.keys().cloned().collect();
                let characters = self
                    .repository
                    .list_characters_by_project_and_branch(&project_id, &active_branch.id)
                    .await?;
                let mention_records: Vec<CharacterMentionRecord> = characters
                    .iter()
                    .map(|character| CharacterMentionRecord {
                        id: character.id.clone(),
                        name: character.name.clone(),
                        aliases: character.aliases.clone(),
                    })
                    .collect();
                let mention_resolver = CharacterMentionResolver::new(&mention_records);
                let single_protagonist = {
                    let protagonists: Vec<&str> = characters
                        .iter()
                        .filter(|character| character.role.eq_ignore_ascii_case("protagonist"))
                        .map(|character| character.id.as_str())
                        .collect();
                    (protagonists.len() == 1).then(|| protagonists[0].to_string())
                };
                let pov_by_chapter: BTreeMap<(i32, i32), String> = scoped_plans
                    .iter()
                    .filter_map(|plan| {
                        plan.pov_character_id
                            .clone()
                            .map(|pov| ((plan.book_number, plan.chapter_number), pov))
                    })
                    .collect();
                for scene in &scenes {
                    let mentions =
                        spindle_core::models::extract_price_mentions(&scene.full_text, &units);
                    if mentions.is_empty() {
                        continue;
                    }
                    let scene_pov = pov_by_chapter
                        .get(&(scene.book_number, scene.chapter_number))
                        .cloned()
                        .or_else(|| single_protagonist.clone());
                    let cursor = scene.book_number as i64 * 1_000_000
                        + scene.chapter_number as i64 * 1_000
                        + scene.scene_order as i64;
                    let mut charges: BTreeMap<String, f64> = BTreeMap::new();
                    let mut ambiguous_base = 0.0;
                    for mention in &mentions {
                        let Some(per_base) = unit_base.get(&mention.unit.to_ascii_lowercase())
                        else {
                            continue;
                        };
                        let (sentence_start, sentence_end) =
                            price_sentence_bounds(&scene.full_text, mention.start, mention.end);
                        let sentence = &scene.full_text[sentence_start..sentence_end];
                        let Some((verb_start, _)) = spending_verb_for_mention(
                            sentence,
                            mention.start - sentence_start,
                            None,
                        ) else {
                            continue;
                        };
                        let price_base = mention.amount * per_base;
                        match resolve_price_spender(
                            &scene.full_text,
                            mention,
                            &mention_resolver,
                            scene_pov.as_deref(),
                            sentence_start + verb_start,
                        ) {
                            Ok(character_id) => {
                                *charges.entry(character_id).or_default() += price_base;
                            }
                            Err("ambiguous") => ambiguous_base += price_base,
                            Err(_) => {}
                        }
                    }
                    for (character_id, total_base) in &charges {
                        let Some(character) = characters
                            .iter()
                            .find(|character| &character.id == character_id)
                        else {
                            continue;
                        };
                        for stored in &schemes {
                            let measure = stored.scheme.measure.as_str();
                            let Some(state) = self
                                .repository
                                .latest_quantity_state_at_or_before(
                                    &project_id,
                                    &active_branch.id,
                                    "character",
                                    character_id,
                                    measure,
                                    cursor,
                                )
                                .await?
                            else {
                                continue;
                            };
                            let (Some(amount), Some(unit)) =
                                (state.state.amount, state.state.unit.as_deref())
                            else {
                                continue;
                            };
                            let Some(per_base) = unit_base.get(&unit.to_ascii_lowercase()) else {
                                continue;
                            };
                            let wealth_base = amount * per_base;
                            if *total_base > wealth_base {
                                issues.push(ConsistencyIssue {
                                    severity: "warning".to_string(),
                                    check_type: "affordability".to_string(),
                                    message: format!(
                                        "scene names purchases totalling {total_base} base units for {}, above their tracked {measure} of {wealth_base} base units",
                                        character.name
                                    ),
                                    entity_ids: vec![scene.id.clone(), character.id.clone()],
                                    suggested_action: Some(
                                        "confirm the character can afford this, or update their tracked amount"
                                            .to_string(),
                                    ),
                                    evidence: None,
                                });
                                break;
                            }
                        }
                    }
                    if ambiguous_base > 0.0 {
                        issues.push(ConsistencyIssue {
                            severity: "info".to_string(),
                            check_type: "affordability".to_string(),
                            message: format!(
                                "scene names purchases totalling {ambiguous_base} base units, but the spender is ambiguous"
                            ),
                            entity_ids: vec![scene.id.clone()],
                            suggested_action: Some(
                                "name the spender or remove the price ambiguity before treating this as a contradiction"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
        }

        // ── Knowledge timing: prose referencing not-yet-learned facts ──
        // A present character who references, in prose, a knowledge_fact they do
        // not learn until a later story position. High-precision/low-recall, so
        // an advisory warning. Mirrors the write-time premature-knowledge scan.
        if should_run_check(&requested_checks_set, "knowledge_timing") {
            let knowledge_facts = self
                .repository
                .list_knowledge_facts_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            if !knowledge_facts.is_empty() {
                let characters = self
                    .repository
                    .list_characters_by_project_and_branch(&project_id, &active_branch.id)
                    .await?;
                let character_by_id: BTreeMap<String, &crate::sqlite::records::Character> =
                    characters.iter().map(|c| (c.id.clone(), c)).collect();
                let mention_records: Vec<spindle_core::character_mentions::CharacterMentionRecord> =
                    characters
                        .iter()
                        .map(|character| CharacterMentionRecord {
                            id: character.id.clone(),
                            name: character.name.clone(),
                            aliases: character.aliases.clone(),
                        })
                        .collect();
                let mention_resolver = CharacterMentionResolver::new(&mention_records);
                let single_protagonist = {
                    let protagonists: Vec<&str> = characters
                        .iter()
                        .filter(|character| character.role.eq_ignore_ascii_case("protagonist"))
                        .map(|character| character.id.as_str())
                        .collect();
                    (protagonists.len() == 1).then(|| protagonists[0].to_string())
                };
                let pov_by_chapter: BTreeMap<(i32, i32), String> = scoped_plans
                    .iter()
                    .filter_map(|plan| {
                        plan.pov_character_id
                            .clone()
                            .map(|pov| ((plan.book_number, plan.chapter_number), pov))
                    })
                    .collect();
                for scene in &scenes {
                    let scene_pov = pov_by_chapter
                        .get(&(scene.book_number, scene.chapter_number))
                        .cloned()
                        .or_else(|| single_protagonist.clone());
                    let scene_position =
                        (scene.book_number, scene.chapter_number, scene.scene_order);
                    let folded_speakers =
                        folded_dialogue_speaker_candidates(&scene.full_text, &mention_resolver);
                    for fact in &knowledge_facts {
                        let Some(learned_at) = fact.learned_at.as_ref() else {
                            continue;
                        };
                        let learned_position = (
                            learned_at.book_number,
                            learned_at.chapter_number,
                            learned_at.scene_order.unwrap_or(0),
                        );
                        if !position_gt(learned_position, scene_position) {
                            continue;
                        }
                        let Some(character) = character_by_id.get(&fact.character_id) else {
                            continue;
                        };
                        let detect_reference = if mention_resolver.mentions_with_pov(
                            &scene.full_text,
                            &character.id,
                            scene_pov.as_deref(),
                        ) {
                            detect_knowledge_reference
                        } else if folded_speakers.contains(&character.id) {
                            detect_knowledge_dialogue_reference
                        } else {
                            continue;
                        };
                        let scene_input = SceneValidationInputV1 {
                            scene_id: &scene.id,
                            book_number: scene.book_number,
                            chapter_number: scene.chapter_number,
                            scene_order: scene.scene_order,
                            text: &scene.full_text,
                        };
                        let core_fact = KnowledgeValidationFactV1 {
                            fact_id: fact.id.clone(),
                            character_id: fact.character_id.clone(),
                            character_names: vec![character.name.clone()],
                            character_aliases: mention_resolver.aliases_for(&character.id).to_vec(),
                            first_person_subject: scene_pov.as_deref()
                                == Some(character.id.as_str()),
                            fact: fact.fact.clone(),
                            learned_book_number: learned_at.book_number,
                            learned_chapter_number: learned_at.chapter_number,
                            learned_scene_order: learned_at.scene_order,
                        };

                        let Some(finding) = detect_reference(
                            &scene_input,
                            &core_fact,
                            &fact.normalized_fact,
                            &mention_resolver,
                        ) else {
                            continue;
                        };
                        issues.push(ConsistencyIssue {
                            severity: finding.severity.as_str().to_string(),
                            check_type: finding.check_type,
                            message: finding.message,
                            entity_ids: finding.entity_ids,
                            suggested_action: Some(
                                "move the reveal, or record the character learning this earlier"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
        }

        // ── Pacing drift: a sustained sag in realized intensity ─────────
        // For books with a planned pacing curve, flag when realized per-chapter
        // intensity falls across several consecutive chapters. Transparent
        // heuristic: a single dip is intentional, a sustained slide is drift.
        if should_run_check(&requested_checks_set, "pacing_drift") {
            let books_with_curves: BTreeSet<i32> = self
                .repository
                .list_pacing_curves_by_project(&project_id)
                .await?
                .into_iter()
                .map(|curve| curve.book_number)
                .collect();
            if !books_with_curves.is_empty() {
                let effective_scenes = self
                    .repository
                    .list_scenes_resolved_for_branch(&project_id, &active_branch.id)
                    .await?;
                let pacing_scenes = self
                    .narrow_scenes_by_subjects(
                        &project_id,
                        &active_branch.id,
                        scoped_scenes(effective_scenes, &scope),
                        &input.subjects,
                    )
                    .await?;
                let annotations = self
                    .repository
                    .list_scene_beat_annotations_by_project_and_branch(
                        &project_id,
                        &active_branch.id,
                    )
                    .await?;
                // Shared per-chapter mean-intensity computation, also driving the
                // realized-intensity feed-forward in `get_scene_context`.
                let chapter_means =
                    crate::format::chapter_mean_intensities(&pacing_scenes, &annotations);
                let mut per_book: BTreeMap<i32, Vec<(i32, f64)>> = BTreeMap::new();
                for ((book, chapter), mean) in &chapter_means {
                    if !books_with_curves.contains(book) {
                        continue;
                    }
                    per_book.entry(*book).or_default().push((*chapter, *mean));
                }
                for (book, mut chapters) in per_book {
                    chapters.sort_by_key(|(chapter, _)| *chapter);
                    if chapters.len() < 4 {
                        continue;
                    }
                    let mut run = 1usize;
                    let mut max_run = 1usize;
                    for window in chapters.windows(2) {
                        let (previous_chapter, previous_intensity) = window[0];
                        let (chapter, intensity) = window[1];
                        if chapter == previous_chapter + 1 && intensity < previous_intensity - 0.01
                        {
                            run += 1;
                            max_run = max_run.max(run);
                        } else {
                            run = 1;
                        }
                    }
                    if max_run >= 3 {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "pacing_drift".to_string(),
                            message: format!(
                                "realized intensity falls across {max_run} consecutive chapters in book {book} (a sustained sag)"
                            ),
                            entity_ids: Vec::new(),
                            suggested_action: Some(
                                "raise the stakes or add a turn; a sustained intensity drop reads as a sagging middle".to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
        }

        if should_run_check(&requested_checks_set, "tone_consistency") {
            let allowed_boundaries = self
                .repository
                .get_project(&project_id)
                .await?
                .reader_contract
                .boundaries
                .iter()
                .map(|boundary| boundary.to_lowercase())
                .collect::<Vec<_>>();
            for scene in &scenes {
                if let Some(tone) = scene.tone.as_ref() {
                    let tone_lower = tone.to_lowercase();
                    if allowed_boundaries.iter().any(|boundary| {
                        boundary.contains("tone:") && !boundary.contains(&tone_lower)
                    }) {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "tone_consistency".to_string(),
                            message: format!(
                                "scene {} uses tone '{}' outside declared tone boundaries",
                                scene.id, tone
                            ),
                            entity_ids: vec![scene.id.clone()],
                            suggested_action: Some(
                                "revise scene tone or update the reader contract boundary"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                } else {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "tone_consistency".to_string(),
                        message: format!("scene {} has no tone metadata", scene.id),
                        entity_ids: vec![scene.id.clone()],
                        suggested_action: Some(
                            "save_scene_draft with a tone value for continuity review".to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "world_rule_compliance") {
            let rules = self
                .repository
                .list_world_rules_by_project(&project_id)
                .await?;
            if !rules.is_empty() && scenes.is_empty() {
                issues.push(ConsistencyIssue {
                    severity: "info".to_string(),
                    check_type: "world_rule_compliance".to_string(),
                    message: "world rules exist but there are no scenes in the requested scope"
                        .to_string(),
                    entity_ids: rules.iter().map(|rule| rule.id.clone()).collect(),
                    suggested_action: Some(
                        "write scenes before expecting rule compliance checks".to_string(),
                    ),
                    evidence: None,
                });
            }

            for rule in &rules {
                if let Some(established_in) = rule.established_in.as_ref() {
                    if !scope_contains_chapter(
                        &scope,
                        established_in.book_number,
                        established_in.chapter_number,
                    ) {
                        continue;
                    }
                    let chapter_scenes = scenes
                        .iter()
                        .filter(|scene| {
                            scene.book_number == established_in.book_number
                                && scene.chapter_number == established_in.chapter_number
                        })
                        .collect::<Vec<_>>();
                    if chapter_scenes.is_empty() {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "world_rule_compliance".to_string(),
                            message: format!(
                                "world rule '{}' is established in a chapter with no scoped scene evidence",
                                rule.rule_name
                            ),
                            entity_ids: vec![rule.id.clone()],
                            suggested_action: Some(
                                "add or restore the establishing scene for this rule".to_string(),
                            ),
                            evidence: None,
                        });
                        continue;
                    }

                    if !chapter_scenes
                        .into_iter()
                        .any(|scene| crate::format::scene_mentions_rule(scene, rule))
                    {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "world_rule_compliance".to_string(),
                            message: format!(
                                "world rule '{}' is not clearly demonstrated in its establishing chapter",
                                rule.rule_name
                            ),
                            entity_ids: vec![rule.id.clone()],
                            suggested_action: Some(
                                "revise the establishing scenes so the rule is shown on page"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
            if deep_check {
                // Model-router-driven semantic compliance audit on top of
                // the pattern-based path above. Falls back to an in-process
                // heuristic when the configured route is local-only or
                // unavailable. Mirrors `services/mod.rs:6344` in 705b835^.
                let mut coverage = spindle_core::models::AuditCoverage::default();
                let semantic_issues = self
                    .deep_world_rule_compliance_issues(&scenes, &rules, &mut coverage)
                    .await?;
                issues.extend(semantic_issues);
                audit_coverage.push(coverage);
                record_deep_stage(
                    tracker,
                    "world_rule_compliance.deep",
                    &issues,
                    &audit_coverage,
                );
            }
        }

        if should_run_check(&requested_checks_set, "character_consistency") {
            let characters = self
                .repository
                .list_characters_by_project(&project_id)
                .await?;
            // Project-wide character states fetched once; filter per character below.
            let all_states = self
                .repository
                .list_character_states_by_project_and_branch(&project_id, &active_branch.id)
                .await?;
            for character in characters {
                let voice_profile = self
                    .repository
                    .get_character_voice_profile(&character.id)
                    .await?;
                let emotional_profile = self
                    .repository
                    .get_character_emotional_profile(&character.id)
                    .await?;

                if voice_profile.example_lines.is_empty() {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "character_consistency".to_string(),
                        message: format!(
                            "character '{}' has no example dialogue lines",
                            character.name
                        ),
                        entity_ids: vec![character.id.clone(), voice_profile.id.clone()],
                        suggested_action: Some(
                            "add example_lines so dialogue checks have a baseline".to_string(),
                        ),
                        evidence: None,
                    });
                }

                if emotional_profile.base_emotions.is_empty()
                    && emotional_profile.suppressed.is_empty()
                    && emotional_profile.triggers.is_empty()
                {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "character_consistency".to_string(),
                        message: format!(
                            "character '{}' has a very thin emotional profile",
                            character.name
                        ),
                        entity_ids: vec![character.id.clone(), emotional_profile.id.clone()],
                        suggested_action: Some(
                            "expand the emotional profile before relying on consistency checks"
                                .to_string(),
                        ),
                        evidence: None,
                    });
                }

                let scoped_states = all_states
                    .iter()
                    .filter(|state| state.character_id == character.id)
                    .filter(|state| {
                        scope_contains_position(
                            &scope,
                            state.book_number,
                            state.chapter_number,
                            state.scene_order,
                        )
                    })
                    .collect::<Vec<_>>();
                for window in scoped_states.windows(2) {
                    let previous = window[0];
                    let current = window[1];
                    if current.book_number == previous.book_number
                        && current.chapter_number == previous.chapter_number
                        && current.scene_order == previous.scene_order
                    {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "character_consistency".to_string(),
                            message: format!(
                                "character '{}' has multiple state snapshots at book {}, chapter {}, scene {}",
                                character.name, current.book_number, current.chapter_number, current.scene_order
                            ),
                            entity_ids: vec![current.id.clone()],
                            suggested_action: Some("consolidate duplicate state commits for this scene".to_string()),
                            evidence: None,
                        });
                    }
                }
            }
        }

        if should_run_check(&requested_checks_set, "agency_tracking") {
            for plan in &scoped_plans {
                let low_purpose_count = plan
                    .scenes
                    .iter()
                    .filter(|scene| scene.purpose.trim().len() < 12)
                    .count();
                if low_purpose_count > 0 {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "agency_tracking".to_string(),
                        message: format!(
                            "chapter plan {}:{} has {} scene purposes that are too vague to audit agency",
                            plan.book_number, plan.chapter_number, low_purpose_count
                        ),
                        entity_ids: vec![plan.id.clone()],
                        suggested_action: Some(
                            "rewrite scene purposes as concrete choices or pressures".to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "try_fail_cycle_tracking") {
            let conflicts = self
                .repository
                .list_conflicts_by_project(&project_id)
                .await?;
            for conflict in conflicts {
                let steps = conflict.try_fail_cycles.len();
                if conflict.expected_total_cycles.unwrap_or(steps as i32) >= 2 && steps < 2 {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "try_fail_cycle_tracking".to_string(),
                        message: format!(
                            "conflict '{}' does not yet have enough try-fail steps",
                            conflict.name
                        ),
                        entity_ids: vec![conflict.id.clone()],
                        suggested_action: Some(
                            "add more failed attempts before resolution".to_string(),
                        ),
                        evidence: None,
                    });
                }
                if conflict.resolution_summary.is_some() && steps == 0 {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "try_fail_cycle_tracking".to_string(),
                        message: format!(
                            "conflict '{}' resolves without recorded failed attempts",
                            conflict.name
                        ),
                        entity_ids: vec![conflict.id.clone()],
                        suggested_action: Some(
                            "record the failed attempts or simplify the conflict model".to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "consequence_delivery_audit") {
            let conflicts = self
                .repository
                .list_conflicts_by_project(&project_id)
                .await?;
            for conflict in conflicts {
                for consequence in conflict.stated_consequences {
                    if consequence.delivered {
                        continue;
                    }
                    issues.push(ConsistencyIssue {
                        severity: if consequence.must_demonstrate_by.is_some() {
                            "warning".to_string()
                        } else {
                            "info".to_string()
                        },
                        check_type: "consequence_delivery_audit".to_string(),
                        message: format!(
                            "conflict '{}' has an undelivered consequence: {}",
                            conflict.name, consequence.description
                        ),
                        entity_ids: vec![conflict.id.clone()],
                        suggested_action: Some(
                            "show the consequence on page or mark it intentionally deferred"
                                .to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "content_boundary_compliance") {
            for scene in &scenes {
                if scene.content_rating.eq_ignore_ascii_case("Explicit") {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "content_boundary_compliance".to_string(),
                        message: format!(
                            "scene {} is explicit and should be reviewed against reader boundaries manually",
                            scene.id
                        ),
                        entity_ids: vec![scene.id.clone()],
                        suggested_action: Some("review scene tags and boundaries before finalizing".to_string()),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "knowledge_contradiction_detection")
            && !scoped_annotations.is_empty()
            && scenes.is_empty()
        {
            issues.push(ConsistencyIssue {
                severity: "info".to_string(),
                check_type: "knowledge_contradiction_detection".to_string(),
                message:
                    "scene annotations exist without scoped scenes; knowledge checks are incomplete"
                        .to_string(),
                entity_ids: scoped_annotations
                    .iter()
                    .map(|annotation| annotation.id.clone())
                    .collect(),
                suggested_action: Some(
                    "restore or rescope the related scenes before running contradiction checks"
                        .to_string(),
                ),
                evidence: None,
            });
        }

        if should_run_check(&requested_checks_set, "knowledge_contradiction_detection") {
            let future_knowledge = self
                .repository
                .list_future_knowledge_by_project(&project_id)
                .await?
                .into_iter()
                .filter(|knowledge| {
                    scope_contains_position(
                        &scope,
                        knowledge.learned_at.book_number,
                        knowledge.learned_at.chapter_number,
                        knowledge.learned_at.scene_order.unwrap_or(0),
                    )
                })
                .collect::<Vec<_>>();
            let timeline_events = self
                .repository
                .list_timeline_events_by_project(&project_id)
                .await?;
            let timeline_event_ids = timeline_events
                .iter()
                .map(|event| (event.id.clone(), event))
                .collect::<BTreeMap<_, _>>();
            let interventions = self
                .repository
                .list_temporal_interventions_by_project(&project_id)
                .await?;

            for knowledge in &future_knowledge {
                let learned_index = story_index_from_placement(&knowledge.learned_at);

                if let Some(expires_at) = knowledge.expires_at.as_ref() {
                    let expires_index = story_index_from_placement(expires_at);
                    if expires_index < learned_index {
                        issues.push(ConsistencyIssue {
                            severity: "error".to_string(),
                            check_type: "knowledge_contradiction_detection".to_string(),
                            message: format!(
                                "future knowledge '{}' expires before it is learned",
                                knowledge.knowledge_summary
                            ),
                            entity_ids: vec![knowledge.id.clone()],
                            suggested_action: Some(
                                "move the expiry later or revise the learned-at placement"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }

                let invalidating_interventions = interventions
                    .iter()
                    .filter(|intervention| {
                        intervention
                            .consequences
                            .iter()
                            .any(|consequence| consequence.to_lowercase().contains("invalidate"))
                    })
                    .filter_map(|intervention| {
                        intervention
                            .target_event_id
                            .as_ref()
                            .and_then(|id| timeline_event_ids.get(id).copied())
                            .map(|event| (intervention, event))
                    })
                    .filter(|(_, event)| {
                        story_index_from_placement(&event.placement) >= learned_index
                    })
                    .collect::<Vec<_>>();

                if !invalidating_interventions.is_empty() && knowledge.expires_at.is_none() {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "knowledge_contradiction_detection".to_string(),
                        message: format!(
                            "future knowledge '{}' may be invalidated by a later intervention but has no expiry",
                            knowledge.knowledge_summary
                        ),
                        entity_ids: std::iter::once(knowledge.id.clone())
                            .chain(
                                invalidating_interventions
                                    .iter()
                                    .map(|(intervention, _)| intervention.id.clone()),
                            )
                            .collect(),
                        suggested_action: Some(
                            "set an expiry placement or clarify why the knowledge remains valid"
                                .to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        // The write-time retcon scanner also sees character state (the Phase-4
        // registry does not). Resolve inherited scenes against the active branch.
        if should_run_check(&requested_checks_set, "retcon_reachability") {
            let resolved = self
                .repository
                .list_scenes_resolved_for_branch(&project_id, &active_branch.id)
                .await?;
            let retcon_scenes = self
                .narrow_scenes_by_subjects(
                    &project_id,
                    &active_branch.id,
                    scoped_scenes(resolved, &scope),
                    &input.subjects,
                )
                .await?;
            for scene in &retcon_scenes {
                let mut effective_scene = scene.clone();
                effective_scene.branch_id = active_branch.id.clone();
                for finding in self
                    .scan_retcon_findings(&project_id, &effective_scene)
                    .await?
                {
                    let mut issue = retcon_finding_to_consistency_issue(&finding);
                    issue.entity_ids.push(scene.id.clone());
                    if !issues.iter().any(|existing| {
                        existing.check_type == issue.check_type
                            && existing.message == issue.message
                            && existing.entity_ids == issue.entity_ids
                    }) {
                        issues.push(issue.clone());
                    }
                    // Stable detector-name alias: dead-character acting is a
                    // first-class contradiction type for consumers that do not
                    // know the historical `retcon_reachability` bucket.
                    if matches!(
                        finding,
                        spindle_core::models::RetconFinding::DeadCharacterAct { .. }
                    ) && !issues.iter().any(|existing| {
                        existing.check_type == "dead_character_acting"
                            && existing.message == issue.message
                            && existing.entity_ids == issue.entity_ids
                    }) {
                        let mut alias = issue;
                        alias.check_type = "dead_character_acting".to_string();
                        issues.push(alias);
                    }
                }
            }
        }

        // ── Phase-4 validator fan-out ───────────────────────────────
        // Runs canonical_fact_prose_drift / world_rule_semantic_drift /
        // voice_drift / retcon_reachability across the scoped scenes. The
        // resulting issues are appended to `issues` (and surface in
        // `report_sections` via `build_consistency_report_sections` below).
        // Mirrors `services/mod.rs:6233` in 705b835^.
        let phase_four_checks = requested_phase_four_validator_checks(&requested_checks_set);
        let phase_four_issues = self
            .run_phase_four_validator_checks_for_scenes(
                &project_id,
                &active_branch.id,
                &scenes,
                &phase_four_checks,
                true,
            )
            .await?;
        issues.extend(phase_four_issues);

        // ── Gate 1 + 3: scene divergence detection ──────────────────
        if should_run_check(&requested_checks_set, "scene_divergence") {
            let source_links = self
                .repository
                .list_scene_source_links_by_project(&project_id)
                .await?;
            for link in &source_links {
                let link_scene_id = link.scene_id.clone();
                if !scene_ids.contains(&link_scene_id) {
                    continue; // outside the requested scope
                }
                let Some(scene) = scenes.iter().find(|scene| scene.id == link_scene_id) else {
                    continue;
                };
                let observation = if let Some(files) = source_files {
                    let source = files
                        .get(&link.source_path)
                        .context("linked file was missing from the checkpoint input observation")?;
                    evaluate_observed_scene_divergence(link, scene, source)
                } else {
                    evaluate_scene_divergence(link, scene)
                };
                if let Some(observation) = observation {
                    issues.push(
                        crate::sqlite::source_bridge::divergence_observation_to_consistency_issue(
                            &observation,
                            &link.source_path,
                            &link_scene_id,
                        ),
                    );
                }
            }
        }

        // ── Gate 2: scope-aware canonical fact contradiction detection ──
        // Two active facts conflict only when they share a subject+predicate key,
        // carry different values, AND have overlapping validity windows. Facts
        // with disjoint windows are legitimate evolving state, not contradictions.
        if should_run_check(&requested_checks_set, "canonical_fact_consistency") {
            let (facts, history) = self
                .repository
                .canonical_facts_for_continuity(&project_id, &active_branch.id)
                .await?;
            for contradiction in super::scene_changes::detect_scene_fact_contradictions(
                &facts,
                &history,
                &[],
                &project_id,
            ) {
                issues.push(ConsistencyIssue {
                    severity: "error".to_string(),
                    check_type: "canonical_fact_consistency".to_string(),
                    message: format!(
                        "canonical fact '{}' has conflicting active values: {}",
                        contradiction.composite_key,
                        contradiction
                            .values
                            .iter()
                            .map(|value| format!("'{value}'"))
                            .collect::<Vec<_>>()
                            .join(" vs ")
                    ),
                    entity_ids: contradiction.conflicting_ids,
                    suggested_action: Some(
                        "supersede the outdated fact (register_canonical_fact with supersedes_fact_id) or set distinct validity windows".to_string(),
                    ),
                    evidence: None,
                });
            }
        }

        if should_run_check(&requested_checks_set, "research_accuracy") {
            // Check 1: Claims without note or source provenance
            let claims = self
                .repository
                .list_research_claims_by_project(&project_id)
                .await?;
            for claim in claims {
                if claim.note_id.is_none() && claim.source_id.is_none() {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "research_accuracy".to_string(),
                        message: format!(
                            "Research claim '{}' ({}) has no note or source provenance",
                            claim.claim, claim.id
                        ),
                        entity_ids: vec![claim.id.clone()],
                        suggested_action: Some(
                            "Link this claim to a parent note or source".to_string(),
                        ),
                        evidence: None,
                    });
                }
            }

            // Check 2: Missing usage for scenes requiring research
            for scene in &scenes {
                let plan_scene = scoped_plans
                    .iter()
                    .find(|plan| {
                        plan.book_number == scene.book_number
                            && plan.chapter_number == scene.chapter_number
                    })
                    .and_then(|plan| {
                        plan.scenes
                            .iter()
                            .find(|s| s.scene_order == scene.scene_order)
                    });

                let is_required = plan_scene
                    .and_then(|ps| ps.research_required)
                    .unwrap_or(false);
                let has_required_tags = plan_scene
                    .map(|ps| !ps.research_tags.is_empty())
                    .unwrap_or(false);

                if is_required || has_required_tags {
                    let usages = self
                        .list_research_usages_for_scene(&project_id, &scene.id)
                        .await?;
                    let total_usages: usize = usages
                        .iter()
                        .map(|u| u.source_ids.len() + u.note_ids.len() + u.claim_ids.len())
                        .sum();
                    if total_usages == 0 {
                        let reason = if is_required {
                            "is marked as research_required"
                        } else {
                            "has required research tags"
                        };
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "research_accuracy".to_string(),
                            message: format!(
                                "Scene {} (book {}, chapter {} scene {}) {} but has no recorded research usage",
                                scene.id, scene.book_number, scene.chapter_number, scene.scene_order, reason
                            ),
                            entity_ids: vec![scene.id.clone()],
                            suggested_action: Some("Draft or save the scene with research references".to_string()),
                            evidence: None,
                        });
                    }
                }
            }
        }

        // Chapter lookup for the metadata-only motif/theme audits below: each
        // scoped scene id maps to its (book, chapter) key, and the scoped
        // chapter set feeds the ≥3-chapter noise gate on unused motifs.
        let scene_chapter_by_id: BTreeMap<String, (i32, i32)> = scenes
            .iter()
            .map(|scene| (scene.id.clone(), (scene.book_number, scene.chapter_number)))
            .collect();
        let scoped_chapter_keys: BTreeSet<(i32, i32)> =
            scene_chapter_by_id.values().copied().collect();

        if should_run_check(&requested_checks_set, "motif_usage_audit") {
            let mut motifs = self
                .repository
                .list_motifs_by_project(&project_id)
                .await?
                .into_iter()
                .filter(|motif| motif.archived_at.is_none())
                .collect::<Vec<_>>();
            // Deterministic finding order: entity id then chapter (chapter
            // order falls out of the BTreeMap iteration below).
            motifs.sort_by(|a, b| a.id.cmp(&b.id));

            // Count beat-annotation motif links per (motif, chapter) within
            // scope, plus whether the motif was linked anywhere in scope at all.
            let mut links_by_motif_chapter: BTreeMap<(String, (i32, i32)), i64> = BTreeMap::new();
            let mut linked_motifs: BTreeSet<String> = BTreeSet::new();
            for annotation in &scoped_annotations {
                let Some(chapter) = scene_chapter_by_id.get(&annotation.scene_id).copied() else {
                    continue;
                };
                for motif_id in &annotation.motif_ids {
                    linked_motifs.insert(motif_id.clone());
                    *links_by_motif_chapter
                        .entry((motif_id.clone(), chapter))
                        .or_insert(0) += 1;
                }
            }

            for motif in &motifs {
                if let Some(limit) = motif.max_uses_per_chapter {
                    // Overuse: strictly above the limit fires; exactly at the
                    // limit is clean.
                    for ((motif_id, chapter), count) in &links_by_motif_chapter {
                        if motif_id != &motif.id {
                            continue;
                        }
                        if *count > limit as i64 {
                            issues.push(ConsistencyIssue {
                                severity: "warning".to_string(),
                                check_type: "motif_usage_audit".to_string(),
                                message: format!(
                                    "motif '{}' is linked {} time(s) in book {}, chapter {}, over its limit of {}",
                                    motif.name, count, chapter.0, chapter.1, limit
                                ),
                                entity_ids: vec![motif.id.clone()],
                                suggested_action: Some(
                                    "thin the motif in this chapter or raise max_uses_per_chapter"
                                        .to_string(),
                                ),
                                evidence: None,
                            });
                        }
                    }
                }

                // Declared-but-unused: only when the scope covers ≥3 chapters,
                // to avoid noise on small scopes.
                if scoped_chapter_keys.len() >= 3 && !linked_motifs.contains(&motif.id) {
                    issues.push(ConsistencyIssue {
                        severity: "info".to_string(),
                        check_type: "motif_usage_audit".to_string(),
                        message: format!(
                            "motif '{}' is declared but never linked by any beat annotation in scope",
                            motif.name
                        ),
                        entity_ids: vec![motif.id.clone()],
                        suggested_action: Some(
                            "annotate a scene with this motif or archive it".to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        if should_run_check(&requested_checks_set, "theme_placement_audit") {
            let mut themes = self
                .repository
                .list_themes_by_project(&project_id)
                .await?
                .into_iter()
                .filter(|theme| theme.archived_at.is_none())
                .collect::<Vec<_>>();
            // Deterministic finding order: entity id (introduction before
            // resolution within a theme).
            themes.sort_by(|a, b| a.id.cmp(&b.id));

            // Chapters in which each theme is linked by a beat annotation.
            let mut theme_link_chapters: BTreeMap<String, BTreeSet<(i32, i32)>> = BTreeMap::new();
            for annotation in &scoped_annotations {
                let Some(chapter) = scene_chapter_by_id.get(&annotation.scene_id).copied() else {
                    continue;
                };
                for theme_id in &annotation.theme_ids {
                    theme_link_chapters
                        .entry(theme_id.clone())
                        .or_default()
                        .insert(chapter);
                }
            }

            for theme in &themes {
                let linked_chapters = theme_link_chapters.get(&theme.id);
                for (label, placement) in [
                    ("introduction", theme.introduction_point.as_ref()),
                    ("resolution", theme.resolution_point.as_ref()),
                ] {
                    let Some(placement) = placement else {
                        continue;
                    };
                    let chapter = (placement.book_number, placement.chapter_number);
                    if !scope_contains_chapter(&scope, chapter.0, chapter.1) {
                        continue;
                    }
                    let linked_here = linked_chapters
                        .map(|chapters| chapters.contains(&chapter))
                        .unwrap_or(false);
                    if !linked_here {
                        issues.push(ConsistencyIssue {
                            severity: "info".to_string(),
                            check_type: "theme_placement_audit".to_string(),
                            message: format!(
                                "theme '{}' declares its {} point at book {}, chapter {} but no beat annotation links it there",
                                theme.theme_statement, label, chapter.0, chapter.1
                            ),
                            entity_ids: vec![theme.id.clone()],
                            suggested_action: Some(
                                "annotate a scene in that chapter with this theme or move the placement"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
        }

        // plot_line_convergence_audit (V0022): a plot line whose convergence
        // point resolves to a chapter in scope, that declares connected
        // conflicts and/or themes, but whose convergence chapter carries no beat
        // annotation linking any of those connected ids → info. A convergence
        // outside scope, or a plot line that declares no connected ids at all,
        // is silent.
        if should_run_check(&requested_checks_set, "plot_line_convergence_audit") {
            let mut plot_lines = self
                .repository
                .list_plot_lines_by_project(&project_id)
                .await?
                .into_iter()
                .filter(|plot_line| plot_line.archived_at.is_none())
                .collect::<Vec<_>>();
            // Deterministic finding order: entity id then chapter.
            plot_lines.sort_by(|a, b| a.id.cmp(&b.id));

            // Conflicts and themes linked by a beat annotation, keyed by chapter.
            let mut conflicts_by_chapter: BTreeMap<(i32, i32), BTreeSet<String>> = BTreeMap::new();
            let mut themes_by_chapter: BTreeMap<(i32, i32), BTreeSet<String>> = BTreeMap::new();
            for annotation in &scoped_annotations {
                let Some(chapter) = scene_chapter_by_id.get(&annotation.scene_id).copied() else {
                    continue;
                };
                for conflict_id in &annotation.conflict_ids {
                    conflicts_by_chapter
                        .entry(chapter)
                        .or_default()
                        .insert(conflict_id.clone());
                }
                for theme_id in &annotation.theme_ids {
                    themes_by_chapter
                        .entry(chapter)
                        .or_default()
                        .insert(theme_id.clone());
                }
            }

            for plot_line in &plot_lines {
                if plot_line.connected_conflict_ids.is_empty()
                    && plot_line.connected_theme_ids.is_empty()
                {
                    // No declared connections → nothing to check against.
                    continue;
                }
                // Convergence chapters in scope, ascending for deterministic order.
                let mut convergence_chapters: Vec<(i32, i32)> = plot_line
                    .convergence_points
                    .iter()
                    .map(|point| (point.book_number, point.chapter_number))
                    .filter(|(book, chapter)| scope_contains_chapter(&scope, *book, *chapter))
                    .collect();
                convergence_chapters.sort_unstable();
                convergence_chapters.dedup();

                for chapter in convergence_chapters {
                    let conflict_here = conflicts_by_chapter.get(&chapter);
                    let theme_here = themes_by_chapter.get(&chapter);
                    let linked = plot_line
                        .connected_conflict_ids
                        .iter()
                        .any(|id| conflict_here.map(|set| set.contains(id)).unwrap_or(false))
                        || plot_line
                            .connected_theme_ids
                            .iter()
                            .any(|id| theme_here.map(|set| set.contains(id)).unwrap_or(false));
                    if !linked {
                        issues.push(ConsistencyIssue {
                            severity: "info".to_string(),
                            check_type: "plot_line_convergence_audit".to_string(),
                            message: format!(
                                "plot line '{}' converges at book {}, chapter {} but no beat annotation there links any of its connected conflicts or themes",
                                plot_line.name, chapter.0, chapter.1
                            ),
                            entity_ids: vec![plot_line.id.clone()],
                            suggested_action: Some(
                                "annotate a scene in that chapter with a connected conflict/theme, or revise the convergence point"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
        }

        // arc_milestone_audit (V0022): a milestone placed at chapter P (in or
        // before the scope end) that has not been reached. If the manuscript
        // already runs past P (max scoped chapter ≥ P+1) → warning with the
        // overdue count; if the scope has only reached P (max == P) → info "due
        // now". A milestone with a `reached_at` marker, or with no placement, is
        // silent.
        if should_run_check(&requested_checks_set, "arc_milestone_audit") {
            let mut arcs = self
                .repository
                .list_character_arcs_by_project(&project_id)
                .await?
                .into_iter()
                .filter(|arc| arc.archived_at.is_none())
                .collect::<Vec<_>>();
            // Deterministic finding order: entity id then chapter.
            arcs.sort_by(|a, b| a.id.cmp(&b.id));

            // Max scoped chapter per book, from the scoped scene set.
            let mut max_chapter_by_book: BTreeMap<i32, i32> = BTreeMap::new();
            for (book, chapter) in &scoped_chapter_keys {
                let entry = max_chapter_by_book.entry(*book).or_insert(*chapter);
                if *chapter > *entry {
                    *entry = *chapter;
                }
            }

            for arc in &arcs {
                // Milestones in ascending placement order for deterministic finds.
                let mut pending: Vec<(&str, i32, i32)> = arc
                    .milestones
                    .iter()
                    .filter(|milestone| milestone.reached_at.is_none())
                    .filter_map(|milestone| {
                        milestone.placement.as_ref().map(|placement| {
                            (
                                milestone.label.as_str(),
                                placement.book_number,
                                placement.chapter_number,
                            )
                        })
                    })
                    .collect();
                pending.sort_by(|a, b| (a.1, a.2, a.0).cmp(&(b.1, b.2, b.0)));

                for (label, book, milestone_chapter) in pending {
                    if !scope_contains_chapter(&scope, book, milestone_chapter) {
                        continue;
                    }
                    let Some(max_chapter) = max_chapter_by_book.get(&book).copied() else {
                        continue;
                    };
                    if max_chapter < milestone_chapter {
                        // Manuscript hasn't reached the milestone chapter yet.
                        continue;
                    }
                    // max_chapter >= milestone_chapter here; strictly greater
                    // means the manuscript has run past the due chapter.
                    if max_chapter > milestone_chapter {
                        issues.push(ConsistencyIssue {
                            severity: "warning".to_string(),
                            check_type: "arc_milestone_audit".to_string(),
                            message: format!(
                                "arc milestone '{}' is due at book {}, chapter {} but is not marked reached, and the manuscript is {} chapter(s) past it",
                                label, book, milestone_chapter, max_chapter - milestone_chapter
                            ),
                            entity_ids: vec![arc.id.clone()],
                            suggested_action: Some(
                                "call update_arc_milestone to stamp reached_at where the \
                                 milestone lands, or to move its placement"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    } else {
                        // max_chapter == milestone_chapter.
                        issues.push(ConsistencyIssue {
                            severity: "info".to_string(),
                            check_type: "arc_milestone_audit".to_string(),
                            message: format!(
                                "arc milestone '{}' is due now at book {}, chapter {} and not yet marked reached",
                                label, book, milestone_chapter
                            ),
                            entity_ids: vec![arc.id.clone()],
                            suggested_action: Some(
                                "demonstrate the milestone in this chapter and set reached_at \
                                 via update_arc_milestone"
                                    .to_string(),
                            ),
                            evidence: None,
                        });
                    }
                }
            }
        }

        // conflict_escalation_audit (V0022): a conflict whose per-stage
        // demonstration markers are out of order — any pair (i < j) where stage
        // j is demonstrated (Some placement) while an earlier stage i is not →
        // warning naming the conflict and the out-of-order stage labels. All
        // demonstrated stages in order, or no markers at all, is silent.
        if should_run_check(&requested_checks_set, "conflict_escalation_audit") {
            let mut conflicts = self
                .repository
                .list_conflicts_by_project(&project_id)
                .await?
                .into_iter()
                .filter(|conflict| conflict.archived_at.is_none())
                .collect::<Vec<_>>();
            // Deterministic finding order: entity id.
            conflicts.sort_by(|a, b| a.id.cmp(&b.id));

            for conflict in &conflicts {
                let stages = &conflict.escalation_stages;
                let markers = &conflict.escalation_demonstrated;
                // Absent markers beyond the vector length read as None.
                let demonstrated = |index: usize| -> bool {
                    markers.get(index).map(|m| m.is_some()).unwrap_or(false)
                };
                let stage_label = |index: usize| -> String {
                    stages
                        .get(index)
                        .cloned()
                        .unwrap_or_else(|| format!("stage {}", index + 1))
                };
                // First out-of-order pair (earliest undemonstrated i, earliest
                // later demonstrated j) is enough to flag the conflict once.
                let mut flagged: Option<(usize, usize)> = None;
                let stage_count = stages.len().max(markers.len());
                'outer: for i in 0..stage_count {
                    if demonstrated(i) {
                        continue;
                    }
                    for j in (i + 1)..stage_count {
                        if demonstrated(j) {
                            flagged = Some((i, j));
                            break 'outer;
                        }
                    }
                }
                if let Some((i, j)) = flagged {
                    issues.push(ConsistencyIssue {
                        severity: "warning".to_string(),
                        check_type: "conflict_escalation_audit".to_string(),
                        message: format!(
                            "conflict '{}' demonstrates escalation stage '{}' before the earlier stage '{}' is demonstrated",
                            conflict.name, stage_label(j), stage_label(i)
                        ),
                        entity_ids: vec![conflict.id.clone()],
                        suggested_action: Some(
                            "demonstrate the earlier escalation stage first, or correct the demonstration markers"
                                .to_string(),
                        ),
                        evidence: None,
                    });
                }
            }
        }

        // secret_leak (design §2.4, deterministic tier): the audience-direction
        // complement to knowledge_timing. For each scoped scene, for each secret
        // fact whose circle-at-cursor does NOT cover a PRESENT character, scan
        // that out-of-circle speaker's ATTRIBUTED DIALOGUE (reusing voice_drift's
        // speaker attribution) for the secret's value lexeme (reusing
        // canonical_fact_prose_drift's whole-word matcher). A hit is the leak.
        // Narration/behavior scanning is deliberately out of v1 scope (deep tier,
        // next wave). Silent for projects with no secret facts.
        if should_run_check(&requested_checks_set, "secret_leak") {
            let secret_facts = self
                .repository
                .list_active_canonical_facts_by_project_and_branch(&project_id, &active_branch.id)
                .await?
                .into_iter()
                .filter(|fact| fact.secret)
                .collect::<Vec<_>>();

            if !secret_facts.is_empty() {
                let characters = self
                    .repository
                    .list_characters_by_project(&project_id)
                    .await?;
                let mention_records: Vec<spindle_core::character_mentions::CharacterMentionRecord> =
                    characters
                        .iter()
                        .map(|character| CharacterMentionRecord {
                            id: character.id.clone(),
                            name: character.name.clone(),
                            aliases: character.aliases.clone(),
                        })
                        .collect();
                let mention_resolver = CharacterMentionResolver::new(&mention_records);

                // Circle-at-cursor per fact is cursor-dependent, so compute it
                // per (scene, fact). Cache the raw circle rows per fact to avoid
                // repeated DB reads across scenes.
                let mut circle_cache: BTreeMap<String, Vec<(String, Option<i64>)>> =
                    BTreeMap::new();

                // Deterministic order: scenes are already ordered; secret facts
                // by id; leaking characters by id.
                let mut ordered_facts = secret_facts;
                ordered_facts.sort_by(|a, b| a.id.cmp(&b.id));

                for scene in &scenes {
                    let folded_speakers =
                        folded_dialogue_speaker_candidates(&scene.full_text, &mention_resolver);
                    let cursor = crate::format::story_index(
                        scene.book_number,
                        scene.chapter_number,
                        scene.scene_order,
                    );
                    for fact in &ordered_facts {
                        let value = crate::format::canonical_fact_value(fact);
                        if value.trim().is_empty() || value == "<unset>" {
                            continue;
                        }
                        // Circle rows (cached), narrowed to the scene cursor.
                        let rows = if let Some(rows) = circle_cache.get(&fact.id) {
                            rows.clone()
                        } else {
                            let rows = self
                                .repository
                                .secret_circle_members(&project_id, &active_branch.id, &fact.id)
                                .await?
                                .into_iter()
                                .map(|(character_id, learned_at)| {
                                    let idx = learned_at
                                        .as_ref()
                                        .map(crate::format::story_index_from_placement);
                                    (character_id, idx)
                                })
                                .collect::<Vec<_>>();
                            circle_cache.insert(fact.id.clone(), rows.clone());
                            rows
                        };
                        let circle_at_cursor: BTreeSet<&str> = rows
                            .iter()
                            .filter(|(_, idx)| idx.is_none_or(|i| i <= cursor))
                            .map(|(id, _)| id.as_str())
                            .collect();

                        // Present, out-of-circle characters (deterministic by id).
                        let mut leakers: Vec<_> = characters
                            .iter()
                            .filter(|character| !circle_at_cursor.contains(character.id.as_str()))
                            .filter_map(|character| {
                                let named =
                                    mention_resolver.mentions(&scene.full_text, &character.id);
                                (named || folded_speakers.contains(&character.id))
                                    .then_some((character, named))
                            })
                            .collect();
                        leakers.sort_by(|(a, _), (b, _)| a.id.cmp(&b.id));

                        for (character, named) in leakers {
                            let detect_dialogue_leak = if named {
                                secret_dialogue_assertion_with_resolver
                            } else {
                                secret_dialogue_assertion_with_folded_antecedent
                            };
                            let dialogue_leak = detect_dialogue_leak(
                                &scene.full_text,
                                &mention_resolver,
                                &character.id,
                                &value,
                            );
                            let suggested_action = |medium: &str| {
                                format!(
                                    "record the reveal (record_knowledge with secret_of_fact_id) if intended, or revise the {medium}"
                                )
                            };
                            if let Some(range) = dialogue_leak {
                                issues.push(ConsistencyIssue {
                                    severity: "warning".to_string(),
                                    check_type: "secret_leak".to_string(),
                                    message: format!(
                                        "scene (book {}, chapter {} scene {}): {} speaks secret fact '{}' ('{}') — no recorded reveal to {} before this scene",
                                        scene.book_number,
                                        scene.chapter_number,
                                        scene.scene_order,
                                        character.name,
                                        fact.predicate,
                                        value,
                                        character.name,
                                    ),
                                    entity_ids: vec![
                                        fact.id.clone(),
                                        character.id.clone(),
                                        scene.id.clone(),
                                    ],
                                    suggested_action: Some(suggested_action("dialogue")),
                                    evidence: Some(spindle_core::semantic_continuity::SemanticEvidenceSpanV1 {
                                        scene_id: scene.id.clone(),
                                        scene_sha256: spindle_core::semantic_continuity::scene_sha256(
                                            &scene.full_text,
                                        ),
                                        start_byte: range.start,
                                        end_byte: range.end,
                                        exact_quote: scene.full_text[range.start..range.end].to_string(),
                                    }),
                                });
                                continue;
                            }
                            if !named {
                                continue;
                            }
                            let scene_input = SceneValidationInputV1 {
                                scene_id: &scene.id,
                                book_number: scene.book_number,
                                chapter_number: scene.chapter_number,
                                scene_order: scene.scene_order,
                                text: &scene.full_text,
                            };
                            let candidate = SecretValidationCandidateV1 {
                                fact_id: fact.id.clone(),
                                predicate: fact.predicate.clone(),
                                value: value.clone(),
                                character_id: character.id.clone(),
                                character_name: character.name.clone(),
                                character_aliases: mention_resolver
                                    .aliases_for(&character.id)
                                    .to_vec(),
                                other_present_character_names: characters
                                    .iter()
                                    .filter(|other| other.id != character.id)
                                    .map(|other| other.name.clone())
                                    .collect(),
                                other_present_character_aliases: characters
                                    .iter()
                                    .filter(|other| other.id != character.id)
                                    .flat_map(|other| {
                                        mention_resolver.aliases_for(&other.id).iter().cloned()
                                    })
                                    .collect(),
                            };
                            if let Some(finding) =
                                detect_secret_narration_leak(&scene_input, &candidate)
                            {
                                issues.push(ConsistencyIssue {
                                    severity: finding.severity.as_str().to_string(),
                                    check_type: finding.check_type,
                                    message: finding.message,
                                    entity_ids: finding.entity_ids,
                                    suggested_action: Some(suggested_action("narration")),
                                    evidence: None,
                                });
                            }
                        }
                        let already_disclosed = issues.iter().any(|issue| {
                            issue.check_type == "secret_leak"
                                && issue.entity_ids.contains(&fact.id)
                                && issue.entity_ids.contains(&scene.id)
                        });
                        if !already_disclosed {
                            let holder_names: Vec<String> = fact
                                .subject_id
                                .as_ref()
                                .and_then(|holder_id| {
                                    characters
                                        .iter()
                                        .find(|character| &character.id == holder_id)
                                })
                                .map(|holder| {
                                    let mut names =
                                        mention_resolver.aliases_for(&holder.id).to_vec();
                                    if names.is_empty() {
                                        names.push(holder.name.clone());
                                    }
                                    names
                                })
                                .unwrap_or_default();
                            let in_circle_names: Vec<String> = characters
                                .iter()
                                .filter(|character| {
                                    circle_at_cursor.contains(character.id.as_str())
                                })
                                .flat_map(|character| {
                                    let mut names =
                                        mention_resolver.aliases_for(&character.id).to_vec();
                                    if names.is_empty() {
                                        names.push(character.name.clone());
                                    }
                                    names
                                })
                                .collect();
                            let generic_scene = SceneValidationInputV1 {
                                scene_id: &scene.id,
                                book_number: scene.book_number,
                                chapter_number: scene.chapter_number,
                                scene_order: scene.scene_order,
                                text: &scene.full_text,
                            };
                            if let Some(finding) = detect_secret_generic_disclosure(
                                &generic_scene,
                                &fact.id,
                                &value,
                                &holder_names,
                                &in_circle_names,
                            ) {
                                issues.push(ConsistencyIssue {
                                    severity: finding.severity.as_str().to_string(),
                                    check_type: finding.check_type,
                                    message: finding.message,
                                    entity_ids: finding.entity_ids,
                                    suggested_action: Some(
                                        "record the reveal (record_knowledge with secret_of_fact_id) if intended, or revise the disclosure"
                                            .to_string(),
                                    ),
                                    evidence: None,
                                });
                            }
                        }
                    }
                }
            }
        }

        // secret_leak DEEP tier (design §2.4, Item 5): model-backed behavioral
        // leak detection. Complements the deterministic (dialogue-lexeme) tier by
        // catching an out-of-circle character who ACTS ON, implies knowledge of,
        // or conspicuously avoids a secret. Runs ONLY when deep_check is set AND
        // the check is requested, one model call per (scene, secret-set), capped
        // and rating-gated. Silent for projects with no secret facts.
        if deep_check && should_run_check(&requested_checks_set, "secret_leak") {
            use spindle_core::voice::{VoiceDriftCharacter, character_present_in_scene};

            let secret_facts = self
                .repository
                .list_active_canonical_facts_by_project_and_branch(&project_id, &active_branch.id)
                .await?
                .into_iter()
                .filter(|fact| fact.secret)
                .collect::<Vec<_>>();

            if !secret_facts.is_empty() {
                let characters = self
                    .repository
                    .list_characters_by_project(&project_id)
                    .await?;
                let name_of: BTreeMap<&str, &str> = characters
                    .iter()
                    .map(|c| (c.id.as_str(), c.name.as_str()))
                    .collect();

                // Cache raw circle rows per fact to avoid repeated DB reads.
                let mut circle_cache: BTreeMap<String, Vec<(String, Option<i64>)>> =
                    BTreeMap::new();
                let mut ordered_facts = secret_facts;
                ordered_facts.sort_by(|a, b| a.id.cmp(&b.id));

                // Scenes are already in story order; build one scan unit per scene
                // that has at least one in-play secret (an out-of-circle present
                // character), preserving that order for the cap ranking.
                let mut units: Vec<SecretLeakScanUnit> = Vec::new();
                for scene in &scenes {
                    let cursor = crate::format::story_index(
                        scene.book_number,
                        scene.chapter_number,
                        scene.scene_order,
                    );
                    // Present cast for this scene (deterministic by id).
                    let present: Vec<&crate::sqlite::records::Character> = characters
                        .iter()
                        .filter(|character| {
                            character_present_in_scene(
                                &scene.full_text,
                                &VoiceDriftCharacter {
                                    id: character.id.clone(),
                                    name: character.name.clone(),
                                },
                            )
                        })
                        .collect();
                    if present.is_empty() {
                        continue;
                    }

                    let mut secrets_in_play: Vec<SecretInPlay> = Vec::new();
                    let mut unaware_present: BTreeMap<String, String> = BTreeMap::new();
                    for fact in &ordered_facts {
                        let value = crate::format::canonical_fact_value(fact);
                        if value.trim().is_empty() || value == "<unset>" {
                            continue;
                        }
                        let rows = if let Some(rows) = circle_cache.get(&fact.id) {
                            rows.clone()
                        } else {
                            let rows = self
                                .repository
                                .secret_circle_members(&project_id, &active_branch.id, &fact.id)
                                .await?
                                .into_iter()
                                .map(|(character_id, learned_at)| {
                                    let idx = learned_at
                                        .as_ref()
                                        .map(crate::format::story_index_from_placement);
                                    (character_id, idx)
                                })
                                .collect::<Vec<_>>();
                            circle_cache.insert(fact.id.clone(), rows.clone());
                            rows
                        };
                        let circle_at_cursor: BTreeSet<&str> = rows
                            .iter()
                            .filter(|(_, idx)| idx.is_none_or(|i| i <= cursor))
                            .map(|(id, _)| id.as_str())
                            .collect();

                        let known: Vec<String> = present
                            .iter()
                            .filter(|c| circle_at_cursor.contains(c.id.as_str()))
                            .map(|c| c.id.clone())
                            .collect();
                        let unaware: Vec<String> = present
                            .iter()
                            .filter(|c| !circle_at_cursor.contains(c.id.as_str()))
                            .map(|c| c.id.clone())
                            .collect();

                        // "In play" = the circle does NOT cover the whole present
                        // cast (at least one out-of-circle present character).
                        if unaware.is_empty() {
                            continue;
                        }
                        for id in &unaware {
                            unaware_present.insert(
                                id.clone(),
                                name_of.get(id.as_str()).unwrap_or(&id.as_str()).to_string(),
                            );
                        }
                        secrets_in_play.push(SecretInPlay {
                            fact_value: value,
                            known_present: known,
                            unaware_present: unaware,
                        });
                    }

                    if secrets_in_play.is_empty() {
                        continue;
                    }
                    units.push(SecretLeakScanUnit {
                        scene_id: scene.id.clone(),
                        scene_ref: format!(
                            "book {}, chapter {} scene {}",
                            scene.book_number, scene.chapter_number, scene.scene_order
                        ),
                        scene_rating: scene.content_rating.clone(),
                        scene_text: scene.full_text.clone(),
                        secrets: secrets_in_play,
                        unaware_present,
                    });
                }
                let mut coverage = spindle_core::models::AuditCoverage::new(
                    "secret_leak",
                    units.iter().map(|u| u.scene_id.clone()),
                );
                coverage.window(deep_offset, SECRET_LEAK_DEEP_SCAN_CAP);
                units = units
                    .into_iter()
                    .skip(deep_offset)
                    .take(SECRET_LEAK_DEEP_SCAN_CAP)
                    .collect();
                let unscanned = coverage.eligible.saturating_sub(units.len());
                issues.extend(
                    self.deep_secret_behavioral_leak_issues(&units, unscanned, &mut coverage)
                        .await?,
                );
                audit_coverage.push(coverage);
                record_deep_stage(tracker, "secret_leak.deep", &issues, &audit_coverage);
            }
        }

        if should_run_check(&requested_checks_set, "canon_consistency") {
            issues.extend(
                self.canon_consistency_issues(&project_id, &active_branch.id)
                    .await?,
            );
        }

        if let Some(requested_severities) = requested_severities_set.as_ref() {
            issues.retain(|issue| requested_severities.contains(issue.severity.as_str()));
        }

        let mut semantic_summary = None;
        let mut semantic_scene_summaries: Vec<
            spindle_core::semantic_continuity::SemanticSceneSummaryV1,
        > = Vec::new();
        if let Some(mode) = input.semantic_mode.filter(|mode| !mode.is_off()) {
            let started = std::time::Instant::now();
            let (requests, audit) = self
                .semantic_requests_for_scenes(&project_id, &active_branch.id, &scenes)
                .await?;
            let scene_by_id: BTreeMap<&str, &crate::sqlite::records::Scene> = scenes
                .iter()
                .map(|scene| (scene.id.as_str(), scene))
                .collect();
            let mut summary = spindle_core::semantic_continuity::SemanticRunSummaryV1 {
                mode,
                scenes: scenes.len(),
                candidate_scenes: audit.candidate_scene_count,
                candidates: audit.candidate_count,
                ..Default::default()
            };
            let mut coverage = spindle_core::models::AuditCoverage::new(
                "semantic_continuity",
                scenes.iter().map(|scene| scene.id.clone()),
            );
            let run_deadline = std::time::Duration::from_secs(
                spindle_core::semantic_continuity::SEMANTIC_RUN_WALL_CLOCK_SECONDS,
            );
            let run_deadline_at = std::time::Instant::now() + run_deadline;
            let mut host_reports: std::collections::BTreeMap<
                &str,
                &spindle_core::semantic_continuity::SemanticHostReportV1,
            > = std::collections::BTreeMap::new();
            for report in &input.semantic_host_reports {
                if host_reports
                    .insert(report.request_id.as_str(), report)
                    .is_some()
                {
                    summary.errors.push(
                        spindle_core::semantic_continuity::SemanticJudgeErrorV1::new(
                            spindle_core::semantic_continuity::SemanticErrorKind::StaleHostRequest,
                            "duplicate host report request_id",
                        ),
                    );
                }
            }
            let requested_ids: BTreeSet<&str> = requests
                .iter()
                .map(|request| request.request_id.as_str())
                .collect();
            for report in &input.semantic_host_reports {
                if !requested_ids.contains(report.request_id.as_str()) {
                    summary.errors.push(
                        spindle_core::semantic_continuity::SemanticJudgeErrorV1::new(
                            spindle_core::semantic_continuity::SemanticErrorKind::StaleHostRequest,
                            "host report does not match a current request",
                        ),
                    );
                }
            }
            if requests.len() > spindle_core::semantic_continuity::SEMANTIC_MAX_SCENES_PER_RUN {
                summary.errors.push(
                    spindle_core::semantic_continuity::SemanticJudgeErrorV1::new(
                        spindle_core::semantic_continuity::SemanticErrorKind::BudgetExceeded,
                        "semantic run scene ceiling reached",
                    ),
                );
                for request in requests
                    .iter()
                    .skip(spindle_core::semantic_continuity::SEMANTIC_MAX_SCENES_PER_RUN)
                {
                    coverage
                        .not_evaluated_ids
                        .push(request.candidate_set.scene_id.clone());
                }
            }
            for request in requests
                .iter()
                .take(spindle_core::semantic_continuity::SEMANTIC_MAX_SCENES_PER_RUN)
            {
                if started.elapsed() >= run_deadline {
                    summary.errors.push(
                        spindle_core::semantic_continuity::SemanticJudgeErrorV1::new(
                            spindle_core::semantic_continuity::SemanticErrorKind::BudgetExceeded,
                            "semantic run wall-clock ceiling reached",
                        ),
                    );
                    coverage
                        .not_evaluated_ids
                        .push(request.candidate_set.scene_id.clone());
                    continue;
                }
                let Some(scene) = scene_by_id.get(request.candidate_set.scene_id.as_str()) else {
                    continue;
                };
                if request.candidate_set.candidates.is_empty() {
                    coverage
                        .not_evaluated_ids
                        .push(request.candidate_set.scene_id.clone());
                    continue;
                }
                let scene_started = std::time::Instant::now();
                let before = (
                    summary.cache_hits,
                    summary.model_calls,
                    summary.input_tokens,
                    summary.output_tokens,
                    summary.errors.len(),
                    summary.calls.len(),
                );
                let judged = if let Some(report) = host_reports.get(request.request_id.as_str()) {
                    self.accept_semantic_host_report(
                        request,
                        report,
                        &scene.full_text,
                        &mut summary,
                    )
                    .await
                } else {
                    self.judge_semantic_scene(request, scene, &mut summary, run_deadline_at)
                        .await
                };
                let scene_judgment_count =
                    judged.as_ref().map_or(0, |report| report.judgments.len());
                match judged {
                    Ok(report) => {
                        summary.judgments += report.judgments.len();
                        let (warnings, infos, semantic_issues, outcome) =
                            super::semantic_judge::semantic_issue_from_report(
                                &report,
                                request,
                                mode == spindle_core::semantic_continuity::SemanticMode::On,
                                &issues,
                            );
                        summary.warnings += warnings;
                        summary.infos += infos;
                        for (verdict, count) in outcome.verdicts {
                            *summary.verdicts.entry(verdict).or_default() += count;
                        }
                        if summary.confidence_buckets.is_empty() {
                            summary.confidence_buckets = vec![0; 5];
                        }
                        for (index, count) in outcome.confidence_buckets.iter().enumerate() {
                            summary.confidence_buckets[index] += count;
                        }
                        for (reason, count) in outcome.discard_reasons {
                            *summary.discard_reasons.entry(reason).or_default() += count;
                        }
                        issues.extend(semantic_issues);
                        if !coverage
                            .evaluated_ids
                            .iter()
                            .any(|id| id == &request.candidate_set.scene_id)
                        {
                            coverage
                                .evaluated_ids
                                .push(request.candidate_set.scene_id.clone());
                        }
                    }
                    Err(error) => {
                        summary.errors.push(error);
                        if !coverage
                            .not_evaluated_ids
                            .iter()
                            .any(|id| id == &request.candidate_set.scene_id)
                        {
                            coverage
                                .not_evaluated_ids
                                .push(request.candidate_set.scene_id.clone());
                        }
                    }
                }
                for call in &summary.calls[before.5..] {
                    *summary
                        .stop_reasons
                        .entry(call.stop_reason.clone())
                        .or_default() += 1;
                }
                let scene_warnings = summary.warnings.saturating_sub(
                    semantic_scene_summaries
                        .iter()
                        .map(|scene| scene.warnings)
                        .sum::<usize>(),
                );
                let scene_infos = summary.infos.saturating_sub(
                    semantic_scene_summaries
                        .iter()
                        .map(|scene| scene.infos)
                        .sum::<usize>(),
                );
                let scene_error = summary.errors.get(before.4).cloned();
                semantic_scene_summaries.push(
                    spindle_core::semantic_continuity::SemanticSceneSummaryV1 {
                        scene_id: request.candidate_set.scene_id.clone(),
                        candidates: request.candidate_set.candidates.len(),
                        judgments: scene_judgment_count,
                        warnings: scene_warnings,
                        infos: scene_infos,
                        cache_hit: summary.cache_hits > before.0,
                        model_calls: summary.model_calls.saturating_sub(before.1),
                        repaired: summary.model_calls.saturating_sub(before.1) > 1,
                        input_tokens: summary.input_tokens.saturating_sub(before.2),
                        output_tokens: summary.output_tokens.saturating_sub(before.3),
                        elapsed_ms: scene_started.elapsed().as_millis() as u64,
                        error: scene_error,
                    },
                );
                if summary.input_tokens
                    > spindle_core::semantic_continuity::SEMANTIC_MAX_RUN_INPUT_TOKENS as u64
                {
                    summary.errors.push(
                        spindle_core::semantic_continuity::SemanticJudgeErrorV1::new(
                            spindle_core::semantic_continuity::SemanticErrorKind::BudgetExceeded,
                            "semantic run input-token ceiling reached",
                        ),
                    );
                    break;
                }
            }
            summary.elapsed_ms = started.elapsed().as_millis() as u64;
            coverage.finish();
            audit_coverage.push(coverage);
            semantic_summary = Some(summary);
            record_deep_stage(tracker, "semantic_continuity", &issues, &audit_coverage);
        }

        // Build per-validator scene groups from the final issue list so
        // semantic findings are rendered under the same headings as
        // deterministic findings.
        let report_sections = build_consistency_report_sections(&issues, &scenes);

        let summary = ConsistencySummary {
            error_count: issues
                .iter()
                .filter(|issue| issue.severity == "error")
                .count(),
            warning_count: issues
                .iter()
                .filter(|issue| issue.severity == "warning")
                .count(),
            info_count: issues
                .iter()
                .filter(|issue| issue.severity == "info")
                .count(),
        };

        for coverage in &mut audit_coverage {
            coverage.finish();
        }
        let format = input.format.unwrap_or(ContextFormat::Json);
        let markdown = if format == ContextFormat::Markdown {
            let budget = input
                .budget_tokens
                .unwrap_or(DEFAULT_CHECK_CONSISTENCY_BUDGET_TOKENS);
            let mut report = format_consistency_markdown(&issues, &report_sections, budget);
            if !audit_coverage.is_empty() {
                // Coverage is protected from prose-budget trimming, like hard findings.
                report.push_str("\n## Audit coverage\n");
                for coverage in &audit_coverage {
                    report.push_str(&format!("- {}: {} eligible; {} model-reviewed; {} heuristic-only; {} inconclusive; {} not model-reviewed. Next offset: {:?}.\n",
                        coverage.check_type, coverage.eligible, coverage.evaluated_ids.len(), coverage.heuristic_ids.len(), coverage.inconclusive_ids.len(), coverage.not_evaluated_ids.len(), coverage.next_offset));
                }
            }
            Some(report)
        } else {
            None
        };

        Ok(spindle_core::models::CheckConsistencyOutput {
            status: spindle_core::models::ConsistencyStatus::Complete,
            job_id: None,
            checks_completed: Vec::new(),
            checks_pending: Vec::new(),
            audit_coverage,
            issues,
            summary,
            report_sections,
            markdown,
            semantic_summary,
            semantic_scene_summaries,
        })
    }
}

/// Deep-tier checks this request will run, in execution order. Fast checks are
/// not listed: they are not the source of client silence.
fn planned_deep_stages(
    requested: &std::collections::BTreeSet<String>,
    semantic_mode: Option<spindle_core::semantic_continuity::SemanticMode>,
) -> Vec<String> {
    let mut stages = Vec::new();
    if should_run_check(requested, "temporal_coherence") {
        stages.push("temporal_coherence.deep".to_string());
    }
    if should_run_check(requested, "promise_payoff_detection") {
        stages.push("promise_payoff_detection".to_string());
    }
    if should_run_check(requested, "scene_purpose_fulfillment") {
        stages.push("scene_purpose_fulfillment".to_string());
    }
    if should_run_check(requested, "world_rule_compliance") {
        stages.push("world_rule_compliance.deep".to_string());
    }
    if should_run_check(requested, "secret_leak") {
        stages.push("secret_leak.deep".to_string());
    }
    if semantic_mode.is_some_and(|mode| !mode.is_off()) {
        stages.push("semantic_continuity".to_string());
    }
    stages
}

/// Record one deep-tier completion on the detached job, if this run is
/// detached. Inline fast runs pass `None` and pay nothing.
fn record_deep_stage(
    tracker: Option<&ConsistencyJobTracker>,
    stage: &str,
    issues: &[spindle_core::models::ConsistencyIssue],
    audit_coverage: &[spindle_core::models::AuditCoverage],
) {
    if let Some(tracker) = tracker {
        tracker.stage_complete(stage, issues, audit_coverage);
    }
}

/// An explicitly named spender and one native-unit account can establish
/// that a payment exceeds a ratified balance. Other buyers, denominations,
/// unresolved pronouns and possible intra-scene changes need review.
fn audit_native_unit_spend(
    scene: &crate::sqlite::records::Scene,
    accounts: &[&crate::sqlite::records::StoredQuantityState],
    denominations: &std::collections::BTreeSet<String>,
    resolver: &CharacterMentionResolver,
    issues: &mut Vec<spindle_core::models::ConsistencyIssue>,
) {
    use std::collections::{BTreeMap, BTreeSet};

    let position = (scene.book_number, scene.chapter_number, scene.scene_order);
    let opening: BTreeMap<_, _> = accounts
        .iter()
        .copied()
        .filter(|state| (state.book_number, state.chapter_number, state.scene_order) < position)
        .map(|state| ((state.subject_id.as_str(), state.measure.as_str()), state))
        .collect();
    let units: Vec<_> = opening
        .values()
        .filter_map(|state| state.state.unit.as_ref())
        .map(|unit| unit.to_ascii_lowercase())
        .filter(|unit| !denominations.contains(unit))
        .collect::<BTreeSet<_>>()
        .into_iter()
        .collect();
    let text = &scene.full_text;
    let mentions = spindle_core::models::extract_price_mentions(text, &units);
    if mentions.is_empty() {
        return;
    }
    let paragraph_breaks: Vec<_> = native_payment_paragraph_breaks(text).collect();
    let mut occurrences = BTreeMap::new();
    for mention in &mentions {
        *occurrences.entry(mention.unit.as_str()).or_insert(0) += 1;
    }
    for mention in &mentions {
        if !mention.amount.is_finite() || occurrences[mention.unit.as_str()] != 1 {
            continue;
        }
        // Price mentions preserve their whole unit token, including punctuation.
        // Start sentence analysis at the unit's end and keep the original evidence range.
        let amount_text = mention
            .matched
            .trim_end_matches(|character: char| !character.is_ascii_alphanumeric());
        let mut number_words = amount_text.split_whitespace();
        number_words.next_back(); // The final token is the unit.
        let paragraph = paragraph_breaks.partition_point(|boundary| boundary.end <= mention.start);
        let paragraph_end = paragraph_breaks
            .get(paragraph)
            .map_or(text.len(), |b| b.start);
        if mention.end > paragraph_end
            || number_words.any(|word| {
                word.trim_end_matches(['"', '”', '’', ')', ']', '}'])
                    .ends_with(['.', '!', '?', ';'])
            })
        {
            continue;
        }
        let paragraph_start = paragraph
            .checked_sub(1)
            .map_or(0, |index| paragraph_breaks[index].end);
        let amount_end = mention.start + amount_text.len();
        let (start, end) = price_sentence_bounds(
            &text[paragraph_start..paragraph_end],
            mention.start - paragraph_start,
            amount_end - paragraph_start,
        );
        let end = paragraph_start + end;
        let Some(start) = native_payment_narrative_start(
            &text[..mention.start],
            paragraph_start + start,
            &paragraph_breaks[..paragraph],
        ) else {
            continue;
        };
        let sentence = &text[start..end];
        let suffix = &text[amount_end..end];
        let (object, supplement) = suffix.split_once(',').unwrap_or((suffix, ""));
        let supplement = supplement.trim();
        let lower_supplement = supplement.to_ascii_lowercase();
        let fee = native_payment_fee_apposition(&lower_supplement);
        if text[end..paragraph_end]
            .trim_start_matches(['.', '!'])
            .starts_with('?')
            || sentence_has_dialogue(sentence)
            || fee == Some(NativePaymentFee::Imagined)
            || contains_any_marker(object, &["if", "unless"])
            || [
                "if ",
                "unless ",
                "only if ",
                "only unless ",
                "but only if ",
                "but only unless ",
            ]
            .iter()
            .any(|marker| lower_supplement.starts_with(marker))
        {
            continue;
        }
        let mention_offset = mention.start - start;
        // A terminal "before leaving" describes departure. Keep inspecting any
        // intervening balance language, but exclude the motion verb itself.
        let spend_sentence_end = suffix
            .trim_end()
            .rsplit_once(char::is_whitespace)
            .filter(|(before, word)| {
                word.eq_ignore_ascii_case("leaving")
                    && before
                        .split_whitespace()
                        .next_back()
                        .is_some_and(|word| word.eq_ignore_ascii_case("before"))
            })
            .map_or(sentence.len(), |(before, _)| {
                amount_end - start + before.len()
            });
        let tender = native_payment_tender(object);
        let balance_exemption = tender
            .clone()
            .or_else(|| native_payment_source_auxiliary(object))
            .map(|exempt| {
                let start = amount_end - start;
                start + exempt.start..start + exempt.end
            });
        let Some((verb_start, verb_end)) = spending_verb_for_mention(
            &sentence[..spend_sentence_end],
            mention_offset,
            balance_exemption,
        ) else {
            continue;
        };
        if matches!(
            &sentence[verb_start..verb_end].to_ascii_lowercase()[..],
            "cost" | "costs"
        ) {
            continue;
        }
        if !native_payment_amount_stays_in_clause(
            &sentence[verb_end..mention_offset],
            object,
            supplement,
            tender.is_some() || fee == Some(NativePaymentFee::Actual),
        ) {
            continue;
        }
        let Some((subject_id, payer, payer_start)) =
            native_payment_payer(&sentence[..verb_start], resolver)
        else {
            continue;
        };
        let mut matching = opening.values().filter(|state| {
            state.subject_id == subject_id
                && state
                    .state
                    .unit
                    .as_ref()
                    .is_some_and(|unit| unit.eq_ignore_ascii_case(&mention.unit))
        });
        let Some(state) = matching.next() else {
            continue;
        };
        let Some(amount) = state.state.amount else {
            continue;
        };
        if matching.next().is_some() || !amount.is_finite() || mention.amount <= amount {
            continue;
        }
        let evidence_start = start + payer_start;
        issues.push(spindle_core::models::ConsistencyIssue {
            severity: "warning".to_string(),
            check_type: "quantity_drift".to_string(),
            message: format!(
                "book {} chapter {} scene {}: {} spends {} {}, above their tracked {} of {} {}",
                scene.book_number,
                scene.chapter_number,
                scene.scene_order,
                payer,
                mention.amount,
                mention.unit,
                state.measure,
                amount,
                mention.unit,
            ),
            entity_ids: vec![scene.id.clone(), subject_id, state.id.clone()],
            suggested_action: Some("record the replenishment or correct the payment".to_string()),
            evidence: Some(spindle_core::semantic_continuity::SemanticEvidenceSpanV1 {
                scene_id: scene.id.clone(),
                scene_sha256: spindle_core::semantic_continuity::scene_sha256(&scene.full_text),
                start_byte: evidence_start,
                end_byte: mention.end,
                exact_quote: scene.full_text[evidence_start..mention.end].to_string(),
            }),
        });
    }
}

// Treat CRLF as one line ending. Other line endings are soft unless
// they enclose a blank line. U+2029 is an explicit paragraph separator.
fn native_payment_paragraph_breaks(
    text: &str,
) -> impl Iterator<Item = std::ops::Range<usize>> + '_ {
    static LINE_END: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\r\n|[\r\n\u{85}\u{2028}\u{2029}]")
            .expect("static payment line-ending pattern")
    });
    let mut previous = None::<std::ops::Range<usize>>;
    LINE_END.find_iter(text).filter_map(move |end| {
        if end.as_str() == "\u{2029}" {
            previous = None;
            return Some(end.range());
        }
        let last = previous.replace(end.range())?;
        text[last.end..end.start()]
            .trim()
            .is_empty()
            .then_some(last.start..end.end())
    })
}

fn native_payment_narrative_start(
    prefix: &str,
    mut start: usize,
    paragraph_breaks: &[std::ops::Range<usize>],
) -> Option<usize> {
    // Track quotes before the amount even when they open in an earlier sentence.
    let mut closing_quotes = Vec::new();
    let mut boundaries = paragraph_breaks.iter().peekable();
    let mut paragraph_start = 0;
    for (offset, mark) in prefix.match_indices(['"', '“', '”']) {
        while let Some(boundary) = boundaries.next_if(|boundary| boundary.end <= offset) {
            paragraph_start = boundary.end;
        }
        let expected_close = closing_quotes.last().copied();
        // Continued dialogue repeats its opener at a paragraph start and
        // reserves the corresponding closing mark for the final paragraph.
        let opens_continuation = matches!((mark, expected_close), ("“", Some("”")))
            || mark == "\""
                && expected_close == Some("\"")
                && prefix[offset + 1..].starts_with(|c: char| !c.is_whitespace());
        if opens_continuation
            && paragraph_start > 0
            && prefix[paragraph_start..offset].trim().is_empty()
        {
            continue;
        }
        match mark {
            mark if expected_close == Some(mark) => {
                closing_quotes.pop();
                // A closing delimiter directly after sentence punctuation belongs
                // to the preceding dialogue. Unicode ellipses count here when
                // the quote closes, without breaking prose inside open dialogue.
                if offset >= start
                    && (prefix[start..offset].trim().is_empty()
                        || closing_quotes.is_empty() && prefix[..offset].trim_end().ends_with('…'))
                {
                    start = offset + mark.len();
                }
            }
            "“" => closing_quotes.push("”"),
            "\"" if !native_payment_straight_mark_is_measurement(prefix, offset) => {
                closing_quotes.push("\"");
            }
            _ => {}
        }
    }
    closing_quotes.is_empty().then_some(start)
}

fn native_payment_straight_mark_is_measurement(prefix: &str, offset: usize) -> bool {
    let before = &prefix[..offset];
    // Keep the attached-mark guard. A spaced mark can also follow a
    // measurement when its next character is punctuation, as in 12 ".
    before.ends_with(char::is_alphanumeric)
        || before
            .trim_end_matches([' ', '\t', '\u{a0}', '\u{202f}'])
            .ends_with(|c: char| c.is_ascii_digit())
            && prefix[offset + 1..].starts_with(['.', ',', ';', ':', '!', '?', ')', ']', '}'])
}

fn native_payment_tender(after_amount: &str) -> Option<std::ops::Range<usize>> {
    static TENDER: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)^\s*(?:(?:paid|handed\s+over)\s+)?in\s+(?:cash|(?:loose\s+)?change)(?:\s|$)",
        )
        .expect("static payment tender pattern")
    });
    TENDER.find(after_amount).map(|matched| matched.range())
}

#[derive(PartialEq, Eq)]
enum NativePaymentFee {
    Actual,
    Imagined,
}

fn native_payment_fee_apposition(supplement: &str) -> Option<NativePaymentFee> {
    let (label, source) = supplement
        .split_once(',')
        .map_or((supplement, None), |(label, source)| (label, Some(source)));
    let words: Vec<_> = label.split_whitespace().collect();
    let ["as", nominal @ ..] = words.as_slice() else {
        return None;
    };
    let mut phrases = nominal.splitn(2, |word| *word == "for");
    let charge = phrases.next().unwrap_or_default();
    if !matches!(
        charge.last(),
        Some(&("charge" | "fee" | "payment" | "price"))
    ) || words != ["as", "payment"] && !native_payment_coordinated_nominal(charge, false)
    {
        return None;
    }
    // An explicitly imagined charge can exclude a payment. An uncertain
    // label can still accompany a real disbursement, as can a fee for a
    // simulated service.
    if native_payment_nonactual_apposition(charge) {
        return charge
            .iter()
            .any(|word| native_payment_imagined_modifier(word))
            .then_some(NativePaymentFee::Imagined);
    }
    // A detached financial source can follow the fee label. Keep the
    // label's grammar separate from that second supplement.
    if let Some(source) = source {
        if source.contains(',') {
            return None;
        }
        let source: Vec<_> = source.split_whitespace().collect();
        let ["from", funds @ ..] = source.as_slice() else {
            return None;
        };
        if !native_payment_monetary_source(funds) || native_payment_has_physical_route(funds) {
            return None;
        }
    }
    phrases
        .next()
        .is_none_or(|service| native_payment_coordinated_nominal(service, true))
        .then_some(NativePaymentFee::Actual)
}

fn native_payment_amount_stays_in_clause(
    before_amount: &str,
    after_amount: &str,
    supplement: &str,
    has_explicit_fee: bool,
) -> bool {
    // A nominal apposition can describe a recipient. A separate assertion
    // or an amount inside an annotation cannot supply the payment's price.
    let mut outside = String::with_capacity(before_amount.len());
    let mut annotation = None;
    for (index, character) in before_amount.char_indices() {
        match character {
            '(' if annotation.is_none() => {
                annotation = Some(index + 1);
                outside.push(' ');
            }
            '(' => return false,
            ')' => {
                let Some(start) = annotation.take() else {
                    return false;
                };
                let text = before_amount[start..index].to_ascii_lowercase();
                let words: Vec<_> = text.split_whitespace().collect();
                if native_payment_nonactual_apposition(&words)
                    || !native_payment_coordinated_nominal(&words, false)
                {
                    return false;
                }
            }
            _ if annotation.is_none() => outside.push(character),
            _ => {}
        }
    }
    if annotation.is_some()
        || outside.contains([',', ':', '—', '–'])
        || contains_any_marker(
            &outside,
            &[
                "after", "because", "before", "but", "if", "so", "then", "unless", "when", "where",
                "which", "while", "who", "whom", "whose", "yet",
            ],
        )
    {
        return false;
    }

    let lower = outside.to_ascii_lowercase();
    let mut words: Vec<_> = lower.split_whitespace().collect();
    let has_price_link = words.last() == Some(&"for");
    if native_payment_purpose_owns_amount(&words, after_amount, supplement, has_explicit_fee) {
        return false;
    }
    let original_next = outside.split_whitespace().skip(1).map(Some);
    for (index, (&word, original_next)) in words.iter().zip(original_next.chain([None])).enumerate()
    {
        let next = words.get(index + 1).copied();
        let has_subject = index > 0 && !payment_determiner(words[index - 1]);
        if native_payment_modal_predicate(word, next, has_subject) {
            return false;
        }
        // A marked recipient or a bare locative can attach to the transaction.
        if word == "to"
            && !next
                .zip(original_next)
                .is_some_and(|(word, original)| native_payment_nominal_after_to(word, original))
        {
            return false;
        }
    }

    if !words
        .iter()
        .any(|word| matches!(*word, "and" | "or" | "nor"))
    {
        return true;
    }
    if has_price_link {
        words.pop();
    }
    let mut objects = words.split(|word| matches!(*word, "and" | "or" | "nor"));
    objects.next();
    objects.all(|object| native_payment_coordinated_nominal(object, has_price_link))
}

fn native_payment_purpose_owns_amount(
    words: &[&str],
    after_amount: &str,
    supplement: &str,
    has_explicit_fee: bool,
) -> bool {
    // Skip manner adverbs before identifying the competing action.
    let Some((link, predicate, description)) =
        words.iter().enumerate().find_map(|(index, &word)| {
            if word != "for" {
                return None;
            }
            let purpose = &words[index + 1..];
            let action_start = purpose.iter().position(|word| !word.ends_with("ly"))?;
            let predicate = purpose[action_start];
            (predicate.ends_with("ing") && super::validators::is_finite_action_verb(predicate))
                .then_some((index, action_start, purpose))
        })
    else {
        return false;
    };
    let action = description[predicate];
    let (object, marked_price) = match &description[predicate + 1..] {
        [object @ .., "exactly" | "precisely"] | [object @ .., "a", "flat"] => (object, true),
        object => (object, false),
    };
    let after = after_amount.to_ascii_lowercase();
    let after: Vec<_> = after.split_whitespace().collect();
    let first = after.first().copied();
    let fee_activity = matches!(action, "docking" | "mooring" | "parking" | "shipping");

    let complete_object = |object: &[&str]| {
        !object.iter().any(|word| payment_setting_preposition(word))
            && native_payment_coordinated_nominal(object, true)
    };
    if let [service_object @ .., "for"] = object {
        // Exchange actions take their own consideration, and search actions
        // take a target even when the place searched is already specified.
        // Prior reservation can also describe a target of an inspection.
        let exchanges = matches!(
            action,
            "bartering" | "exchanging" | "selling" | "swapping" | "trading"
        );
        let seeks_target = matches!(
            action,
            "checking" | "hunting" | "looking" | "searching" | "watching"
        ) || matches!(action, "examining" | "inspecting" | "scouring")
            && matches!(after.as_slice(), ["that" | "which", description @ ..]
                if matches!(native_payment_funds_clause_head(description),
                    Some((_, NativePaymentFunds::Reserved))));
        // A location attached to the amount can identify the target the
        // service acts on. Financial provenance and an explicit fee can
        // independently identify the money used as payment.
        return exchanges
            || !has_explicit_fee && (seeks_target || native_payment_located_amount(&after))
            || if service_object.is_empty() {
                !fee_activity
            } else {
                !complete_object(service_object)
            };
    }
    // A determiner with only a quantity modifier still needs the unit as
    // its head. A complete service object leaves a separate amount position.
    if let Some(head) = object.last() {
        let incomplete_quantity = match object {
            ["all" | "only"] => true,
            [determiner, "final" | "first" | "last" | "next" | "only"] => {
                payment_determiner(determiner)
            }
            _ => false,
        };
        return incomplete_quantity
            || matches!(*head, "out" | "up" | "off" | "back" | "down" | "away")
            || head.ends_with("ly")
            || !complete_object(object);
    }

    // A bare fee activity can have a separate price. A monetary source
    // qualifies that price, while a route or container describes a payload.
    let has_monetary_source = first == Some("from")
        && native_payment_monetary_source(&after[1..])
        && !native_payment_has_physical_route(&after);
    let physical_object = matches!(first, Some("to" | "into" | "onto"))
        || first == Some("from") && !has_monetary_source
        || first == Some("in") && !has_explicit_fee
        || native_payment_route_after_temporal_supplement(supplement);
    link != 0
        || predicate != 0
        || !fee_activity
        || physical_object
        || !(marked_price || has_explicit_fee || has_monetary_source)
}

fn native_payment_route_after_temporal_supplement(supplement: &str) -> bool {
    // A comma that closes an intervening time adjunct puts a following
    // destination back in the shipping clause. A destination inside the
    // adjunct can still belong to that clause's own mover.
    let Some((adjunct, route)) = supplement.split_once(',') else {
        return false;
    };
    let mut time = adjunct.split_whitespace();
    if !time
        .next()
        .is_some_and(|word| native_payment_time_link(&word.to_ascii_lowercase()))
        || time.next().is_none()
    {
        return false;
    }
    let mut route = route.split_whitespace();
    match (
        route.next().map(str::to_ascii_lowercase).as_deref(),
        route.next(),
    ) {
        (Some("into" | "onto"), Some(_)) => true,
        (Some("to"), Some(next)) => {
            native_payment_nominal_after_to(&next.to_ascii_lowercase(), next)
        }
        _ => false,
    }
}

fn native_payment_nominal_after_to(word: &str, original: &str) -> bool {
    payment_determiner(word)
        || matches!(word, "home" | "town" | "downtown" | "uptown")
        || original.starts_with(char::is_uppercase)
}

fn native_payment_time_link(word: &str) -> bool {
    matches!(word, "before" | "after" | "when" | "while")
}

fn native_payment_location_link(word: &str) -> bool {
    matches!(word, "behind" | "below" | "beneath" | "inside" | "under")
}

fn native_payment_monetary_source(words: &[&str]) -> bool {
    let head = words
        .iter()
        .copied()
        .take_while(|word| {
            !payment_setting_preposition(word)
                && !native_payment_time_link(word)
                && !native_payment_location_link(word)
        })
        .last();
    matches!(
        head,
        Some("purse" | "wages" | "earnings" | "funds" | "savings" | "account")
    )
}

fn native_payment_located_amount(words: &[&str]) -> bool {
    let [modifier, description @ ..] = words else {
        return false;
    };
    let relative = matches!(*modifier, "that" | "which");
    let describes_amount = relative
        || matches!(*modifier, "hidden" | "stolen")
        || modifier.ends_with("ed") && super::validators::is_finite_action_verb(modifier);
    if !describes_amount
        || !description
            .iter()
            .any(|word| native_payment_location_link(word))
    {
        return false;
    }
    if relative && native_payment_funds_clause_head(description).is_some() {
        // A location can describe where the subject drew or reserved
        // the fee instead of identifying what the service acts on.
        return false;
    }
    !description
        .iter()
        .enumerate()
        .any(|(index, word)| match (*word, &description[index + 1..]) {
            ("from", source) | ("out", ["of", source @ ..]) => {
                native_payment_monetary_source(source)
            }
            _ => false,
        })
}

enum NativePaymentFunds {
    Acquired,
    Reserved,
}

fn native_payment_funds_clause_head(description: &[&str]) -> Option<(usize, NativePaymentFunds)> {
    let predicate = native_payment_explicit_clause_head(description)?;
    let (action, tail) = native_payment_lexical_action(&description[predicate..])?;
    if (matches!(action, "took" | "taken" | "withdrew" | "drew")
        || native_payment_stem_in(action, &["draw", "take", "transfer", "withdraw"]))
        && matches!(tail, ["from", _, ..] | ["out", "of", _, ..])
    {
        return Some((predicate, NativePaymentFunds::Acquired));
    }
    let reservation = match (action, tail) {
        ("set", ["aside", rest @ ..]) => rest,
        (action, tail) if native_payment_stem_in(action, &["reserve"]) => tail,
        _ => return None,
    };
    let reserved = match reservation {
        [] | ["for" | "from", ..] => true,
        ["to", infinitive, _, ..] => {
            super::validators::ACTION_STEMS.contains(infinitive)
                || matches!(*infinitive, "cover" | "fund" | "settle")
        }
        [word, ..] => native_payment_location_link(word),
    };
    reserved.then_some((predicate, NativePaymentFunds::Reserved))
}

fn native_payment_source_auxiliary(object: &str) -> Option<std::ops::Range<usize>> {
    static WORD: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(r"\S+").expect("static payment word pattern")
    });
    if !object
        .split_whitespace()
        .next()
        .is_some_and(|word| word.eq_ignore_ascii_case("that") || word.eq_ignore_ascii_case("which"))
    {
        return None;
    }
    let lower = object.to_ascii_lowercase();
    let description: Vec<_> = lower.split_whitespace().skip(1).collect();
    let (predicate, _) = native_payment_funds_clause_head(&description)?;
    if !matches!(description[predicate], "had" | "has") {
        return None;
    }
    // Only this auxiliary is proven to participate in acquiring or reserving the fee.
    WORD.find_iter(object)
        .nth(predicate + 1)
        .map(|word| word.range())
}

fn native_payment_has_physical_route(words: &[&str]) -> bool {
    words.iter().enumerate().any(|(index, &word)| {
        // “To” can introduce the reason for paying. “Into” and “onto”
        // introduce destinations without that ambiguity.
        if !matches!(word, "to" | "into" | "onto")
            || word == "to"
                && words
                    .get(index + 1)
                    .is_some_and(|word| super::validators::ACTION_STEMS.contains(word))
        {
            return false;
        }
        let Some(time_start) = words[..index]
            .iter()
            .rposition(|word| native_payment_time_link(word))
        else {
            return true;
        };
        let timed = &words[time_start + 1..index];
        let clause_has_destination =
            if let Some(predicate) = native_payment_explicit_clause_head(timed) {
                native_payment_lexical_action(&timed[predicate..])
                    .is_some_and(|(action, local)| native_payment_motion_owns_route(action, local))
            } else {
                // A gerund without its own subject needs movement evidence.
                timed
                    .iter()
                    .copied()
                    .find(|word| !native_payment_clause_adverb(word))
                    .is_some_and(|word| word.ends_with("ing") && native_payment_motion_action(word))
            };
        !clause_has_destination
    })
}

fn native_payment_clause_adverb(word: &str) -> bool {
    word.ends_with("ly")
        || matches!(
            word,
            "always"
                | "earlier"
                | "ever"
                | "later"
                | "never"
                | "often"
                | "sometimes"
                | "still"
                | "then"
        )
}

fn native_payment_clause_auxiliary(word: &str) -> bool {
    matches!(
        word,
        "am" | "are"
            | "be"
            | "been"
            | "being"
            | "can"
            | "could"
            | "did"
            | "do"
            | "does"
            | "had"
            | "has"
            | "have"
            | "is"
            | "may"
            | "might"
            | "must"
            | "shall"
            | "should"
            | "was"
            | "were"
            | "will"
            | "would"
    )
}

fn native_payment_finite_predicate(word: &str) -> bool {
    native_payment_clause_auxiliary(word)
        || super::validators::is_finite_action_verb(word)
        || word == "withdrew"
}

fn native_payment_clause_predicate(word: &str) -> bool {
    !word.ends_with("ing")
        && (native_payment_finite_predicate(word)
            || super::validators::ACTION_STEMS.contains(&word))
}

fn native_payment_calendar_adjunct_at(words: &[&str], index: usize) -> bool {
    index > 0
        && matches!(words[index - 1], "earlier" | "later")
        && native_payment_calendar_phrase(&words[index..])
}

fn native_payment_calendar_phrase(words: &[&str]) -> bool {
    matches!(
        words,
        [
            "this" | "that" | "last" | "next",
            "morning" | "afternoon" | "evening" | "night" | "day" | "week" | "month" | "year",
            ..
        ]
    )
}

fn native_payment_fronted_preposition(word: &str) -> bool {
    payment_setting_preposition(word) || matches!(word, "after" | "before" | "during")
}

fn native_payment_fronted_subject_start(word: &str) -> bool {
    payment_determiner(word) || matches!(word, "he" | "i" | "it" | "she" | "they" | "we" | "you")
}

fn native_payment_fronted_subject(words: &[&str], mut start: usize) -> Option<usize> {
    loop {
        if native_payment_calendar_phrase(&words[start..]) {
            start += 2 + words[start + 2..]
                .iter()
                .position(|word| !native_payment_clause_adverb(word))?;
        } else if native_payment_fronted_preposition(words.get(start)?) {
            // A fronted prepositional phrase needs a nominal head before
            // another phrase or a separately identified subject can begin.
            let nominal_start = start + 1;
            start = (nominal_start + 1..words.len())
                .take_while(|&index| !native_payment_clause_predicate(words[index]))
                .find(|&index| {
                    let next = words[index];
                    (native_payment_fronted_preposition(next)
                        || native_payment_fronted_subject_start(next)
                        || native_payment_calendar_phrase(&words[index..]))
                        && native_payment_adjunct_nominal(&words[nominal_start..index])
                })?;
        } else {
            return native_payment_fronted_subject_start(words[start]).then_some(start);
        }
    }
}

fn native_payment_adjunct_nominal(words: &[&str]) -> bool {
    let modifiers = words
        .iter()
        .take_while(|word| {
            native_payment_clause_adverb(word)
                || matches!(**word, "all" | "both" | "each" | "even" | "just" | "only")
        })
        .count();
    native_payment_coordinated_nominal(&words[modifiers..], true)
}

fn native_payment_explicit_clause_head(words: &[&str]) -> Option<usize> {
    let mut subject = words
        .iter()
        .position(|word| !native_payment_clause_adverb(word))?;
    if native_payment_calendar_adjunct_at(words, subject)
        || native_payment_fronted_preposition(words[subject])
    {
        subject = native_payment_fronted_subject(words, subject)?;
    }
    if native_payment_finite_predicate(words[subject]) {
        return None;
    }
    // Let a prepositional modifier supply another nominal within the
    // subject. A relative or an incomplete modifier ends the search.
    let mut nominal_start = subject;
    for (index, &word) in words.iter().enumerate().skip(subject + 1) {
        if matches!(word, "that" | "which" | "who") {
            break;
        }
        let preposition = payment_setting_preposition(word);
        let predicate = native_payment_clause_predicate(word);
        if !preposition && !predicate {
            continue;
        }
        let has_nominal_head = native_payment_subject_nominal(&words[nominal_start..index]);
        if preposition {
            if !has_nominal_head {
                break;
            }
            nominal_start = index + 1;
        } else if has_nominal_head {
            return Some(index);
        }
    }
    None
}

fn native_payment_subject_nominal(words: &[&str]) -> bool {
    if let [first, nominal @ ..] = words
        && payment_determiner(first)
    {
        // In a subject position, an article or possessive supports noun
        // readings and participial modifiers even when a word resembles a verb.
        return !nominal.is_empty()
            && nominal
                .iter()
                .all(|word| word.starts_with(char::is_alphabetic));
    }
    native_payment_coordinated_nominal(words, true)
}

fn native_payment_lexical_action<'a>(words: &'a [&'a str]) -> Option<(&'a str, &'a [&'a str])> {
    let index = words.iter().position(|word| {
        !native_payment_clause_auxiliary(word) && !native_payment_clause_adverb(word)
    })?;
    Some((words[index], &words[index + 1..]))
}

fn native_payment_stem_in(word: &str, stems: &[&str]) -> bool {
    stems.iter().any(|stem| {
        matches!(
            word.strip_prefix(stem),
            Some("" | "s" | "es" | "d" | "ed" | "ing")
        ) || stem
            .strip_suffix('e')
            .is_some_and(|base| word.strip_prefix(base) == Some("ing"))
            || stem
                .strip_suffix('y')
                .is_some_and(|base| matches!(word.strip_prefix(base), Some("ied" | "ies")))
            || word
                .strip_prefix(stem)
                .zip(stem.chars().next_back())
                .is_some_and(|(suffix, last)| {
                    matches!(suffix.strip_prefix(last), Some("ed" | "ing"))
                })
    })
}

fn native_payment_motion_action(word: &str) -> bool {
    matches!(
        word,
        "brought"
            | "came"
            | "drove"
            | "flew"
            | "gone"
            | "led"
            | "left"
            | "ran"
            | "rode"
            | "ridden"
            | "swam"
            | "swum"
            | "went"
    ) || native_payment_stem_in(
        word,
        &[
            "bring", "carry", "climb", "come", "drive", "escort", "fly", "go", "head", "jump",
            "lead", "leave", "move", "return", "ride", "run", "rush", "sail", "scramble", "step",
            "swim", "travel", "walk",
        ],
    )
}

fn native_payment_motion_owns_route(action: &str, local: &[&str]) -> bool {
    let directed = native_payment_motion_action(action)
        || local.first() == Some(&"back") && native_payment_stem_in(action, &["circle", "turn"]);
    if !directed {
        return false;
    }
    // Keep the destination with its local predicate through a particle, a
    // direct object or a means of travel. A new event or a detached clause
    // cannot inherit the motion merely because it precedes the destination.
    let particles = local
        .iter()
        .take_while(|word| {
            native_payment_clause_adverb(word) || matches!(**word, "back" | "out" | "up" | "down")
        })
        .count();
    let complements = &local[particles..];
    let mut phrases = complements.split(|word| matches!(*word, "by" | "in" | "on" | "with"));
    let object = phrases.next().unwrap_or_default();
    // A determiner binds the leading participle to the object. The
    // remaining noun phrase must still be complete on its own.
    let object = match object {
        [determiner, participle, nominal @ ..]
            if payment_determiner(determiner)
                && participle.ends_with("ed")
                && nominal
                    .first()
                    .is_some_and(|word| !payment_determiner(word)) =>
        {
            nominal
        }
        _ => object,
    };
    (object.is_empty() || native_payment_coordinated_nominal(object, true))
        && phrases.all(|modifier| native_payment_coordinated_nominal(modifier, true))
        && !local.iter().any(|word| word.contains([',', ';', '–', '—']))
}
fn native_payment_modal_predicate(word: &str, next: Option<&str>, has_subject: bool) -> bool {
    let Some(next) = next else {
        return false;
    };
    if payment_determiner(next) || payment_setting_preposition(next) {
        return false;
    }
    let contracted = word
        .rsplit_once(['\'', '’'])
        .is_some_and(|(subject, suffix)| !subject.is_empty() && matches!(suffix, "ll" | "d"));
    let auxiliary = match word {
        "could" | "might" | "must" | "shall" | "should" | "would" => true,
        // These forms can also be nouns. Another finite verb then owns the
        // predicate position, unless it can be the modal's bare infinitive.
        "can" | "may" | "will" => {
            super::validators::ACTION_STEMS.contains(&next)
                || (!super::validators::is_finite_action_verb(next)
                    && !matches!(next, "am" | "are" | "is" | "was" | "were"))
        }
        _ => false,
    };
    contracted || has_subject && auxiliary
}

fn native_payment_nonactual_apposition(words: &[&str]) -> bool {
    let Some((head, modifiers)) = words
        .split(|word| payment_setting_preposition(word))
        .next()
        .and_then(|phrase| phrase.split_last())
    else {
        return false;
    };
    matches!(
        *head,
        "payment" | "purchase" | "transaction" | "sale" | "exchange" | "charge" | "fee" | "price"
    ) && modifiers.iter().any(|word| {
        native_payment_imagined_modifier(word)
            || matches!(
                *word,
                "alleged" | "allegedly" | "putative" | "supposed" | "supposedly"
            )
    })
}

fn native_payment_imagined_modifier(word: &str) -> bool {
    matches!(
        word,
        "fictional"
            | "hypothetical"
            | "hypothetically"
            | "imaginary"
            | "imagined"
            | "make-believe"
            | "mock"
            | "pretend"
    )
}

fn payment_determiner(word: &str) -> bool {
    matches!(
        word,
        "a" | "an"
            | "the"
            | "my"
            | "your"
            | "his"
            | "her"
            | "its"
            | "our"
            | "their"
            | "this"
            | "that"
            | "these"
            | "those"
    )
}

fn native_payment_coordinated_nominal(object: &[&str], has_price_link: bool) -> bool {
    let has_determiner = object.first().is_some_and(|word| payment_determiner(word));
    let content = if has_determiner { &object[1..] } else { object };
    let Some((head, modifiers)) = content.split_last() else {
        return false;
    };
    if !(has_determiner || has_price_link)
        || super::validators::is_finite_action_verb(head)
        || !head.starts_with(char::is_alphabetic)
    {
        return false;
    }
    modifiers.iter().enumerate().all(|(index, word)| {
        if !super::validators::is_finite_action_verb(word) {
            return true;
        }
        // A leading participle can modify a nominal head. A finite action
        // after a head, or an action from a known stem, is a different clause.
        index == 0
            && word.ends_with("ed")
            && !["ed", "d"].iter().any(|suffix| {
                word.strip_suffix(suffix)
                    .is_some_and(|stem| super::validators::ACTION_STEMS.contains(&stem))
            })
    })
}

fn native_payment_payer<'a>(
    prefix: &'a str,
    resolver: &CharacterMentionResolver,
) -> Option<(String, &'a str, usize)> {
    let exact_payer = |candidate: &'a str| {
        let trimmed = candidate.trim_start();
        let payer = trimmed.trim_end();
        let id = resolver.single_mentioned_character(payer)?;
        // Either candidate is a suffix of the prefix, so its remaining length
        // determines the payer's byte offset.
        let payer_start = prefix.len() - trimmed.len();
        resolver
            .aliases_for(&id)
            .iter()
            .any(|alias| alias.eq_ignore_ascii_case(payer))
            .then_some((id, payer, payer_start))
    };
    if let Some(direct) = exact_payer(prefix) {
        return Some(direct);
    }

    // A comma can separate a time or place setting from the payment clause.
    // Require the clause's entire subject to be the known name as before.
    let (context, subject) = prefix.split_once(',')?;
    let (opener, setting) = context.trim().split_once(char::is_whitespace)?;
    let opener = opener.to_ascii_lowercase();
    let has_setting = match opener.as_str() {
        "in" => {
            let lower = setting.to_ascii_lowercase();
            let words: Vec<_> = lower.split_whitespace().collect();
            match words.as_slice() {
                ["the", "morning" | "afternoon" | "evening" | "night"] => true,
                ["exchange", "for", consideration @ ..] => {
                    native_payment_fronted_nominal(consideration, true)
                }
                _ => false,
            }
        }
        "on" => matches!(
            setting.trim().to_ascii_lowercase().as_str(),
            "monday" | "tuesday" | "wednesday" | "thursday" | "friday" | "saturday" | "sunday"
        ),
        "as" | "when" | "while" => native_payment_temporal_clause(&opener, setting),
        "after" | "around" | "at" | "before" | "during" | "near" | "outside" | "upon" => {
            native_payment_setting_phrase(setting)
        }
        opener
            if native_payment_location_link(opener)
                || matches!(opener, "across" | "alongside" | "for") =>
        {
            let lower = setting.to_ascii_lowercase();
            let words: Vec<_> = lower.split_whitespace().collect();
            native_payment_fronted_nominal(&words, opener == "for")
        }
        _ => false,
    };
    has_setting.then(|| exact_payer(subject)).flatten()
}

fn native_payment_fronted_nominal(words: &[&str], consideration: bool) -> bool {
    let Some((first, rest)) = words.split_first() else {
        return false;
    };
    let quantified = consideration && parse_elapsed_number(&[*first]).is_some();
    if !payment_determiner(first) && !quantified
        || consideration && words.starts_with(&["the", "sake", "of"])
    {
        return false;
    }
    let nominal = if quantified { rest } else { words };
    let mut phrases = nominal.split(|word| *word == "of");
    let valid = |phrase: &[&str]| {
        // A determiner can establish a place noun that ends in -ing.
        let determined_ing_noun = matches!(
            phrase,
            [determiner, modifiers @ .., head]
                if payment_determiner(determiner) && head.ends_with("ing")
                    && !modifiers.iter().any(|word| native_payment_clause_predicate(word))
        );
        native_payment_actual_setting(phrase)
            && (native_payment_coordinated_nominal(phrase, true) || determined_ing_noun)
            && !matches!(
                phrase.last().copied(),
                Some("apparently" | "maybe" | "perhaps" | "possibly" | "presumably" | "probably")
            )
            && !phrase.iter().any(|word| {
                payment_setting_preposition(word)
                    || NON_AFFIRMATIVE_MARKERS.contains(word)
                    || native_payment_imagined_modifier(word)
            })
    };
    phrases.all(valid)
}
fn native_payment_setting_phrase(setting: &str) -> bool {
    let lower = setting.to_ascii_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    !words.is_empty()
        && words
            .split(|word| payment_setting_preposition(word))
            .all(native_payment_actual_setting)
}

fn native_payment_setting_nominal<'a>(phrase: &'a [&'a str]) -> &'a [&'a str] {
    // A final time adjunct does not change the head of the setting.
    match phrase {
        [
            nominal @ ..,
            "this" | "that" | "last" | "next",
            "morning" | "afternoon" | "evening" | "night" | "day",
        ]
        | [
            nominal @ ..,
            "earlier" | "later" | "today" | "tomorrow" | "tonight" | "yesterday",
        ] => nominal,
        nominal => nominal,
    }
}

fn native_payment_actual_setting(phrase: &[&str]) -> bool {
    let nominal = native_payment_setting_nominal(phrase);
    nominal.split_last().is_none_or(|(head, modifiers)| {
        !matches!(head.strip_suffix('s').unwrap_or(head), "dream" | "dreamed")
            && !native_payment_documentary_setting(head)
            && !native_payment_report_predicate(head)
            && !modifiers
                .iter()
                .any(|word| native_payment_imagined_modifier(word))
    })
}

fn native_payment_documentary_setting(head: &str) -> bool {
    native_payment_narrative_document(head)
        || matches!(
            head.strip_suffix('s').unwrap_or(head),
            "account" | "report" | "rumor" | "rumour" | "statement" | "theory" | "version"
        )
}

fn native_payment_narrative_document(head: &str) -> bool {
    matches!(
        head,
        "manuscript" | "manuscripts" | "novel" | "novels" | "story" | "stories"
    )
}

fn payment_setting_preposition(word: &str) -> bool {
    matches!(
        word,
        "about"
            | "at"
            | "by"
            | "for"
            | "from"
            | "in"
            | "inside"
            | "near"
            | "of"
            | "on"
            | "outside"
            | "to"
            | "under"
            | "with"
    )
}

fn native_payment_temporal_clause(opener: &str, setting: &str) -> bool {
    let setting = setting.trim_start();
    let original_words: Vec<_> = setting.split_whitespace().collect();
    let lower = setting.to_ascii_lowercase();
    let words: Vec<_> = lower.split_whitespace().collect();
    let has_explicit_subject_form = setting.starts_with(char::is_uppercase)
        || words.first().is_some_and(|word| payment_determiner(word));
    let mut subject = None;
    let mut subject_modifier = false;
    let mut needs_nominal_head = false;
    for (index, &word) in words.iter().enumerate() {
        let complement = &words[index + 1..];
        let next = complement.first().copied();
        if word == "as" || native_payment_imagined_modifier(word) {
            return false;
        }
        if payment_setting_preposition(word) {
            // A prepositional phrase can modify an established subject. A
            // bare frame such as "as written on ..." supplies no subject.
            if subject.is_none() || !has_explicit_subject_form {
                return false;
            }
            subject_modifier = true;
            needs_nominal_head = true;
            continue;
        }
        let is_action = super::validators::is_finite_action_verb(word);
        if let Some(subject) = subject.filter(|_| !needs_nominal_head) {
            if native_payment_modal_predicate(word, next, true) {
                return false;
            }
            let copular = matches!(word, "am" | "are" | "is" | "was" | "were");
            let reporting = native_payment_report_predicate(word);
            let nominal_before_predicate = reporting
                && !word.ends_with("ed")
                && next.is_some_and(|next| {
                    matches!(next, "am" | "are" | "is" | "was" | "were")
                        || super::validators::is_finite_action_verb(next)
                });
            let stationary = word == "lay"
                || matches!(word, "had" | "has" | "have")
                    && complement
                        .iter()
                        .find(|word| !native_payment_clause_adverb(word) && **word != "long")
                        .is_some_and(|word| *word == "lain");
            if copular
                || stationary
                || (is_action || reporting) && !word.ends_with("ing") && !nominal_before_predicate
            {
                if !native_payment_temporal_setting_is_actual(
                    &words[..index],
                    &original_words[..index],
                    None,
                ) || !native_payment_temporal_setting_is_actual(
                    complement,
                    &original_words[index + 1..],
                    (!copular).then_some(word),
                ) {
                    return false;
                }
                if copular {
                    return native_payment_setting_complement(complement.iter().copied());
                }
                return !reporting
                    || native_payment_report_has_own_complement(opener, subject, word, complement);
            }
        }
        if !is_action && !payment_determiner(word) && !word.ends_with("ly") {
            if !subject_modifier {
                subject = Some(word);
            }
            needs_nominal_head = false;
        }
    }
    false
}

fn native_payment_temporal_setting_is_actual(
    words: &[&str],
    original_words: &[&str],
    predicate: Option<&str>,
) -> bool {
    words.iter().enumerate().all(|(index, &word)| {
        if !matches!(word, "in" | "inside") {
            return true;
        }
        let phrase = words[index + 1..]
            .split(|word| payment_setting_preposition(word))
            .next()
            .unwrap_or_default();
        let original_phrase = &original_words[index + 1..index + 1 + phrase.len()];
        let nominal = native_payment_document_nominal(phrase, original_phrase);
        if let Some(predicate) = predicate
            && let Some((head, modifiers)) = nominal.split_last()
        {
            // Editing or reading a document can give its object a
            // document locative. A physical or speech action inside the
            // same document can instead describe its represented events.
            if native_payment_documentary_setting(head)
                && !modifiers.iter().any(|word| {
                    native_payment_imagined_modifier(word)
                        && !(*word == "fictional" && native_payment_narrative_document(head))
                })
                && native_payment_document_work(predicate, head, &words[..index])
            {
                return true;
            }
            // Clothing describes the actors' attire, even when it depicts
            // a fictional role. The event itself can still be actual.
            if matches!(
                modifiers.first(),
                Some(&("his" | "her" | "their" | "my" | "our" | "your"))
            ) && matches!(
                *head,
                "costume" | "costumes" | "uniform" | "uniforms" | "clothes"
            ) {
                return true;
            }
        }
        native_payment_actual_setting(nominal)
    })
}

fn native_payment_document_nominal<'a>(phrase: &'a [&'a str], original: &[&str]) -> &'a [&'a str] {
    let nominal = native_payment_setting_nominal(phrase);
    // A relative with its own subject and predicate modifies the document.
    // It does not replace the nominal head that the edit acts on.
    nominal
        .iter()
        .enumerate()
        .find_map(|(index, word)| {
            if !native_payment_documentary_setting(word) {
                return None;
            }
            let relative = match &nominal[index + 1..] {
                ["that" | "which", rest @ ..] => rest,
                [subject, ..]
                    if native_payment_fronted_subject_start(subject)
                        || original[index + 1].starts_with(char::is_uppercase) =>
                {
                    &nominal[index + 1..]
                }
                _ => return None,
            };
            native_payment_explicit_clause_head(relative).map(|_| &nominal[..index + 1])
        })
        .unwrap_or(nominal)
}

fn native_payment_document_work(predicate: &str, document: &str, object: &[&str]) -> bool {
    let (textual_work, edits_or_reads, object) = match object {
        ["for", object @ ..] => (
            false,
            native_payment_stem_in(predicate, &["look", "search"]),
            object,
        ),
        object => {
            let textual_work = predicate == "wrote"
                || native_payment_stem_in(
                    predicate,
                    &["edit", "read", "redact", "revise", "sign", "write"],
                );
            let edits_or_reads = textual_work
                || native_payment_stem_in(
                    predicate,
                    &[
                        "change", "copy", "correct", "delete", "erase", "remove", "replace",
                    ],
                );
            (textual_work, edits_or_reads, object)
        }
    };
    let [determiner, modifiers @ .., head] = object else {
        return false;
    };
    if !edits_or_reads
        || !payment_determiner(determiner)
        || object.iter().any(|word| payment_setting_preposition(word))
    {
        return false;
    }

    // Articles and possessives both introduce edited content. For a
    // generic action, the operand itself must identify written or graphic
    // content before the document can be read as the site of the edit.
    let narrative =
        native_payment_narrative_document(document) || matches!(document, "account" | "accounts");
    let textual_operand = matches!(
        head.strip_suffix('s').unwrap_or(head),
        "bibliography"
            | "caption"
            | "chart"
            | "chapter"
            | "citation"
            | "date"
            | "entry"
            | "equation"
            | "error"
            | "figure"
            | "footnote"
            | "heading"
            | "illustration"
            | "initial"
            | "line"
            | "name"
            | "paragraph"
            | "photo"
            | "sentence"
            | "signature"
            | "spelling"
            | "text"
            | "title"
            | "transcript"
            | "typo"
            | "word"
    ) || modifiers
        .iter()
        .any(|word| matches!(*word, "handwritten" | "typed"));
    textual_operand || (!narrative && textual_work)
}

fn native_payment_report_predicate(word: &str) -> bool {
    matches!(word, "said" | "told" | "wrote")
        || ["", "s", "d", "ed"]
            .into_iter()
            .filter_map(|suffix| word.strip_suffix(suffix))
            .any(|stem| {
                matches!(
                    stem,
                    "claim"
                        | "confirm"
                        | "demonstrate"
                        | "document"
                        | "explain"
                        | "indicate"
                        | "note"
                        | "read"
                        | "recall"
                        | "record"
                        | "remember"
                        | "report"
                        | "say"
                        | "show"
                        | "state"
                        | "tell"
                        | "write"
                )
            })
}

fn native_payment_report_has_own_complement(
    opener: &str,
    subject: &str,
    predicate: &str,
    words: &[&str],
) -> bool {
    // With a documentary subject, a reporting predicate can introduce the
    // payment as its content, even if the predicate has an adjunct.
    if matches!(
        subject,
        "account"
            | "entry"
            | "figures"
            | "ledger"
            | "log"
            | "notes"
            | "record"
            | "report"
            | "statement"
            | "text"
    ) {
        return false;
    }
    // A person can read without an object in a time clause. An "as"
    // reporting frame can use "it" to stand for the following statement.
    if opener != "as" && matches!(predicate, "read" | "reads") {
        return true;
    }
    let Some((index, &complement)) = words
        .iter()
        .enumerate()
        .find(|(_, word)| !word.ends_with("ly"))
    else {
        return false;
    };
    if matches!(predicate, "explain" | "explains" | "explained") {
        match &words[index..] {
            ["about", topic @ ..] => return native_payment_explanation_topic("about", topic),
            ["to", recipient_and_topic @ ..] => {
                // A recipient qualifier can carry its own verb. Treat it
                // as content only if it supplies a distinct topic.
                return recipient_and_topic
                    .iter()
                    .enumerate()
                    .skip(1)
                    .any(|(index, &word)| {
                        !native_payment_calendar_adjunct_at(recipient_and_topic, index)
                            && native_payment_coordinated_nominal(
                                &recipient_and_topic[..index],
                                true,
                            )
                            && native_payment_explanation_topic(
                                word,
                                &recipient_and_topic[index + 1..],
                            )
                    });
            }
            _ => {}
        }
    }
    if opener == "as" && complement == "it" && !matches!(predicate, "show" | "shows" | "showed") {
        return false;
    }
    if matches!(predicate, "tell" | "tells" | "told") {
        // A subject-matter complement can finish the telling clause.
        // “Of” after an audience noun can instead modify that noun.
        if complement == "of" && words.last() != Some(&"of")
            || words.windows(2).any(|pair| matches!(pair, ["about", _]))
        {
            return true;
        }
        // Without a content object, “as she told them” attributes the
        // following statement to the speaker.
        if opener == "as" {
            let content_head = words
                .split(|word| payment_setting_preposition(word))
                .next()
                .and_then(|phrase| phrase.last());
            return matches!(
                content_head,
                Some(&("fable" | "joke" | "lie" | "news" | "story" | "tale" | "truth"))
            );
        }
    }
    if matches!(predicate, "show" | "shows" | "showed")
        && matches!(
            complement,
            "up" | "at" | "in" | "on" | "above" | "behind" | "beyond"
        )
    {
        // Physical appearance can have a place adjunct and no object.
        return true;
    }
    !payment_setting_preposition(complement)
        && !matches!(
            complement,
            "earlier" | "later" | "now" | "today" | "yesterday"
        )
}

fn native_payment_explanation_topic(link: &str, topic: &[&str]) -> bool {
    match link {
        "about" => {
            topic
                .first()
                .is_some_and(|word| !payment_setting_preposition(word))
                && native_payment_coordinated_nominal(topic, true)
        }
        "that" => native_payment_explicit_clause_head(topic).is_some(),
        "how" | "what" | "when" | "where" | "whether" | "why" => topic.iter().any(|word| {
            super::validators::is_finite_action_verb(word) || native_payment_clause_auxiliary(word)
        }),
        _ => false,
    }
}

fn native_payment_setting_complement<'a>(mut words: impl Iterator<Item = &'a str>) -> bool {
    let Some(head) = words.next() else {
        return false;
    };
    if matches!(
        head,
        "at" | "in" | "inside" | "near" | "on" | "outside" | "under"
    ) {
        return words
            .find(|word| !payment_determiner(word))
            .is_some_and(|word| !native_payment_imagined_modifier(word));
    }
    if head.ends_with("ing") {
        return super::validators::is_finite_action_verb(head);
    }
    // A state can have a time, place, or purpose adjunct of its own.
    head.starts_with(char::is_alphabetic)
        && !payment_determiner(head)
        && !matches!(head, "shown" | "written")
        && words
            .next()
            .is_none_or(|word| payment_setting_preposition(word) || word.ends_with("ly"))
}

fn price_sentence_bounds(text: &str, start: usize, end: usize) -> (usize, usize) {
    let bytes = text.as_bytes();
    let mut begin = start.min(text.len());
    while begin > 0 && !matches!(bytes[begin - 1], b'.' | b'!' | b'?' | b';' | b'\n') {
        begin -= 1;
    }
    let mut finish = end.min(text.len());
    while finish < text.len() && !matches!(bytes[finish], b'.' | b'!' | b'?' | b';' | b'\n') {
        finish += 1;
    }
    (begin, finish)
}

fn sentence_has_dialogue(sentence: &str) -> bool {
    sentence.contains('"') || sentence.contains('“') || sentence.contains('”')
}

const SPEND_VERBS: &[&str] = &[
    "paid",
    "pay",
    "pays",
    "paying",
    "bought",
    "buy",
    "buys",
    "buying",
    "spent",
    "spend",
    "spends",
    "spending",
    "cost",
    "costs",
    "lost",
    "lose",
    "loses",
    "losing",
    "purchased",
    "purchase",
    "purchases",
    "gave",
    "give",
];

const NON_AFFIRMATIVE_MARKERS: &[&str] = &[
    "not",
    "never",
    "if",
    "whether",
    "would",
    "could",
    "should",
    "might",
    "asked",
    "asking",
    "unless",
    "suppose",
    "supposing",
];

const BALANCE_MARKERS: &[&str] = &[
    "had",
    "has",
    "left",
    "remaining",
    "remained",
    "kept",
    "held",
    "balance",
    "saved",
    "change",
    "leaving",
];

fn word_at_boundary(text: &str, start: usize, end: usize) -> bool {
    let prev_is_word = text[..start]
        .chars()
        .next_back()
        .is_some_and(|c| c.is_alphanumeric() || c == '_');
    let next_is_word = text[end..]
        .chars()
        .next()
        .is_some_and(|c| c.is_alphanumeric() || c == '_');
    !prev_is_word && !next_is_word
}

fn contains_marker(text: &str, marker: &str) -> bool {
    if marker.contains('\'') {
        return text.to_ascii_lowercase().contains(marker);
    }
    contains_case_insensitive_word_boundary(text, marker)
}

fn contains_any_marker(text: &str, markers: &[&str]) -> bool {
    markers.iter().any(|marker| contains_marker(text, marker))
}

fn last_spend_verb_before(sentence: &str, before: usize) -> Option<(usize, usize)> {
    let lower = sentence.to_ascii_lowercase();
    let mut best: Option<(usize, usize)> = None;
    for verb in SPEND_VERBS {
        let mut search_from = 0;
        while let Some(relative) = lower[search_from..before].find(verb) {
            let start = search_from + relative;
            let end = start + verb.len();
            if word_at_boundary(&lower, start, end)
                && best.is_none_or(|(_, best_end)| end > best_end)
            {
                best = Some((start, end));
            }
            search_from = end;
        }
    }
    best
}

fn spending_verb_for_mention(
    sentence: &str,
    mention_offset: usize,
    balance_exemption: Option<std::ops::Range<usize>>,
) -> Option<(usize, usize)> {
    let (verb_start, verb_end) = last_spend_verb_before(sentence, mention_offset)?;
    let prefix = &sentence[..verb_start];
    if passive_before(prefix) || contains_any_marker(prefix, NON_AFFIRMATIVE_MARKERS) {
        return None;
    }
    let between = &sentence[verb_end..mention_offset];
    if contains_any_marker(between, BALANCE_MARKERS) {
        return None;
    }
    let mut after_end = (mention_offset + 40).min(sentence.len());
    while after_end < sentence.len() && !sentence.is_char_boundary(after_end) {
        after_end += 1;
    }
    // Inspect both sides of an independently established tender or source
    // auxiliary for words that describe a balance.
    let (before_exempt, after_exempt) =
        balance_exemption.map_or((&sentence[mention_offset..after_end], ""), |exempt| {
            (
                &sentence[mention_offset..exempt.start.min(after_end)],
                &sentence[exempt.end.min(after_end)..after_end],
            )
        });
    if contains_any_marker(before_exempt, BALANCE_MARKERS)
        || contains_any_marker(after_exempt, BALANCE_MARKERS)
    {
        return None;
    }
    Some((verb_start, verb_end))
}

fn passive_before(prefix: &str) -> bool {
    let last = prefix
        .split_whitespace()
        .next_back()
        .unwrap_or("")
        .trim_matches(|c: char| !c.is_alphabetic())
        .to_ascii_lowercase();
    matches!(last.as_str(), "was" | "were" | "been" | "got" | "be")
}

fn sentence_starts_with_first_person(sentence: &str) -> bool {
    let sentence = sentence.trim_start_matches(|c: char| !c.is_alphanumeric());
    let Some(first) = sentence.split_whitespace().next() else {
        return false;
    };
    matches!(
        first
            .trim_matches(|c: char| !c.is_alphabetic())
            .to_ascii_lowercase()
            .as_str(),
        "i" | "we"
    )
}

fn sentence_starts_with_pronoun(sentence: &str) -> bool {
    let sentence = sentence.trim_start_matches(|c: char| !c.is_alphanumeric());
    let Some(first) = sentence.split_whitespace().next() else {
        return false;
    };
    matches!(
        first
            .trim_matches(|c: char| !c.is_alphabetic())
            .to_ascii_lowercase()
            .as_str(),
        "she" | "he" | "they"
    )
}

fn resolve_price_spender(
    text: &str,
    mention: &PriceMention,
    resolver: &CharacterMentionResolver,
    scene_pov: Option<&str>,
    spend_verb_start: usize,
) -> Result<String, &'static str> {
    let (sentence_start, sentence_end) = price_sentence_bounds(text, mention.start, mention.end);
    let sentence = &text[sentence_start..sentence_end];
    if sentence_has_dialogue(sentence) {
        return Err("ambiguous");
    }
    if sentence_starts_with_first_person(sentence) {
        let Some(pov) = scene_pov else {
            return Err("unresolved");
        };
        return if resolver.mentions_with_pov(sentence, pov, Some(pov)) {
            Ok(pov.to_string())
        } else {
            Err("unresolved")
        };
    }
    let verb_offset = spend_verb_start
        .saturating_sub(sentence_start)
        .min(sentence.len());
    if sentence_starts_with_pronoun(sentence) {
        let prefix_start = text[..spend_verb_start]
            .rfind("\n\n")
            .map_or(0, |index| index + 2);
        let antecedents = resolver.mentioned_ids(&text[prefix_start..spend_verb_start]);
        return match antecedents.len() {
            0 => Err("unresolved"),
            1 => antecedents.into_iter().next().ok_or("unresolved"),
            _ => Err("ambiguous"),
        };
    }
    let subject_prefix = &sentence[..verb_offset];
    let subjects = resolver.mentioned_ids(subject_prefix);
    match subjects.len() {
        1 => subjects.into_iter().next().ok_or("unresolved"),
        _ if subjects.is_empty() => Err("unresolved"),
        _ => Err("ambiguous"),
    }
}

fn death_aliases(character: &crate::sqlite::records::Character) -> Option<Vec<String>> {
    let mut aliases = vec![character.name.clone()];
    aliases.extend(character.aliases.iter().cloned());
    aliases.retain(|alias| !alias.trim().is_empty());
    if aliases.is_empty() {
        None
    } else {
        Some(aliases)
    }
}

fn elapsed_days_after_death(text: &str, aliases: &[String]) -> Option<(String, f64)> {
    let lower = text.to_ascii_lowercase();
    for alias in aliases {
        let alias = alias.to_ascii_lowercase();
        if alias.is_empty() {
            continue;
        }
        let mut from = 0;
        while let Some(relative) = lower[from..].find(&alias) {
            let position = from + relative;
            let after_start = position + alias.len();
            if !word_boundary_at(&lower, position, after_start) {
                from = after_start;
                continue;
            }
            let clause_end = clause_end_after(&lower, after_start);
            let after = &lower[after_start..clause_end];
            for marker in ["had been dead", "had been in the ground", "had been buried"] {
                if let Some(marker_at) = after.find(marker) {
                    let between = after[..marker_at].trim();
                    if !matches!(between, "" | "'s" | "’s" | "body" | "corpse" | "remains") {
                        continue;
                    }
                    let phrase = after[marker_at + marker.len()..]
                        .trim_start()
                        .strip_prefix("for ")
                        .unwrap_or_else(|| after[marker_at + marker.len()..].trim_start())
                        .split(['.', ',', ';', '\n'])
                        .next()
                        .unwrap_or("")
                        .trim();
                    if let Some(days) = parse_elapsed_days(phrase) {
                        return Some((phrase.to_string(), days));
                    }
                }
            }
            let mut before_start = position.saturating_sub(80);
            while before_start > 0 && !lower.is_char_boundary(before_start) {
                before_start -= 1;
            }
            let before = &lower[before_start..position];
            if let Some(marker_at) = before.rfind("had passed since")
                && death_predicate_in(after)
            {
                let phrase = before[..marker_at]
                    .rsplit(['.', ',', ';', '\n'])
                    .next()
                    .unwrap_or("")
                    .trim();
                if let Some(days) = parse_elapsed_days(phrase) {
                    return Some((phrase.to_string(), days));
                }
            }
            from = after_start;
        }
    }
    None
}

fn word_boundary_at(text: &str, start: usize, end: usize) -> bool {
    let prev = text[..start].chars().next_back();
    let next = text[end..].chars().next();
    !prev.is_some_and(|c| c.is_alphanumeric() || c == '_')
        && !next.is_some_and(|c| c.is_alphanumeric() || c == '_')
}

fn clause_end_after(text: &str, start: usize) -> usize {
    let tail = &text[start..];
    let punctuation = tail
        .char_indices()
        .find(|(_, c)| matches!(c, '.' | ',' | ';' | '!' | '?' | '\n'))
        .map(|(index, _)| index);
    let conjunction = tail
        .char_indices()
        .find(|(index, _)| tail[*index..].starts_with(" and "))
        .map(|(index, _)| index);
    start
        + punctuation
            .into_iter()
            .chain(conjunction)
            .min()
            .unwrap_or(tail.len())
}

fn death_predicate_in(text: &str) -> bool {
    let mut text = text.trim_start();
    for auxiliary in ["had ", "has ", "was ", "were ", "is ", "been "] {
        if let Some(rest) = text.strip_prefix(auxiliary) {
            text = rest.trim_start();
            break;
        }
    }
    if text.starts_with("passed away") {
        return true;
    }
    let Some(first) = text.split_whitespace().next() else {
        return false;
    };
    matches!(
        first.trim_matches(|c: char| !c.is_alphabetic()),
        "died" | "dead" | "drowned" | "buried" | "perished"
    )
}

fn parse_elapsed_days(phrase: &str) -> Option<f64> {
    let lower = phrase.to_ascii_lowercase();
    if lower.contains("that morning") || lower.contains("this morning") {
        return Some(0.5);
    }
    if lower.contains("yesterday") {
        return Some(1.0);
    }
    if lower.contains("the previous day") || lower.contains("the day before") {
        return Some(1.0);
    }
    let words: Vec<&str> = lower
        .split(|c: char| !c.is_alphanumeric() && c != '-')
        .filter(|word| !word.is_empty())
        .collect();
    let unit_at = words.iter().position(|word| {
        matches!(
            *word,
            "day" | "days" | "week" | "weeks" | "month" | "months" | "year" | "years"
        )
    })?;
    let number = if lower.contains("single ") {
        1.0
    } else {
        parse_elapsed_number(&words[..unit_at])?
    };
    let unit_days = match words[unit_at] {
        "day" | "days" => 1.0,
        "week" | "weeks" => 7.0,
        "month" | "months" => 30.0,
        _ => 365.0,
    };
    Some(number * unit_days)
}

fn elapsed_claim_conflicts(claimed_days: f64, clock_gap_days: f64) -> bool {
    (claimed_days - clock_gap_days).abs() > 1.0
}

fn parse_elapsed_number(words: &[&str]) -> Option<f64> {
    let mut total = 0.0;
    let mut current = 0.0;
    let mut saw_number = false;
    for token in words {
        for word in token.split('-') {
            let value = match word {
                "a" | "an" | "one" | "single" => 1.0,
                "two" => 2.0,
                "three" => 3.0,
                "four" => 4.0,
                "five" => 5.0,
                "six" => 6.0,
                "seven" => 7.0,
                "eight" => 8.0,
                "nine" => 9.0,
                "ten" => 10.0,
                "eleven" => 11.0,
                "twelve" => 12.0,
                "thirteen" => 13.0,
                "fourteen" => 14.0,
                "fifteen" => 15.0,
                "sixteen" => 16.0,
                "seventeen" => 17.0,
                "eighteen" => 18.0,
                "nineteen" => 19.0,
                "twenty" => 20.0,
                "thirty" => 30.0,
                "forty" => 40.0,
                "fifty" => 50.0,
                "sixty" => 60.0,
                "seventy" => 70.0,
                "eighty" => 80.0,
                "ninety" => 90.0,
                "hundred" => {
                    current = if current == 0.0 { 1.0 } else { current } * 100.0;
                    saw_number = true;
                    continue;
                }
                "thousand" => {
                    total += if current == 0.0 { 1.0 } else { current } * 1_000.0;
                    current = 0.0;
                    saw_number = true;
                    continue;
                }
                "and" => continue,
                _ => word.parse::<f64>().ok()?,
            };
            current += value;
            saw_number = true;
        }
    }
    saw_number.then_some(total + current)
}

#[cfg(test)]
mod job_tests;

#[cfg(test)]
mod elapsed_phrase_tests {
    use super::*;

    #[test]
    fn parses_elapsed_phrases_used_after_a_death() {
        assert_eq!(parse_elapsed_days("four days"), Some(4.0));
        assert_eq!(parse_elapsed_days("a single day"), Some(1.0));
        assert_eq!(parse_elapsed_days("three weeks"), Some(21.0));
        assert_eq!(parse_elapsed_days("only that morning"), Some(0.5));
        assert_eq!(parse_elapsed_days("twenty-one days"), Some(21.0));
        assert_eq!(parse_elapsed_days("one hundred days"), Some(100.0));
        assert_eq!(
            parse_elapsed_days("one hundred and twenty days"),
            Some(120.0)
        );
    }

    #[test]
    fn finds_elapsed_claim_after_a_death_mention() {
        let aliases = vec!["Mira Vale".to_string(), "Mira".to_string()];
        assert_eq!(
            elapsed_days_after_death("Mira Vale had been in the ground four days.", &aliases),
            Some(("four days".to_string(), 4.0))
        );
        assert_eq!(
            elapsed_days_after_death("Three weeks had passed since Mira drowned.", &aliases),
            Some(("three weeks".to_string(), 21.0))
        );
    }

    #[test]
    fn does_not_bind_unrelated_or_other_subject_events_to_the_death() {
        let aliases = vec!["Mira Vale".to_string(), "Mira".to_string()];
        assert_eq!(
            elapsed_days_after_death("Three weeks had passed since Mira bought a coat.", &aliases),
            None
        );
        assert_eq!(
            elapsed_days_after_death(
                "Mira was remembered. Oren had been buried four days.",
                &aliases
            ),
            None
        );
        assert_eq!(
            elapsed_days_after_death(
                "Three weeks had passed since Mira said Oren drowned.",
                &aliases
            ),
            None
        );
    }

    #[test]
    fn multibyte_prefix_does_not_break_elapsed_binding() {
        let aliases = vec!["Mira".to_string()];
        let prose = format!(
            "{}. Three weeks had passed since Mira drowned.",
            "é".repeat(60)
        );
        assert_eq!(
            elapsed_days_after_death(&prose, &aliases),
            Some(("three weeks".to_string(), 21.0))
        );
    }
}
