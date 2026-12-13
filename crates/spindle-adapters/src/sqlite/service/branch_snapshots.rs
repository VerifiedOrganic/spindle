use super::*;
use crate::sqlite::records::{
    CharacterState, PacingTracker, RelatesTo, Scene, StoredQuantityScheme,
};
use spindle_core::models::{MergeBranchInput, MergeBranchOutput};
use std::collections::{BTreeMap, BTreeSet};

#[derive(Clone, Copy)]
pub(super) enum MergePolicy {
    RequireClean,
    AllowReportedSceneConflicts,
}

struct MergePlan {
    output: MergeBranchOutput,
    scenes: Vec<Scene>,
    states: Vec<CharacterState>,
    relationships: Vec<RelatesTo>,
    pacing: Vec<PacingTracker>,
    world_rule_ids: Vec<String>,
    canon_ids: [(&'static str, Vec<String>); 5],
    source_promise_ids: Vec<String>,
    quantity_schemes: Vec<StoredQuantityScheme>,
    quantity_state_ids: Vec<String>,
}

impl SqliteSpindleService {
    /// Project-scoped diff between two branches' scenes, character
    /// states, relationships, and pacing trackers. Pure SQLite reads;
    /// no LLM. Mirrors services/mod.rs:7072..7362 in 705b835^.
    ///
    /// `RelatesTo` field-name delta vs reference: the SurrealDB record
    /// used `r#in` / `out`; the SQLite record uses `in_id` / `out_id`
    /// (composite primary key, no surrogate id).
    pub async fn diff_branches(
        &self,
        input: spindle_core::models::DiffBranchesInput,
    ) -> Result<spindle_core::models::DiffBranchesOutput> {
        use spindle_core::models::{
            CharacterStateDiffItem, DiffBranchesOutput, PacingDiffItem, RelationshipDiffItem,
            SceneDiffItem,
        };
        use std::collections::{BTreeMap, BTreeSet};

        let project = self.repository.get_project(&input.project_id).await?;
        let base_branch = self.repository.get_branch(&input.base_branch_id).await?;
        let compare_branch = self.repository.get_branch(&input.compare_branch_id).await?;

        for branch in [&base_branch, &compare_branch] {
            if branch
                .project_id
                .as_deref()
                .is_some_and(|id| id != project.id)
            {
                anyhow::bail!(
                    "branch {} does not belong to project {}",
                    branch.id,
                    project.id
                );
            }
        }

        let characters = self
            .repository
            .list_characters_by_project_and_branch(&project.id, &input.base_branch_id)
            .await?;
        let character_names: BTreeMap<String, String> =
            characters.into_iter().map(|c| (c.id, c.name)).collect();

        let base_scenes = self
            .repository
            .list_scenes_by_project_and_branch(&project.id, &input.base_branch_id)
            .await?;
        let compare_scenes = self
            .repository
            .list_scenes_by_project_and_branch(&project.id, &input.compare_branch_id)
            .await?;
        let base_scene_map: BTreeMap<(i32, i32, i32), &_> = base_scenes
            .iter()
            .map(|s| ((s.book_number, s.chapter_number, s.scene_order), s))
            .collect();
        let compare_scene_map: BTreeMap<(i32, i32, i32), &_> = compare_scenes
            .iter()
            .map(|s| ((s.book_number, s.chapter_number, s.scene_order), s))
            .collect();
        let scene_keys: BTreeSet<_> = base_scene_map
            .keys()
            .chain(compare_scene_map.keys())
            .copied()
            .collect();
        let scene_diffs = scene_keys
            .into_iter()
            .filter_map(
                |key| match (base_scene_map.get(&key), compare_scene_map.get(&key)) {
                    (Some(base), Some(compare)) if base.summary != compare.summary => {
                        Some(SceneDiffItem {
                            book_number: key.0,
                            chapter_number: key.1,
                            scene_order: key.2,
                            base_summary: Some(base.summary.clone()),
                            compare_summary: Some(compare.summary.clone()),
                            change_type: "modified".to_string(),
                        })
                    }
                    (Some(base), None) => Some(SceneDiffItem {
                        book_number: key.0,
                        chapter_number: key.1,
                        scene_order: key.2,
                        base_summary: Some(base.summary.clone()),
                        compare_summary: None,
                        change_type: "removed".to_string(),
                    }),
                    (None, Some(compare)) => Some(SceneDiffItem {
                        book_number: key.0,
                        chapter_number: key.1,
                        scene_order: key.2,
                        base_summary: None,
                        compare_summary: Some(compare.summary.clone()),
                        change_type: "added".to_string(),
                    }),
                    _ => None,
                },
            )
            .collect::<Vec<_>>();

        let base_states = self
            .repository
            .list_character_states_by_project_and_branch(&project.id, &input.base_branch_id)
            .await?;
        let compare_states = self
            .repository
            .list_character_states_by_project_and_branch(&project.id, &input.compare_branch_id)
            .await?;
        let base_state_map: BTreeMap<(String, i32, i32, i32), &_> = base_states
            .iter()
            .map(|s| {
                (
                    (
                        s.character_id.clone(),
                        s.book_number,
                        s.chapter_number,
                        s.scene_order,
                    ),
                    s,
                )
            })
            .collect();
        let compare_state_map: BTreeMap<(String, i32, i32, i32), &_> = compare_states
            .iter()
            .map(|s| {
                (
                    (
                        s.character_id.clone(),
                        s.book_number,
                        s.chapter_number,
                        s.scene_order,
                    ),
                    s,
                )
            })
            .collect();
        let state_keys: BTreeSet<_> = base_state_map
            .keys()
            .chain(compare_state_map.keys())
            .cloned()
            .collect();
        let character_state_diffs = state_keys
            .into_iter()
            .filter_map(|key| {
                let base = base_state_map.get(&key);
                let compare = compare_state_map.get(&key);
                if let (Some(base), Some(compare)) = (base, compare)
                    && base.status == compare.status
                    && base.goals == compare.goals
                {
                    return None;
                }
                Some(CharacterStateDiffItem {
                    character_id: key.0.clone(),
                    character_name: character_names
                        .get(&key.0)
                        .cloned()
                        .unwrap_or_else(|| key.0.clone()),
                    position: format!("{}:{}:{}", key.1, key.2, key.3),
                    base_status: base.map(|s| s.status.clone()).unwrap_or_default(),
                    compare_status: compare.map(|s| s.status.clone()).unwrap_or_default(),
                    base_goals: base.map(|s| s.goals.clone()).unwrap_or_default(),
                    compare_goals: compare.map(|s| s.goals.clone()).unwrap_or_default(),
                })
            })
            .collect::<Vec<_>>();

        let base_relationships = self
            .repository
            .list_relationships_by_branch(&input.base_branch_id)
            .await?;
        let compare_relationships = self
            .repository
            .list_relationships_by_branch(&input.compare_branch_id)
            .await?;
        let base_rel_map: BTreeMap<(String, String, String), &_> = base_relationships
            .iter()
            .map(|r| {
                (
                    (
                        r.in_id.clone(),
                        r.out_id.clone(),
                        r.relationship_type.clone(),
                    ),
                    r,
                )
            })
            .collect();
        let compare_rel_map: BTreeMap<(String, String, String), &_> = compare_relationships
            .iter()
            .map(|r| {
                (
                    (
                        r.in_id.clone(),
                        r.out_id.clone(),
                        r.relationship_type.clone(),
                    ),
                    r,
                )
            })
            .collect();
        let rel_keys: BTreeSet<_> = base_rel_map
            .keys()
            .chain(compare_rel_map.keys())
            .cloned()
            .collect();
        let relationship_diffs = rel_keys
            .into_iter()
            .filter_map(|key| {
                let base = base_rel_map.get(&key);
                let compare = compare_rel_map.get(&key);
                if let (Some(base), Some(compare)) = (base, compare)
                    && base.trust == compare.trust
                    && base.tension == compare.tension
                {
                    return None;
                }
                Some(RelationshipDiffItem {
                    source_character_id: key.0,
                    target_character_id: key.1,
                    relationship_type: key.2,
                    base_trust: base.map(|r| r.trust),
                    compare_trust: compare.map(|r| r.trust),
                    base_tension: base.map(|r| r.tension),
                    compare_tension: compare.map(|r| r.tension),
                })
            })
            .collect::<Vec<_>>();

        let base_pacing = self
            .repository
            .list_pacing_trackers_by_project_and_branch(&project.id, &input.base_branch_id)
            .await?;
        let compare_pacing = self
            .repository
            .list_pacing_trackers_by_project_and_branch(&project.id, &input.compare_branch_id)
            .await?;
        let base_pacing_map: BTreeMap<String, &_> = base_pacing
            .iter()
            .map(|t| (t.character_arc_id.clone(), t))
            .collect();
        let compare_pacing_map: BTreeMap<String, &_> = compare_pacing
            .iter()
            .map(|t| (t.character_arc_id.clone(), t))
            .collect();
        let pacing_keys: BTreeSet<_> = base_pacing_map
            .keys()
            .chain(compare_pacing_map.keys())
            .cloned()
            .collect();
        let pacing_diffs = pacing_keys
            .into_iter()
            .filter_map(|key| {
                let base = base_pacing_map.get(&key);
                let compare = compare_pacing_map.get(&key);
                if let (Some(base), Some(compare)) = (base, compare)
                    && (base.current_progress - compare.current_progress).abs() < f64::EPSILON
                    && base.status == compare.status
                {
                    return None;
                }
                Some(PacingDiffItem {
                    character_arc_id: key,
                    tracker_id: compare
                        .map(|t| t.id.clone())
                        .or_else(|| base.map(|t| t.id.clone()))
                        .unwrap_or_default(),
                    base_progress: base.map(|t| t.current_progress),
                    compare_progress: compare.map(|t| t.current_progress),
                    base_status: base.map(|t| t.status.clone()),
                    compare_status: compare.map(|t| t.status.clone()),
                })
            })
            .collect::<Vec<_>>();

        Ok(DiffBranchesOutput {
            base_branch: crate::format::branch_summary(
                &base_branch,
                project.active_branch_id.as_deref(),
            ),
            compare_branch: crate::format::branch_summary(
                &compare_branch,
                project.active_branch_id.as_deref(),
            ),
            narrative_impact_summary: summarize_branch_impact(
                &scene_diffs,
                &character_state_diffs,
                &relationship_diffs,
                &pacing_diffs,
            ),
            scene_diffs,
            character_state_diffs,
            relationship_diffs,
            pacing_diffs,
        })
    }

    /// Merge a feature branch into the target, defaulting to this project's
    /// main branch. Direct merges report and skip conflicting scene positions
    /// while applying the remaining changes.
    pub async fn merge_branch(&self, input: MergeBranchInput) -> Result<MergeBranchOutput> {
        self.merge_branch_with_policy(input, MergePolicy::AllowReportedSceneConflicts)
            .await
    }

    pub(super) async fn merge_branch_with_policy(
        &self,
        input: MergeBranchInput,
        policy: MergePolicy,
    ) -> Result<MergeBranchOutput> {
        let project_id = input.project_id.clone();
        let (output, accepted_revisions) = self
            .repository
            .pool()
            .application_transaction(true, || async {
                let plan = self.plan_branch_merge(input, policy).await?;
                let accepted_revisions = self.apply_branch_merge(&project_id, &plan).await?;
                if matches!(policy, MergePolicy::RequireClean) {
                    let target = &plan.output.target_branch_id;
                    let project = self
                        .repository
                        .switch_active_branch(&project_id, target)
                        .await?;
                    anyhow::ensure!(
                        project.active_branch_id.as_deref() == Some(target.as_str()),
                        "selected alternative did not switch the active branch to {target}"
                    );
                }
                self.verify_merged_scenes(&project_id, &plan).await?;
                self.verify_merged_canon(&project_id, &plan).await?;
                Ok((plan.output, accepted_revisions))
            })
            .await?;

        // Use the accepted writer snapshots even if a later edit is already live.
        for scene in &accepted_revisions {
            self.publish_accepted_scene_revision(scene).await;
        }
        Ok(output)
    }

    async fn plan_branch_merge(
        &self,
        input: MergeBranchInput,
        policy: MergePolicy,
    ) -> Result<MergePlan> {
        let project = self.repository.get_project(&input.project_id).await?;

        // Per-project main lookup. We need this for both:
        //   * defaulting target_branch_id when the caller omits it
        //   * deciding whether a target_branch_id IS the project's main
        //     (the conflict detector uses that to skip the main-fallback)
        let main_branch = self
            .repository
            .list_branches_by_project(&project.id)
            .await?
            .into_iter()
            .find(|b| b.name == "main")
            .ok_or_else(|| {
                anyhow::anyhow!(
                    "project {} has no main branch; cannot resolve merge target",
                    project.id
                )
            })?;

        let target_branch_id = input
            .target_branch_id
            .clone()
            .unwrap_or_else(|| main_branch.id.clone());

        if input.merge_type != "fast_forward" && input.merge_type != "squash" {
            anyhow::bail!("unsupported merge type: {}", input.merge_type);
        }

        let source_branch = self.repository.get_branch(&input.source_branch_id).await?;
        let target_branch = self.repository.get_branch(&target_branch_id).await?;
        for branch in [&source_branch, &target_branch] {
            if branch
                .project_id
                .as_deref()
                .is_some_and(|id| id != project.id)
            {
                anyhow::bail!(
                    "branch {} does not belong to project {}",
                    branch.id,
                    project.id
                );
            }
        }

        let mut source_scenes = self
            .repository
            .list_scenes_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?;
        let target_local_scenes = self
            .repository
            .list_scenes_by_project_and_branch(&project.id, &target_branch_id)
            .await?;
        // Skip the main-fallback fetch when the target IS the main branch.
        let main_scenes = if target_branch_id == main_branch.id {
            Vec::new()
        } else {
            self.repository
                .list_scenes_by_project_and_branch(&project.id, &main_branch.id)
                .await?
        };
        let target_local_scene_map: BTreeMap<(i32, i32, i32), &_> = target_local_scenes
            .iter()
            .map(|s| ((s.book_number, s.chapter_number, s.scene_order), s))
            .collect();
        let main_scene_map: BTreeMap<(i32, i32, i32), &_> = main_scenes
            .iter()
            .map(|s| ((s.book_number, s.chapter_number, s.scene_order), s))
            .collect();

        let conflicts = detect_merge_scene_conflicts(
            &source_scenes,
            &source_branch,
            &target_branch_id,
            &main_branch.id,
            &target_local_scene_map,
            &main_scene_map,
        );
        if matches!(policy, MergePolicy::RequireClean)
            && let Some(conflict) = conflicts.first()
        {
            anyhow::bail!(
                "select_alternative is blocked by an unresolved scene conflict at {}:{}:{}",
                conflict.book_number,
                conflict.chapter_number,
                conflict.scene_order,
            );
        }
        let conflict_positions: BTreeSet<(i32, i32, i32)> = conflicts
            .iter()
            .map(|c| (c.book_number, c.chapter_number, c.scene_order))
            .collect();

        source_scenes.retain(|scene| {
            !conflict_positions.contains(&(
                scene.book_number,
                scene.chapter_number,
                scene.scene_order,
            ))
        });
        let mut source_states: Vec<_> = self
            .repository
            .list_character_state_history_for_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|s| s.branch_id == input.source_branch_id)
            .collect();
        let source_relationships: Vec<_> = self
            .repository
            .list_relationships_by_branch(&input.source_branch_id)
            .await?
            .into_iter()
            .filter(|r| r.branch_id == input.source_branch_id)
            .collect();
        let source_pacing: Vec<_> = self
            .repository
            .list_pacing_trackers_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|p| p.branch_id == input.source_branch_id)
            .collect();

        source_states.retain(|state| {
            !conflict_positions.contains(&(
                state.book_number,
                state.chapter_number,
                state.scene_order,
            ))
        });

        // Rehome physical local canon, keeping inherited rows in place.
        let source_local_rule_ids: Vec<String> = self
            .repository
            .list_world_rules_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|rule| rule.branch_id == input.source_branch_id)
            .map(|rule| rule.id)
            .collect();

