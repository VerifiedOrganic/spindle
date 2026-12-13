use super::*;
use crate::format::NormalizedFact;
use crate::sqlite::error::InvalidContinuityItem;
use crate::sqlite::records::Character;
use crate::sqlite::repository::{CanonTransaction, legacy_claim, legacy_snapshot_claim};
use spindle_core::canon::*;

pub(super) fn detect_scene_fact_contradictions(
    active: &[crate::sqlite::records::CanonicalFact],
    history: &[crate::sqlite::records::CanonicalFact],
    pending: &[NormalizedFact],
    project_id: &str,
) -> Vec<crate::format::FactContradiction> {
    // Unbounded transitions occupy their own story position, including
    // corrections that also replace one explicitly named historical row.
    let evolving_keys: std::collections::BTreeSet<_> = pending
        .iter()
        .filter(|entry| {
            entry.scope == spindle_core::models::CanonicalFactScope::Evolving
                && entry.valid_from.is_none()
                && entry.valid_until.is_none()
        })
        .map(|entry| {
            crate::format::canonical_fact_identity(
                &entry.subject_table,
                entry.subject_id.as_deref(),
                &entry.predicate,
                Some(project_id),
            )
        })
        .collect();
    let mut candidates: Vec<_> = active
        .iter()
        .filter(|fact| {
            !crate::sqlite::repository::is_unbounded_evolving_fact(fact)
                || !evolving_keys.contains(&crate::format::canonical_fact_identity(
                    &fact.subject_table,
                    fact.subject_id.as_deref(),
                    &fact.predicate,
                    Some(project_id),
                ))
        })
        .map(crate::format::continuity_candidate_from_canonical_fact)
        .collect();
    candidates.extend(
        history
            .iter()
            .map(crate::format::continuity_candidate_from_evolution_history),
    );
    candidates.extend(
        pending
            .iter()
            .enumerate()
            .map(|(idx, entry)| entry.candidate(Some(project_id), format!("(pending fact {idx})"))),
    );
    crate::format::detect_continuity_fact_contradictions(&candidates)
}

fn continuity_character(tx: &CanonTransaction<'_>, id: &str) -> Result<Character> {
    tx.find_character(id)?
        .ok_or_else(|| InvalidContinuityItem::CharacterNotFound(id.to_owned()).into())
}

impl SqliteSpindleService {
    /// Commit a bundle of scene-aligned canon mutations (character states,
    /// canonical facts, relationship updates) and surface any world-rule
    /// hits. Mirrors `services/mod.rs:11234..~11490` in 705b835^.
    ///
    /// Behaviour notes for the SQLite port:
    /// - World-rule scanning is wired through `scan_world_rules` (a thin
    ///   wrapper over `spindle_core::world_rules::scan_prose_for_world_rules`).
    ///   `Likely`-severity hits block the commit unless
    ///   `accept_world_rule_risks=true`.
    /// - Invalid character, fact and relationship items fail the package.
    ///   SQLite rolls back the transaction, and the caller can repair the package.
    /// - When any character state succeeded, we run a branch-wide
    ///   `resolve_validator_findings_for_validator("voice_drift")` instead
    ///   of the SurrealDB `voice_profile_affected_scene_ids` fan-out
    ///   (same simplification as `set_character_voice_profile`).
    /// - When any canonical fact succeeded, the Surreal reference calls
    ///   `resolve_validator_findings_for_scenes(&[scene_id])` for
    ///   `canonical_fact_prose_drift`; we mirror that.
    ///
    /// - After all per-entry mutations land, the Phase-4 validator
    ///   registry is re-run for this scene (cache bypassed) and the
    ///   results populate `findings_summary`.
    pub async fn commit_scene_changes(
        &self,
        input: spindle_core::models::CommitSceneChangesInput,
    ) -> Result<spindle_core::models::CommitSceneChangesOutput> {
        self.commit_scene_changes_inner(input, None, Vec::new(), async {})
            .await
    }

    pub async fn commit_authoring_scene_changes(
        &self,
        input: spindle_core::models::CommitSceneChangesInput,
        guard: crate::sqlite::repository::AuthoringArtifactGuard,
    ) -> Result<spindle_core::models::CommitSceneChangesOutput> {
        self.commit_authoring_scene_changes_with_preserved_relationships(input, guard, Vec::new())
            .await
    }

