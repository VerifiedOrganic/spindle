use super::*;

impl SqliteSpindleService {
    /// The replan differ (evolution §3.5, ADR 0003). Compares the realized
    /// reality of one just-summarized chapter (its summary, beat annotations,
    /// current promise/arc states) against every not-yet-drafted future chapter's
    /// plan in the same book, staging plan-amendment proposals the operator later
    /// ratifies (Part B). Nothing writes to the outline here (ADR D5
    /// no-auto-accept) — every applied amendment is a human decision.
    ///
    /// **Non-prose-bearing (ADR D5).** The differ's inputs are summaries and
    /// metadata only — never scene prose — so the `replan` route carries no
    /// rating clearance: every dispatch here uses `rating: None`. This keeps the
    /// route outside the rating perimeter by construction, the same reasoning
    /// class as the import exemption.
    ///
    /// Dispatch follows the design §2.3 ladder: try the `replan` route (absent
    /// from `default_routes` by design — never added), then `review` on NoRoute,
    /// then an honest skip on transport error (never an error return, never
    /// blocks a run).
    pub async fn replan_chapter(
        &self,
        input: spindle_core::models::ReplanChapterInput,
    ) -> Result<spindle_core::models::ReplanChapterOutput> {
        use crate::ai::{ModelRequest, RouteClearanceError};
        use spindle_core::models::ReplanChapterOutput;

        self.repository.get_project(&input.project_id).await?;
        let active_branch = self.repository.get_active_branch(&input.project_id).await?;

        // Eligibility 1: the source chapter must have a saved summary (else
        // there is no realized reality to compare against — honest skip).
        let source_summary = self
            .repository
            .get_chapter_summary(
                &input.project_id,
                &active_branch.id,
                input.book_number,
                input.source_chapter,
            )
            .await?;
        let source_summary = match source_summary {
            Some(summary) => summary,
            None => {
                return Ok(ReplanChapterOutput {
                    staged: Vec::new(),
                    discarded_count: 0,
                    superseded_count: 0,
                    status: "no_summary".to_string(),
                    skip_reason: None,
                });
            }
        };

        // Eligibility 2: the target set is chapters WITH plans, strictly greater
        // chapter_number, same book, having ZERO persisted scenes on the active
        // branch at staging time (cheap sanity — Part B re-checks the
        // immutability guard at apply, ADR D3).
        let plans = self
            .repository
            .list_chapter_plans_by_project(&input.project_id)
            .await?;
        let branch_scenes = self
            .repository
            .list_scenes_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?;
        let drafted_chapters: std::collections::BTreeSet<i32> = branch_scenes
            .iter()
            .filter(|s| s.book_number == input.book_number)
            .map(|s| s.chapter_number)
            .collect();
        let mut targets: Vec<&crate::sqlite::records::ChapterPlan> = plans
            .iter()
            .filter(|plan| {
                plan.book_number == input.book_number
                    && plan.chapter_number > input.source_chapter
                    && !drafted_chapters.contains(&plan.chapter_number)
            })
            .collect();
        targets.sort_by_key(|plan| plan.chapter_number);
        let eligible_chapters: std::collections::BTreeSet<i32> =
            targets.iter().map(|plan| plan.chapter_number).collect();

        if targets.is_empty() {
            return Ok(ReplanChapterOutput {
                staged: Vec::new(),
                discarded_count: 0,
                superseded_count: 0,
                status: "no_targets".to_string(),
                skip_reason: None,
            });
        }

        // A saved chapter summary reflects the end of the source chapter,
        // including dated events whose placement names the chapter only.
        let source_cursor = crate::format::story_index(
            input.book_number,
            input.source_chapter,
            (crate::format::SCENE_RADIX - 1) as i32,
        );
        let mut promises = self
            .repository
            .list_narrative_promise_history_by_branch(&input.project_id, &active_branch.id)
            .await?;
        promises.retain(|scoped| scoped.promise.archived_at.is_none());
        promises.sort_by(|a, b| a.promise.id.cmp(&b.promise.id));
        let promise_states = promises
            .into_iter()
            .filter_map(|scoped| {
                let status = scoped.status_at(source_cursor)?.to_owned();
                let mut promise = scoped.promise;
                promise.status = status;
                let verdict = crate::format::promise_timing_verdict(&promise, source_cursor);
                Some((
                    promise.id,
                    promise.status,
                    verdict.urgency.as_str().to_owned(),
                ))
            })
            .take(REPLAN_DIGEST_CAP)
            .collect();

        // Arc tracker states for the project's arcs (id + status + progress).
        let mut arcs = self
            .repository
            .list_character_arcs_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?;
        arcs.retain(|a| a.archived_at.is_none());
        arcs.sort_by(|a, b| a.id.cmp(&b.id));
        let arc_states: Vec<(String, String, f64)> = arcs
            .iter()
            .take(REPLAN_DIGEST_CAP)
            .map(|a| (a.id.clone(), a.status.clone(), a.progress))
            .collect();

        // Source chapter's realized beat annotations: motif/theme/conflict ids +
        // intensities across its scenes, deterministic by scene order.
        let source_scenes = self
            .repository
            .list_scenes_resolved_for_branch(&input.project_id, &active_branch.id)
            .await?;
        let mut annotations: std::collections::BTreeMap<_, _> = self
            .repository
            .list_scene_beat_annotations_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?
            .into_iter()
            .map(|annotation| (annotation.scene_id.clone(), annotation))
            .collect();
        let source_beats = source_scenes
            .iter()
            .filter(|scene| {
                scene.book_number == input.book_number
                    && scene.chapter_number == input.source_chapter
            })
            .take(REPLAN_DIGEST_CAP)
            .filter_map(|scene| {
                let annotation = annotations.remove(&scene.id)?;
                let intensity = annotation.current_intensity(scene);
                if annotation.motif_ids.is_empty()
                    && annotation.theme_ids.is_empty()
                    && annotation.conflict_ids.is_empty()
                    && intensity.is_none()
                {
                    return None;
                }
                Some(ReplanBeatDigest {
                    scene_order: scene.scene_order,
                    motif_ids: annotation.motif_ids,
                    theme_ids: annotation.theme_ids,
                    conflict_ids: annotation.conflict_ids,
                    intensity,
                })
            })
            .collect();

        // Assemble the realized digest for the source chapter + the target plans.
        let realized = ReplanRealizedDigest {
            source_chapter: input.source_chapter,
            summary: crate::format::truncate_at_chars(&source_summary.summary, REPLAN_TEXT_CAP),
            key_events: cap_string_list(&source_summary.key_events),
            character_changes: cap_string_list(&source_summary.character_changes),
            relationship_shifts: cap_string_list(&source_summary.relationship_shifts),
            arc_advances: cap_string_list(&source_summary.arc_advances),
            promise_events: cap_string_list(&source_summary.promise_events),
            beats: source_beats,
            promise_states,
            arc_states,
        };
        let target_digests: Vec<ReplanTargetDigest> = targets
            .iter()
            .map(|plan| ReplanTargetDigest::from_plan(plan))
            .collect();
        let prompt = build_replan_prompt(&realized, &target_digests);

        let replan_context = Some(crate::ai::RequestContext {
            project_id: Some(input.project_id.clone()),
            ..Default::default()
        });

        // Dispatch ladder (§2.3): replan → review (on NoRoute) → skip. The
        // route is non-prose-bearing, so rating is None throughout.
        let response = match self
            .repository
            .model_router()
            .complete(&ModelRequest {
                route: "replan".to_string(),
                prompt: prompt.clone(),
                rating: None,
                context: replan_context.clone(),
            })
            .await
        {
            Ok(response) => response,
            Err(err) => {
                let is_no_route = matches!(
                    err.downcast_ref::<RouteClearanceError>(),
                    Some(RouteClearanceError::NoRoute { .. })
                );
                if is_no_route {
                    // Retry via the review route (non-prose-bearing, rating None).
                    match self
                        .repository
                        .model_router()
                        .complete(&ModelRequest {
                            route: "review".to_string(),
                            prompt: prompt.clone(),
                            rating: None,
                            context: replan_context,
                        })
                        .await
                    {
                        Ok(response) => response,
                        Err(review_err) => {
                            return Ok(replan_skip_output(&review_err, "review"));
                        }
                    }
                } else {
                    return Ok(replan_skip_output(&err, "replan"));
                }
            }
        };

        // Strict parse; malformed → reject the whole batch, stage nothing.
        let raw_amendments = match parse_replan_output(&response.output) {
            Ok(amendments) => amendments,
            Err(_) => {
                return Ok(ReplanChapterOutput {
                    staged: Vec::new(),
                    discarded_count: 0,
                    superseded_count: 0,
                    status: "model_output_rejected".to_string(),
                    skip_reason: None,
                });
            }
        };

        // Validate each amendment (ADR D5 discard discipline). Survivors keep
        // prompt order; the per-pass cap of 8 is applied AFTER validation, and
        // overflow counts toward `discarded_count`.
        use crate::sqlite::repository::StagePlanAmendmentParams;
        let mut valid: Vec<StagePlanAmendmentParams> = Vec::new();
        let mut discarded_count = 0usize;
        for raw in raw_amendments {
            match validate_plan_amendment(&raw, &eligible_chapters) {
                Some((amendment_class, target_chapter, confidence, rationale, payload)) => {
                    if valid.len() >= REPLAN_STAGE_CAP {
                        // Overflow beyond the cap is dropped and counted.
                        discarded_count += 1;
                        continue;
                    }
                    valid.push(StagePlanAmendmentParams {
                        project_id: input.project_id.clone(),
                        branch_id: active_branch.id.clone(),
                        source_chapter: input.source_chapter,
                        book_number: input.book_number,
                        authoring_run_id: None,
                        amendment_class,
                        target_chapter,
                        payload,
                        rationale,
                        confidence,
                    });
                }
                None => discarded_count += 1,
            }
        }

        // Supersede prior staged rows for this source chapter, then stage
        // survivors in prompt order (ADR D2 supersede-on-replan).
        let superseded_count = self
            .repository
            .supersede_source_chapter_amendments(
                &input.project_id,
                &active_branch.id,
                input.book_number,
                input.source_chapter,
            )
            .await? as usize;

        let mut staged = Vec::with_capacity(valid.len());
        for params in valid {
            let stored = self.repository.stage_plan_amendment(params).await?;
            staged.push(stored.into_core());
        }

        Ok(ReplanChapterOutput {
            staged,
            discarded_count,
            superseded_count,
            status: "staged".to_string(),
            skip_reason: None,
        })
    }
}