        // Effective fact reads can collapse evolution to the latest value.
        // Include the history and keep explicit supersession links intact.
        let canonical_fact_ids: Vec<String> = self
            .repository
            .list_canonical_facts_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|fact| {
                fact.branch_id == input.source_branch_id
                    && (fact.superseded_by.is_none() || fact.scope == "evolving")
            })
            .map(|f| f.id)
            .collect();

        let source_promises = self
            .repository
            .list_narrative_promises_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?;
        let promise_ids = source_promises
            .iter()
            .filter(|promise| promise.branch_id == input.source_branch_id)
            .map(|promise| promise.id.clone())
            .collect();

        let timeline_ids: Vec<String> = self
            .repository
            .list_timeline_events_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|e| e.branch_id == input.source_branch_id)
            .map(|e| e.id)
            .collect();

        let knowledge_ids: Vec<String> = self
            .repository
            .list_knowledge_facts_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|k| k.branch_id == input.source_branch_id)
            .map(|k| k.id)
            .collect();

        let arc_ids: Vec<String> = self
            .repository
            .list_character_arcs_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|a| a.branch_id == input.source_branch_id)
            .map(|a| a.id)
            .collect();

        // Copy schemes by measure and rehome quantity states by ID.
        let quantity_schemes = self
            .repository
            .list_project_quantity_schemes(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|s| s.branch_id == input.source_branch_id)
            .collect();
        let quantity_state_ids: Vec<String> = self
            .repository
            .list_quantity_states_by_project_and_branch(&project.id, &input.source_branch_id)
            .await?
            .into_iter()
            .filter(|state| state.branch_id == input.source_branch_id)
            .map(|state| state.id)
            .collect();

        Ok(MergePlan {
            output: MergeBranchOutput {
                source_branch_id: input.source_branch_id,
                target_branch_id,
                merge_type: input.merge_type,
                applied_scenes: source_scenes.len(),
                applied_character_states: source_states
                    .iter()
                    .map(|s| {
                        (
                            &s.character_id,
                            s.book_number,
                            s.chapter_number,
                            s.scene_order,
                        )
                    })
                    .collect::<BTreeSet<_>>()
                    .len(),
                applied_relationships: source_relationships.len(),
                applied_pacing_trackers: source_pacing.len(),
                has_conflicts: !conflicts.is_empty(),
                conflicts,
            },
            scenes: source_scenes,
            states: source_states,
            relationships: source_relationships,
            pacing: source_pacing,
            world_rule_ids: source_local_rule_ids,
            canon_ids: [
                ("canonical_fact", canonical_fact_ids),
                ("narrative_promise", promise_ids),
                ("timeline_event", timeline_ids),
                ("knowledge_fact", knowledge_ids),
                ("character_arc", arc_ids),
            ],
            source_promise_ids: source_promises
                .into_iter()
                .map(|promise| promise.id)
                .collect(),
            quantity_schemes,
            quantity_state_ids,
        })
    }

    async fn apply_branch_merge(&self, project_id: &str, plan: &MergePlan) -> Result<Vec<Scene>> {
        let target = &plan.output.target_branch_id;
        let accepted_revisions = self
            .repository
            .merge_branch_snapshot_with_revisions(
                project_id,
                target,
                &plan.scenes,
                &plan.states,
                &plan.relationships,
                &plan.pacing,
            )
            .await?;
        self.repository
            .merge_world_rules_to_branch(target, &plan.world_rule_ids)
            .await?;
        for (table, ids) in &plan.canon_ids {
            self.repository
                .rehome_rows_to_branch(table, target, ids)
                .await?;
        }
        self.repository
            .promote_promise_events(
                project_id,
                &plan.output.source_branch_id,
                target,
                &plan.source_promise_ids,
                &plan.scenes,
            )
            .await?;
        for stored in &plan.quantity_schemes {
            self.repository
                .upsert_project_quantity_scheme(project_id, target, &stored.scheme)
                .await?;
        }
        self.repository
            .rehome_rows_to_branch("quantity_state", target, &plan.quantity_state_ids)
            .await?;
        Ok(accepted_revisions)
    }

    async fn verify_merged_canon(&self, project_id: &str, plan: &MergePlan) -> Result<()> {
        let target = &plan.output.target_branch_id;
        for (table, ids) in plan
            .canon_ids
            .iter()
            .map(|(table, ids)| (*table, ids))
            .chain([
                ("world_rule", &plan.world_rule_ids),
                ("quantity_state", &plan.quantity_state_ids),
            ])
        {
            self.repository
                .verify_merge_owners(project_id, target, table, ids)
                .await?;
        }
        for expected in &plan.quantity_schemes {
            let actual = self
                .repository
                .get_project_quantity_scheme(project_id, target, &expected.scheme.measure)
                .await?;
            anyhow::ensure!(
                actual.is_some_and(
                    |actual| actual.branch_id == *target && actual.scheme == expected.scheme
                ),
                "merge could not verify the target quantity scheme {}",
                expected.scheme.measure,
            );
        }
        Ok(())
    }

    async fn verify_merged_scenes(&self, project_id: &str, plan: &MergePlan) -> Result<()> {
        if plan.scenes.is_empty() {
            return Ok(());
        }
        let target_scenes = self
            .repository
            .list_scenes_by_project_and_branch(project_id, &plan.output.target_branch_id)
            .await?;
        let by_position: BTreeMap<_, _> = target_scenes
            .iter()
            .map(|scene| {
                (
                    (scene.book_number, scene.chapter_number, scene.scene_order),
                    scene,
                )
            })
            .collect();
        for expected in &plan.scenes {
            let position = (
                expected.book_number,
                expected.chapter_number,
                expected.scene_order,
            );
            anyhow::ensure!(
                by_position.get(&position).is_some_and(|actual| {
                    actual.full_text == expected.full_text
                        && actual.summary == expected.summary
                        && actual.content_rating == expected.content_rating
                        && actual.tone == expected.tone
                }),
                "merge could not verify the target scene at {}:{}:{}",
                position.0,
                position.1,
                position.2,
            );
        }
        Ok(())
    }

    /// Rewind the active branch after publishing a verified pre-restore
    /// checkpoint. Search index maintenance follows the authoritative commit.
    pub async fn restore_save_point(
        &self,
        input: spindle_core::models::RestoreSavePointInput,
    ) -> Result<spindle_core::models::RestoreSavePointOutput> {
        use spindle_core::models::RestoreSavePointOutput;

        let save_point = self.repository.get_save_point(&input.save_point_id).await?;
        anyhow::ensure!(
            save_point.project_id == input.project_id,
            "save point {} does not belong to project {}",
            save_point.id,
            input.project_id
        );
        let (_, payload) = self.read_save_point_file(&save_point)?;
        let snapshot = build_branch_restore_snapshot(
            &self.repository,
            &input.project_id,
            &save_point.branch_id,
            &payload,
        )
        .await?;
        let pre_image = self
            .repository
            .capture_branch_pre_image(
                &input.project_id,
                Some(&save_point.branch_id),
                Some(&snapshot),
            )
            .await?;

        let backup_save_point_id = format!("save_point:{}", ulid::Ulid::new());
        let publication = self.publish_save_point_file(
            &pre_image,
            &backup_save_point_id,
            format!(
                "pre-restore-{}-{}",
                slugify_filename_component(&save_point.name),
                chrono::Utc::now().format("%Y%m%d%H%M%S")
            ),
            Some(format!(
                "Automatic backup before restoring save point {}",
                save_point.name
            )),
        )?;
        self.repository
            .register_save_point_publication(&pre_image, &publication)
            .await?;
        let project_id = input.project_id;
        let branch_id = save_point.branch_id;
        let restored_tables = count_restore_tables(&snapshot);
        let restored_records = count_restore_records(&snapshot);
        let repo = self.repository.clone();
        let rewind_project = project_id.clone();
        let rewind_branch = branch_id.clone();
        let backup_id = backup_save_point_id.clone();
        // Once queued, the SQLite writer can commit even if this request is
        // cancelled. Keep its post-commit refresh with the owned task.
        let status = tokio::spawn(async move {
            let documents = repo.apply_branch_restore(&pre_image, &snapshot, Some(&publication)).await?;
            let status = match repo.refresh_rewound_search(&rewind_project, &rewind_branch, documents).await {
                Ok(()) => "restored",
                Err(error) => {
                    tracing::warn!(project_id = %rewind_project, branch_id = %rewind_branch, backup_save_point_id = %backup_id,
                        %error, "restored branch but could not rebuild its search index");
                    "restored_index_rebuild_failed"
                }
            };
            anyhow::Ok(status)
        }).await.context("wait for branch restore worker")??;
        Ok(RestoreSavePointOutput {
            save_point_id: input.save_point_id,
            branch_id,
            backup_save_point_id,
            status: status.into(),
            restored_tables,
            restored_records,
        })
    }

    /// Promote a legacy canonical fact to a typed canonical fact via the
    /// upgrade spec. The new fact supersedes the old one, preserving the
    /// canonical-fact audit chain.
    ///
    /// Schema note (v029): the `legacy_untyped` column was dropped from
    /// `canonical_fact` after the SurrealDB reference was written. The
    /// reference rejected migration when `fact.legacy_untyped == false`
    /// ("already typed"). Without the column, that pre-check has no
    /// in-schema source of truth, so the SQLite implementation forwards
    /// any unsuperseded fact through the migration and lets callers re-run
    /// `register_canonical_fact` if they want pure-typed creation. The
    /// `set_canonical_fact_legacy_untyped` call survives as a no-op shim
    /// (see `crate::sqlite::repository::set_canonical_fact_legacy_untyped`).
    pub async fn migrate_canonical_fact(
        &self,
        input: spindle_core::models::MigrateCanonicalFactInput,
    ) -> Result<spindle_core::models::MigrateCanonicalFactOutput> {
        use spindle_core::models::{
            CanonicalFactScope, MigrateCanonicalFactOutput, RegisterCanonicalFactInput,
        };

        let fact = self.repository.get_canonical_fact(&input.fact_id).await?;
        if fact.superseded_by.is_some() {
            anyhow::bail!("canonical fact {} is already superseded", input.fact_id);
        }

        let active_branch = self.repository.get_active_branch(&fact.project_id).await?;
        if fact.branch_id != active_branch.id {
            anyhow::bail!(
                "canonical fact {} is not on the project's active branch",
                input.fact_id
            );
        }

        let subject_id = input
            .upgrade_spec
            .subject_id
            .clone()
            .or_else(|| fact.subject_id.clone());
        let aliases = if input.upgrade_spec.aliases.is_empty() {
            fact.aliases.clone()
        } else {
            input.upgrade_spec.aliases.clone()
        };
        let scope = input
            .upgrade_spec
            .scope
            .clone()
            .or(match fact.scope.as_str() {
                "invariant" => Some(CanonicalFactScope::Invariant),
                "evolving" => Some(CanonicalFactScope::Evolving),
                "conditional" => Some(CanonicalFactScope::Conditional),
                _ => None,
            });
        let valid_from = input
            .upgrade_spec
            .valid_from
            .clone()
            .or_else(|| fact.valid_from.as_ref().map(|p| p.clone().into_core()));
        let valid_until = input
            .upgrade_spec
            .valid_until
            .clone()
            .or_else(|| fact.valid_until.as_ref().map(|p| p.clone().into_core()));

        let migrated = self
            .register_canonical_fact(RegisterCanonicalFactInput {
                project_id: fact.project_id.clone(),
                scene_id: fact.scene_id.clone(),
                book_number: fact.book_number,
                chapter_number: fact.chapter_number,
                fact_type: Some("typed_fact".to_string()),
                key: Some(input.upgrade_spec.predicate.clone()),
                value: None,
                context: None,
                subject_table: Some(input.upgrade_spec.subject_table.clone()),
                subject_id,
                predicate: Some(input.upgrade_spec.predicate.clone()),
                value_kind: Some(input.upgrade_spec.value_kind.clone()),
                value_text: input.upgrade_spec.value_text.clone(),
                value_number: input.upgrade_spec.value_number,
                value_unit: input.upgrade_spec.value_unit.clone(),
                value_json: input.upgrade_spec.value_json.clone(),
                aliases,
                scope,
                valid_from,
                valid_until,
                legacy_untyped: Some(false),
                supersedes_fact_id: Some(input.fact_id.clone()),
                // Secrecy is a declaration-time concern; the untyped→typed
                // upgrade path does not re-declare it (Part A scope). A secret
                // fact's circle links are on knowledge_fact rows and survive the
                // upgrade independently of this re-register.
                secrecy: None,
            })
            .await?;
        // No-op against the v029+ schema (column dropped); kept for
        // contract-level parity with the SurrealDB reference.
        self.repository
            .set_canonical_fact_legacy_untyped(&input.fact_id, false)
            .await?;

        Ok(MigrateCanonicalFactOutput {
            canonical_fact_id: migrated.canonical_fact_id,
            superseded_fact_id: input.fact_id,
        })
    }
}