    pub async fn commit_authoring_scene_changes_with_preserved_relationships(
        &self,
        input: spindle_core::models::CommitSceneChangesInput,
        guard: crate::sqlite::repository::AuthoringArtifactGuard,
        preserved_relationship_pairs: Vec<(String, String)>,
    ) -> Result<spindle_core::models::CommitSceneChangesOutput> {
        self.commit_authoring_scene_changes_with_hook(
            input,
            guard,
            preserved_relationship_pairs,
            async {},
        )
        .await
    }

    #[cfg(feature = "test-support")]
    pub async fn commit_authoring_scene_changes_after_resolution(
        &self,
        input: spindle_core::models::CommitSceneChangesInput,
        guard: crate::sqlite::repository::AuthoringArtifactGuard,
        after_branch_resolution: impl std::future::Future<Output = ()> + Send,
    ) -> Result<spindle_core::models::CommitSceneChangesOutput> {
        self.commit_authoring_scene_changes_with_hook(
            input,
            guard,
            Vec::new(),
            after_branch_resolution,
        )
        .await
    }

    async fn commit_authoring_scene_changes_with_hook(
        &self,
        input: spindle_core::models::CommitSceneChangesInput,
        guard: crate::sqlite::repository::AuthoringArtifactGuard,
        preserved_relationship_pairs: Vec<(String, String)>,
        after_branch_resolution: impl std::future::Future<Output = ()> + Send,
    ) -> Result<spindle_core::models::CommitSceneChangesOutput> {
        anyhow::ensure!(
            input.scene_id == guard.scene_id && input.project_id == guard.target.project_id,
            "continuity request does not match the selected authoring scene"
        );
        let _receipt_lock = self
            .repository
            .lock_authoring_continuity_receipt(&guard)
            .await?;
        self.commit_scene_changes_inner(
            input,
            Some(guard),
            preserved_relationship_pairs,
            after_branch_resolution,
        )
        .await
    }

    async fn commit_scene_changes_inner(
        &self,
        input: spindle_core::models::CommitSceneChangesInput,
        artifact_guard: Option<crate::sqlite::repository::AuthoringArtifactGuard>,
        preserved_relationship_pairs: Vec<(String, String)>,
        after_branch_resolution: impl std::future::Future<Output = ()> + Send,
    ) -> Result<spindle_core::models::CommitSceneChangesOutput> {
        use spindle_core::models::{
            CommitSceneCanonicalFactResult, CommitSceneChangesOutput,
            CommitSceneCharacterStateResult, CommitSceneRelationshipResult, WorldRuleSeverity,
        };

        let project_id = input.project_id.clone();
        let scene_id_input = input.scene_id.clone();
        let mut scene = self.repository.get_scene(&scene_id_input).await?;
        if scene.project_id != project_id {
            let error = anyhow::anyhow!("scene does not belong to the requested project");
            return Err(self
                .append_tool_error_activity(
                    &project_id,
                    &scene.branch_id,
                    "commit_scene_changes",
                    Some("scene"),
                    Some(&scene.id),
                    error,
                )
                .await);
        }

        // A supervised commit validates and writes the branch pinned by its
        // guard. A direct commit can target a descendant inheriting the scene.
        scene.branch_id = match artifact_guard.as_ref() {
            Some(guard) => guard.target.branch_id.clone(),
            None => {
                self.repository
                    .resolve_effective_scene_branch(&project_id, &scene.branch_id)
                    .await?
            }
        };
        after_branch_resolution.await;

        let scene_id = scene.id.clone();

        let world_rule_hits = self
            .scan_world_rules(&project_id, &scene.branch_id, &scene.full_text)
            .await?;

        // Only Likely hits (pattern match + violation context in surrounding
        // prose) block the commit. Possible hits are returned in the response
        // for caller visibility but do not require an override.
        let blocking_hits: Vec<&spindle_core::models::WorldRuleHit> = world_rule_hits
            .iter()
            .filter(|hit| hit.severity == WorldRuleSeverity::Likely)
            .collect();

        if !input.accept_world_rule_risks && !blocking_hits.is_empty() {
            let hit_descriptions: Vec<String> = blocking_hits
                .iter()
                .map(|hit| {
                    format!(
                        "{} (likely) at byte {}-{}: {}",
                        hit.rule_id,
                        hit.byte_range.start,
                        hit.byte_range.end,
                        hit.surrounding_text.chars().take(80).collect::<String>(),
                    )
                })
                .collect();
            anyhow::bail!(
                "commit_scene_changes blocked by {} likely world rule violation(s); \
                 set accept_world_rule_risks=true to override: {}",
                blocking_hits.len(),
                hit_descriptions.join("; ")
            );
        }

        let normalized_facts = input
            .canonical_facts
            .into_iter()
            .map(|entry| {
                NormalizedFact::try_from(entry).map_err(InvalidContinuityItem::InvalidFact)
            })
            .collect::<Result<Vec<_>, _>>()?;

        // ── Write-time continuity gate ────────────────────────────────
        // Detect canonical-fact contradictions (scope/validity-window aware,
        // including the prospective facts in this commit) and prose retcons
        // BEFORE any mutation, so unattended runs cannot silently bake in drift
        // the validators already detect.
        let continuity_gate = input
            .continuity_gate
            .unwrap_or(spindle_core::models::CommitContinuityGate::BlockErrors);
        let (blocking_continuity_findings, retcon_findings) = if continuity_gate
            == spindle_core::models::CommitContinuityGate::Off
        {
            (Vec::new(), Vec::new())
        } else {
            let (active_facts, history) = self
                .repository
                .canonical_facts_for_continuity(&project_id, &scene.branch_id)
                .await?;
            let mut findings: Vec<spindle_core::models::ConsistencyIssue> =
                    detect_scene_fact_contradictions(&active_facts, &history, &normalized_facts, &project_id)
                        .into_iter()
                        .map(|contradiction| spindle_core::models::ConsistencyIssue {
                            severity: "error".to_string(),
                            check_type: "canonical_fact_consistency".to_string(),
                            message: format!(
                                "committing this scene would leave canonical fact '{}' with conflicting active values: {}",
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
                                "supersede the outdated fact (supersedes_fact_id) or set distinct validity windows".to_string(),
                            ),
                            evidence: None,
                        })
                        .collect();
            let pending_states = pending_character_statuses(
                input
                    .character_states
                    .iter()
                    .map(|entry| (entry.character_id.as_str(), entry.changes.status.as_ref())),
            );
            let retcons = self
                .scan_retcon_findings_with_pending(&project_id, &scene, &pending_states)
                .await?;
            findings.extend(retcons.iter().map(retcon_finding_to_consistency_issue));
            (findings, retcons)
        };

        // Intra-scene temporal coherence — advisory only. Held in its own field
        // (never `blocking_continuity_findings`) and always `severity: "warning"`,
        // so a temporal finding can NEVER block a commit under any
        // `continuity_gate`, including BlockErrors. Skipped on Off to match the
        // retcon scan above.
        let temporal_findings =
            if continuity_gate == spindle_core::models::CommitContinuityGate::Off {
                Vec::new()
            } else {
                let scene_clock = self.repository.get_scene_clock(&scene.id).await?;
                scan_temporal_findings(&scene.id, &scene.full_text, scene_clock.as_ref())
            };

        if continuity_gate == spindle_core::models::CommitContinuityGate::BlockErrors
            && !input.accept_continuity_risks
        {
            let blocking: Vec<&spindle_core::models::ConsistencyIssue> =
                blocking_continuity_findings
                    .iter()
                    .filter(|issue| issue.severity == "error")
                    .collect();
            if !blocking.is_empty() {
                anyhow::bail!(
                    "commit_scene_changes blocked by {} continuity error(s); \
                     set accept_continuity_risks=true to override: {}",
                    blocking.len(),
                    blocking
                        .iter()
                        .map(|issue| issue.message.clone())
                        .collect::<Vec<_>>()
                        .join("; ")
                );
            }
        }

        let tx_project_id = project_id.clone();
        let tx_scene = scene.clone();
        let tx_character_states = input.character_states;
        let tx_relationship_updates = input.relationship_updates;
        let tx_guard = artifact_guard.clone();
        let mut initial_output = CommitSceneChangesOutput {
            scene_id: scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: Vec::new(),
            relationship_updates: Vec::new(),
            world_rule_hits,
            findings_summary: Default::default(),
            blocking_continuity_findings,
            retcon_findings,
            temporal_findings,
        };
        let (mut output, replayed, finalized) = self
            .repository
            .with_transaction(move |tx| {
                if let Some(guard) = &tx_guard
                    && let Some((output, finalized)) = guard.continuity_receipt(tx.raw_tx())?
                {
                    return Ok((output, true, finalized));
                }
                // Use the branch already checked by the continuity gate.
                let target_branch_id = tx_scene.branch_id.clone();
                let mirror_revision_id = format!("legacy:commit_scene_changes:{}", tx_scene.id);
                let mirror_placement = StoryPlacement {
                    book_number: tx_scene.book_number,
                    chapter_number: tx_scene.chapter_number,
                    scene_order: Some(tx_scene.scene_order),
                    note: None,
                };
                let mut mirror_claims: Vec<spindle_core::canon::ClaimV1> = Vec::new();
                let mut mirror_source_keys: Vec<(String, String)> = Vec::new();
                let mut character_states = Vec::with_capacity(tx_character_states.len());
                for entry in tx_character_states {
                    let character = continuity_character(tx, &entry.character_id)?;
                    anyhow::ensure!(
                        character.project_id == tx_project_id,
                        InvalidContinuityItem::CharacterOutsideProject {
                            character_id: entry.character_id.clone(),
                            project_id: tx_project_id.clone(),
                        }
                    );
                    let mirror_statuses = entry.changes.status.clone();
                    let mirror_emotional_state = entry.changes.emotional_state.clone();
                    let mirror_character_id = character.id.clone();
                    let latest_state = tx.resolve_character_state_for_branch(
                        &target_branch_id,
                        &character.id,
                        tx_scene.book_number,
                        tx_scene.chapter_number,
                        tx_scene.scene_order + 1,
                    )?;
                    let progression_delta = serde_json::to_value(&entry.changes)?;
                    let changes = entry.changes;
                    let authored_fields =
                        crate::sqlite::records::AuthoredCharacterStateFields::from(&changes);
                    let merged = CharacterStatePatch {
                        emotional_state: if changes.emotional_state.is_empty() {
                            latest_state
                                .as_ref()
                                .map(|s| s.emotional_state.clone())
                                .unwrap_or_default()
                        } else {
                            changes.emotional_state
                        },
                        goals: Some(changes.goals.unwrap_or_else(|| {
                            latest_state
                                .as_ref()
                                .map(|s| s.goals.clone())
                                .unwrap_or_default()
                        })),
                        status: Some(changes.status.unwrap_or_else(|| {
                            latest_state
                                .as_ref()
                                .map(|s| s.status.clone())
                                .unwrap_or_default()
                        })),
                        notes: Some(changes.notes.unwrap_or_else(|| {
                            latest_state
                                .as_ref()
                                .map(|s| s.notes.clone())
                                .unwrap_or_default()
                        })),
                        source_summary: changes
                            .source_summary
                            .or_else(|| {
                                latest_state.as_ref().and_then(|s| s.source_summary.clone())
                            })
                            .or_else(|| Some(format!("scene update for {}", character.name))),
                    };
                    let state = tx.append_character_state(
                        AppendCharacterStateParams {
                            project_id: tx_project_id.clone(),
                            branch_id: target_branch_id.clone(),
                            character_id: character.id.clone(),
                            scene_id: Some(tx_scene.id.clone()),
                            book_number: tx_scene.book_number,
                            chapter_number: tx_scene.chapter_number,
                            scene_order: tx_scene.scene_order,
                            patch: merged,
                        },
                        authored_fields,
                    )?;
                    let progression =
                        tx.append_progression_event(AppendProgressionEventParams {
                            project_id: tx_project_id.clone(),
                            branch_id: target_branch_id.clone(),
                            subject_table: "character".to_string(),
                            subject_id: character.id.clone(),
                            overlay_id: None,
                            kind: "character_state_commit".to_string(),
                            delta_json: progression_delta,
                            source_scene_id: Some(tx_scene.id.clone()),
                            placement: Some(StoryPlacement {
                                book_number: tx_scene.book_number,
                                chapter_number: tx_scene.chapter_number,
                                scene_order: Some(tx_scene.scene_order),
                                note: None,
                            }),
                            created_at: chrono::Utc::now(),
                        })?;
                    let mirror_claim_count_before = mirror_claims.len();
                    let snapshot_index = mirror_claims.len();
                    mirror_claims.push(legacy_snapshot_claim(
                        &tx_project_id,
                        &target_branch_id,
                        &mirror_revision_id,
                        Some(&tx_scene.id),
                        &mirror_placement,
                        &mirror_character_id,
                        format!("legacy.character_state.snapshot.{}", state.id),
                        &state,
                        Some(0),
                        snapshot_index,
                    )?);
                    if let Some(statuses) = &mirror_statuses {
                        for status in statuses {
                            let assertion = match status.trim().to_ascii_lowercase().as_str() {
                                "dead" | "deceased" | "status:deceased" => {
                                    ClaimAssertion::LifeStatus {
                                        status: LifeStatus::Dead,
                                    }
                                }
                                "alive" | "status:alive" => ClaimAssertion::LifeStatus {
                                    status: LifeStatus::Alive,
                                },
                                _ => ClaimAssertion::Attribute {
                                    operation: AttributeOperation::Add,
                                    key: "status".into(),
                                    value: ClaimScalar::Text {
                                        value: status.clone(),
                                    },
                                    nature: AttributeNature::Unknown,
                                },
                            };
                            let index = mirror_claims.len();
                            mirror_claims.push(legacy_claim(
                                &tx_project_id,
                                &target_branch_id,
                                &mirror_revision_id,
                                Some(&tx_scene.id),
                                &mirror_placement,
                                ClaimEntity::Resolved {
                                    id: mirror_character_id.clone(),
                                },
                                assertion,
                                Some(0),
                                index,
                            ));
                        }
                    }
                    for (key, value) in &mirror_emotional_state {
                        let text = match value {
                            serde_json::Value::String(text) => text.clone(),
                            other => other.to_string(),
                        };
                        let index = mirror_claims.len();
                        mirror_claims.push(legacy_claim(
                            &tx_project_id,
                            &target_branch_id,
                            &mirror_revision_id,
                            Some(&tx_scene.id),
                            &mirror_placement,
                            ClaimEntity::Resolved {
                                id: mirror_character_id.clone(),
                            },
                            ClaimAssertion::Attribute {
                                operation: AttributeOperation::Set,
                                key: format!("emotional.{key}"),
                                value: ClaimScalar::Text { value: text },
                                nature: AttributeNature::Evolving,
                            },
                            Some(0),
                            index,
                        ));
                    }
                    if mirror_claims.len() > mirror_claim_count_before {
                        mirror_source_keys.push(("character_state".to_string(), state.id.clone()));
                        mirror_source_keys
                            .push(("progression_event".to_string(), progression.id.clone()));
                    }
                    character_states.push(CommitSceneCharacterStateResult {
                        character_id: entry.character_id,
                        state_id: Some(state.id),
                        error: None,
                    });
                }

                let mut canonical_facts = Vec::with_capacity(normalized_facts.len());
                for entry in normalized_facts {
                    let prior_evolving = if entry.is_auto_superseding_evolving() {
                        let identity = crate::format::canonical_fact_identity(
                            &entry.subject_table,
                            entry.subject_id.as_deref(),
                            &entry.predicate,
                            Some(&tx_project_id),
                        );
                        tx.effective_facts_at(&tx_project_id, &target_branch_id, &mirror_placement)?
                            .into_iter()
                            .find(|fact| {
                                crate::sqlite::repository::is_unbounded_evolving_fact(fact)
                                    && crate::format::canonical_fact_identity(
                                        &fact.subject_table,
                                        fact.subject_id.as_deref(),
                                        &fact.predicate,
                                        Some(&tx_project_id),
                                    ) == identity
                            })
                            .map(|fact| fact.id)
                    } else {
                        None
                    };
                    let fact = tx.create_canonical_fact_with_correction(
                        entry.create_params(&tx_scene),
                        entry.supersedes_fact_id.as_deref(),
                    )?;
                    tx.append_canonical_fact_mirror_claims(
                        &fact,
                        &mirror_revision_id,
                        &mirror_placement,
                        &mut mirror_claims,
                        &mut mirror_source_keys,
                    )?;
                    let superseded_fact_id = entry.supersedes_fact_id.or(prior_evolving);
                    canonical_facts.push(CommitSceneCanonicalFactResult {
                        fact_type: entry.fact_type,
                        key: entry.key,
                        canonical_fact_id: Some(fact.id),
                        superseded_fact_id,
                        error: None,
                    });
                }

                let keep_pairs: Vec<_> = tx_relationship_updates
                    .iter()
                    .map(|entry| (entry.character_a_id.clone(), entry.character_b_id.clone()))
                    .chain(preserved_relationship_pairs)
                    .collect();
                tx.reconcile_continuity_package_relationships(
                    &target_branch_id,
                    &tx_scene.id,
                    &keep_pairs,
                )?;

                let mut relationship_updates = Vec::with_capacity(tx_relationship_updates.len());
                for entry in tx_relationship_updates {
                    let source_character = continuity_character(tx, &entry.character_a_id)?;
                    let target_character = continuity_character(tx, &entry.character_b_id)?;
                    anyhow::ensure!(
                        source_character.project_id == target_character.project_id,
                        InvalidContinuityItem::RelationshipOutsideProject
                    );
                    anyhow::ensure!(
                        tx_scene.project_id == source_character.project_id,
                        InvalidContinuityItem::RelationshipOutsideSceneProject
                    );
                    let rel_input = spindle_core::models::UpdateRelationshipInput {
                        character_a_id: entry.character_a_id.clone(),
                        character_b_id: entry.character_b_id.clone(),
                        trust_delta: Some(entry.trust_delta),
                        tension_delta: Some(entry.tension_delta),
                        reason: entry.reason,
                        scene_id: Some(tx_scene.id.clone()),
                        ..Default::default()
                    };
                    let rel = tx.update_relationship(
                        &target_branch_id,
                        &rel_input,
                        "continuity_package",
                    )?;
                    let index = mirror_claims.len();
                    mirror_claims.push(legacy_claim(
                        &tx_project_id,
                        &target_branch_id,
                        &format!(
                            "{mirror_revision_id}:relationship:{}:{}",
                            entry.character_a_id, entry.character_b_id
                        ),
                        Some(&tx_scene.id),
                        &mirror_placement,
                        ClaimEntity::Resolved {
                            id: rel.in_id.clone(),
                        },
                        ClaimAssertion::Relationship {
                            operation: RelationshipOperation::Delta,
                            other: ClaimEntity::Resolved {
                                id: rel.out_id.clone(),
                            },
                            trust: entry.trust_delta,
                            tension: entry.tension_delta,
                        },
                        Some(0),
                        index,
                    ));
                    let snapshot_index = mirror_claims.len();
                    mirror_claims.push(legacy_snapshot_claim(
                        &tx_project_id,
                        &target_branch_id,
                        &format!(
                            "{mirror_revision_id}:relationship:{}:{}",
                            rel.in_id, rel.out_id
                        ),
                        Some(&tx_scene.id),
                        &mirror_placement,
                        &rel.in_id,
                        format!("legacy.relates_to.{}|{}", rel.in_id, rel.out_id),
                        &rel,
                        Some(0),
                        snapshot_index,
                    )?);
                    mirror_source_keys.push((
                        "relates_to".to_string(),
                        format!("{}|{}|{}", rel.branch_id, rel.in_id, rel.out_id),
                    ));
                    mirror_source_keys.push((
                        "relationship_scene_delta".to_string(),
                        format!(
                            "{}|{}|{}|{}|{}",
                            rel.branch_id, rel.in_id, rel.out_id, tx_scene.id, "continuity_package"
                        ),
                    ));
                    relationship_updates.push(CommitSceneRelationshipResult {
                        character_a_id: entry.character_a_id,
                        character_b_id: entry.character_b_id,
                        relationship_id: Some(format!(
                            "relates_to:{}:{}:{}",
                            rel.branch_id, rel.in_id, rel.out_id
                        )),
                        trust: Some(rel.trust),
                        tension: Some(rel.tension),
                        error: None,
                    });
                }

                if !character_states.is_empty() {
                    tx.resolve_validator_findings_for_validator(
                        &tx_project_id,
                        &target_branch_id,
                        PhaseFourCacheId::VoiceDrift.as_str(),
                    )?;
                }
                if !canonical_facts.is_empty() {
                    tx.resolve_validator_findings_for_validator(
                        &tx_project_id,
                        &target_branch_id,
                        PhaseFourCacheId::CanonicalFactProseDrift.as_str(),
                    )?;
                    tx.resolve_validator_findings_for_scenes(
                        &target_branch_id,
                        std::slice::from_ref(&tx_scene.id),
                    )?;
                }

                let mirrored = tx.mirror_canon_claims(
                    &tx_project_id,
                    &target_branch_id,
                    &mirror_revision_id,
                    Some(&tx_scene.id),
                    mirror_claims,
                )?;
                if let Some(mirrored) = mirrored {
                    tx.mark_canon_source_rows_mapped(
                        &tx_project_id,
                        &target_branch_id,
                        mirror_source_keys,
                    )?;
                    tx.mark_canonical_fact_mirror_events(&mirrored)?;
                }

                initial_output.character_states = character_states;
                initial_output.canonical_facts = canonical_facts;
                initial_output.relationship_updates = relationship_updates;
                if let Some(guard) = &tx_guard {
                    guard.record_continuity_receipt(tx.raw_tx(), &initial_output)?;
                }
                Ok((initial_output, false, false))
            })
            .await?;

        if finalized {
            return Ok(output);
        }

        // ── Phase-4 validator fan-out ───────────────────────────────
        // Re-runs the four Phase-4 validators against just the scene we
        // committed to so `findings_summary` reports the post-commit state.
        // Cache is intentionally bypassed (`use_cache = false`) because the
        // mutations above (character_state / canonical_fact / relationship)
        // may have changed the validator outcome for this scene.
        let phase_four_checks =
            requested_phase_four_validator_checks(&std::collections::BTreeSet::new());
        let findings = self
            .run_phase_four_validator_checks_for_scenes(
                &project_id,
                &scene.branch_id,
                std::slice::from_ref(&scene),
                &phase_four_checks,
                false,
            )
            .await?;
        output.findings_summary = summarize_commit_scene_findings(&findings);
        if let Some(guard) = artifact_guard {
            self.repository
                .finish_authoring_continuity_receipt(guard, &output)
                .await?;
        }

        // Best-effort session activity log: failure here doesn't fail the
        // overall commit. Matches the reference semantics.
        if !replayed
            && let Err(error) = self
                .repository
                .append_session_activity(AppendSessionActivityParams {
                    project_id: project_id.clone(),
                    branch_id: scene.branch_id.clone(),
                    kind: "scene_committed".to_string(),
                    subject_table: Some("scene".to_string()),
                    subject_id: Some(scene.id.clone()),
                    summary: format!(
                        "Committed scene changes for scene {}.{}.{}.",
                        scene.book_number, scene.chapter_number, scene.scene_order
                    ),
                    details_json: Some(serde_json::json!({
                        "scene_id": output.scene_id,
                        "book_number": scene.book_number,
                        "chapter_number": scene.chapter_number,
                        "scene_order": scene.scene_order,
                        "character_states": output.character_states.len(),
                        "canonical_facts": output.canonical_facts.len(),
                        "relationship_updates": output.relationship_updates.len(),
                    })),
                })
                .await
        {
            tracing::warn!("session activity log failed: {error}");
        }

        Ok(output)
    }

    /// Best-effort logger that records a tool-level failure in the
    /// session_activity stream and returns the original error so the
    /// caller can keep its error-propagation chain. Mirrors
    /// `append_tool_error_activity` from `services/mod.rs:350` in
    /// 705b835^.
    pub(super) async fn append_tool_error_activity(
        &self,
        project_id: &str,
        branch_id: &str,
        tool: &str,
        subject_table: Option<&str>,
        subject_id: Option<&str>,
        error: anyhow::Error,
    ) -> anyhow::Error {
        let summary = format!("tool {tool} failed: {error}");
        let _ = self
            .repository
            .append_session_activity(AppendSessionActivityParams {
                project_id: project_id.to_string(),
                branch_id: branch_id.to_string(),
                kind: format!("{tool}_failed"),
                subject_table: subject_table.map(str::to_string),
                subject_id: subject_id.map(str::to_string),
                summary,
                details_json: Some(serde_json::json!({
                    "tool": tool,
                    "error": error.to_string(),
                })),
            })
            .await;
        error
    }
}
