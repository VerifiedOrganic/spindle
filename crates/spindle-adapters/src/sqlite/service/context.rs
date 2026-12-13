use super::*;
use crate::sqlite::records::promise_status_is_closed;

mod craft;

#[cfg(test)]
tokio::task_local! {
    pub(super) static AFTER_SCENE_CONTEXT: std::sync::Arc<(tokio::sync::Notify, tokio::sync::Notify)>;
    pub(super) static AFTER_BRIEFING_PLAN: std::sync::Arc<(tokio::sync::Notify, tokio::sync::Notify)>;
    pub(super) static AFTER_CONTINUITY_SNAPSHOTS: std::sync::Arc<(tokio::sync::Notify, tokio::sync::Notify)>;
    pub(super) static BEFORE_CONTEXT_SUBJECTS: std::sync::Arc<(tokio::sync::Notify, tokio::sync::Notify)>;
}

fn writer_state_envelope_from_payload(
    format: spindle_core::models::ContextFormat,
    payload: spindle_core::models::WriterState,
) -> spindle_core::models::WriterStateEnvelope {
    let writer_state_markdown = (format == spindle_core::models::ContextFormat::Markdown)
        .then(|| crate::format::format_writer_state_markdown(&payload));
    spindle_core::models::WriterStateEnvelope {
        current: payload.current,
        next: payload.next,
        hard_constraints: payload.hard_constraints,
        subjects: payload.subjects,
        recent_scenes: payload.recent_scenes,
        open_promises_due_now: payload.open_promises_due_now,
        active_overlays: payload.active_overlays,
        drift_warnings: payload.drift_warnings,
        unsynced_local_files: payload.unsynced_local_files,
        recent_session_activity: payload.recent_session_activity,
        chapter_outline: payload.chapter_outline,
        book_outline: payload.book_outline,
        bundle_summary: payload.bundle_summary,
        omissions: payload.omissions,
        writer_state_markdown,
    }
}

impl SqliteSpindleService {
    /// Keep related context reads on one WAL view, or reuse the caller's transaction.
    async fn read_context_snapshot<T>(
        &self,
        read: impl std::future::Future<Output = Result<T>>,
    ) -> Result<T> {
        let pool = self.repository.pool();
        if pool.in_read_snapshot() || pool.in_application_transaction() {
            read.await
        } else {
            pool.read_snapshot(read).await
        }
    }

    /// Aggregate the writer's current state on a project/branch: cursor scene,
    /// hard constraints, subject snapshots, recent scenes, due promises,
    /// active system overlays, outlines, and recent session activity. Pure
    /// orchestration over `Repository` reads plus the writer-state helpers in
    /// [`crate::format`].
    ///
    /// Per-project main branches (Phase 6 reconciliation): the SurrealDB
    /// reference compared against the global `bible_branch:main` singleton.
    /// Here, the "fall back to main" semantics resolve per project — the
    /// project's branch named "main" is the fallback target. When that branch
    /// IS the requested branch, no fallback happens.
    ///
    /// `unsynced_local_files` and `drift_warnings` are populated by walking
    /// `list_scene_source_links_by_project` and running each link through
    /// `SourceBridge::evaluate_scene_divergence` — same semantics as the
    /// SurrealDB reference. Risk #7 (see migration plan) is now closed.
    pub async fn get_writer_state(
        &self,
        input: spindle_core::models::GetWriterStateInput,
    ) -> Result<spindle_core::models::WriterState> {
        use crate::format::{
            self, DEFAULT_WRITER_STATE_BUDGET_TOKENS, DEFAULT_WRITER_STATE_RECENT_ACTIVITY_LIMIT,
            DEFAULT_WRITER_STATE_RECENT_SCENE_LIMIT, DEFAULT_WRITER_STATE_SUGGESTED_SUBJECT_LIMIT,
        };
        use serde_json::json;
        use spindle_core::models::{
            BookSummary, ChapterPositionSummary, ContextBundleSummary, ContextFormat,
            HardConstraint, OutlineRef, OverlayWithTrajectory, ProjectSummary, Provenance,
            RelationshipSummary, ScenePositionSummary, SessionActivitySummary, SubjectRef,
            WriterIntent, WriterState, WriterStateCurrent, WriterStateNarrativePromiseSummary,
            WriterStateNext, WriterStateSubjectSnapshot,
        };

        let format_fmt = input.format.unwrap_or(ContextFormat::Markdown);
        let token_budget = input
            .budget_tokens
            .unwrap_or(DEFAULT_WRITER_STATE_BUDGET_TOKENS);
        let include_subjects = input.include_subjects.unwrap_or(true);
        let include_recent_activity = input.include_recent_activity.unwrap_or(true);
        let recent_activity_limit = input
            .recent_activity_limit
            .unwrap_or(DEFAULT_WRITER_STATE_RECENT_ACTIVITY_LIMIT);

        let project = self.repository.get_project(&input.project_id).await?;
        let active_branch = self.repository.get_active_branch(&project.id).await?;

        let branch = match input.branch_id.as_deref() {
            Some(branch_id) => {
                let branch = self.repository.get_branch(branch_id).await?;
                if branch.project_id.as_deref() != Some(project.id.as_str()) {
                    anyhow::bail!(
                        "branch {branch_id} does not belong to project {}",
                        project.id
                    );
                }
                branch
            }
            None => active_branch.clone(),
        };
        let branch_id = branch.id.clone();

        let writer_position = self
            .repository
            .get_writer_position(&project.id, &branch_id)
            .await?;

        let scenes = self
            .repository
            .list_scenes_resolved_for_branch(&project.id, &branch_id)
            .await?;

        let cursor_scene = match input.at_scene_id.as_deref() {
            Some(scene_id) => {
                let scene = self.repository.get_scene(scene_id).await?;
                if scene.project_id != project.id
                    || !scenes.iter().any(|candidate| candidate.id == scene.id)
                {
                    anyhow::bail!(
                        "scene {scene_id} does not belong to the requested project branch"
                    );
                }
                Some(scene)
            }
            None => {
                if let Some(position_scene_id) =
                    writer_position.as_ref().and_then(|p| p.scene_id.clone())
                {
                    match self.repository.get_scene(&position_scene_id).await {
                        Ok(scene)
                            if scene.project_id == project.id
                                && (scene.branch_id == branch_id
                                    || scenes.iter().any(|candidate| candidate.id == scene.id)) =>
                        {
                            Some(scene)
                        }
                        _ => scenes.last().cloned(),
                    }
                } else {
                    scenes.last().cloned()
                }
            }
        };
        let cursor_index = cursor_scene
            .as_ref()
            .and_then(|scene| scenes.iter().position(|candidate| candidate.id == scene.id));
        let next_scene = cursor_index
            .and_then(|index| scenes.get(index + 1))
            .cloned();

        let mut book_summary = None;
        let mut chapter_summary = None;
        let mut scene_summary = None;
        let mut last_completed_scene_summary = None;
        if let Some(scene) = cursor_scene.as_ref() {
            let book = self.repository.get_book(&scene.book_id).await?;
            let chapter = self.repository.get_chapter(&scene.chapter_id).await?;
            book_summary = Some(BookSummary {
                book_id: book.id.clone(),
                book_number: book.book_number,
                title: book.title.clone(),
            });
            chapter_summary = Some(ChapterPositionSummary {
                chapter_id: chapter.id.clone(),
                book_number: chapter.book_number,
                chapter_number: chapter.chapter_number,
                title: chapter.title.clone(),
            });
            scene_summary = Some(ScenePositionSummary {
                scene_id: scene.id.clone(),
                book_number: scene.book_number,
                chapter_number: scene.chapter_number,
                scene_order: scene.scene_order,
                summary: scene.summary.clone(),
                tone: scene.tone.clone(),
            });
            last_completed_scene_summary = cursor_index
                .and_then(|index| index.checked_sub(1))
                .and_then(|index| scenes.get(index))
                .map(|s| s.summary.clone());
        }
        if book_summary.is_none()
            && let Some(position_book_id) =
                writer_position.as_ref().and_then(|p| p.book_id.as_ref())
            && let Ok(book) = self.repository.get_book(position_book_id).await
            && book.project_id == project.id
        {
            book_summary = Some(BookSummary {
                book_id: book.id.clone(),
                book_number: book.book_number,
                title: book.title.clone(),
            });
        }
        if chapter_summary.is_none()
            && let Some(position_chapter_id) =
                writer_position.as_ref().and_then(|p| p.chapter_id.as_ref())
            && let Ok(chapter) = self.repository.get_chapter(position_chapter_id).await
            && chapter.project_id == project.id
        {
            chapter_summary = Some(ChapterPositionSummary {
                chapter_id: chapter.id.clone(),
                book_number: chapter.book_number,
                chapter_number: chapter.chapter_number,
                title: chapter.title.clone(),
            });
        }
        if scene_summary.is_none()
            && let Some(position_scene_id) =
                writer_position.as_ref().and_then(|p| p.scene_id.as_ref())
            && let Ok(scene) = self.repository.get_scene(position_scene_id).await
            && scene.project_id == project.id
            && (scene.branch_id == branch_id
                || scenes.iter().any(|candidate| candidate.id == scene.id))
        {
            scene_summary = Some(ScenePositionSummary {
                scene_id: scene.id.clone(),
                book_number: scene.book_number,
                chapter_number: scene.chapter_number,
                scene_order: scene.scene_order,
                summary: scene.summary.clone(),
                tone: scene.tone.clone(),
            });
        }

        let world_rules = self
            .repository
            .list_world_rules_by_project_and_branch(&project.id, &branch_id)
            .await?;
        let mut hard_constraints = world_rules
            .into_iter()
            .map(|rule| HardConstraint {
                id: rule.rule_name,
                statement: rule.description,
            })
            .collect::<Vec<_>>();

        // Economy price facts: surface current named prices in the re-anchor
        // packet so the writer (and the authoring loop) stay consistent with the
        // economy. No-op for projects with no economies / no price facts.
        {
            use spindle_core::models::StoryPlacement;
            use spindle_core::subject::{Subject, SubjectTable};

            let economy_placement = cursor_scene
                .as_ref()
                .map(|scene| StoryPlacement {
                    book_number: scene.book_number,
                    chapter_number: scene.chapter_number,
                    scene_order: Some(scene.scene_order),
                    note: None,
                })
                .unwrap_or(StoryPlacement {
                    book_number: i32::MAX,
                    chapter_number: i32::MAX,
                    scene_order: Some(i32::MAX),
                    note: None,
                });
            let economy_subjects: Vec<Subject> = self
                .repository
                .list_economies_by_project_and_branch(&project.id, &branch_id)
                .await?
                .into_iter()
                .filter(|economy| economy.archived_at.is_none())
                .filter_map(|economy| Subject::new(SubjectTable::Economy, economy.id).ok())
                .collect();
            if !economy_subjects.is_empty() {
                let economy_facts = self
                    .repository
                    .list_canonical_facts_for_subjects(
                        &project.id,
                        &branch_id,
                        &economy_subjects,
                        &economy_placement,
                    )
                    .await?;
                hard_constraints.extend(
                    economy_facts
                        .iter()
                        .map(format::canonical_fact_hard_constraint),
                );
            }
        }

        let characters = self
            .repository
            .list_characters_by_project_and_branch(&project.id, &branch_id)
            .await?;
        let character_ids: Vec<String> = characters.iter().map(|c| c.id.clone()).collect();
        let relationships = if character_ids.is_empty() {
            Vec::new()
        } else {
            self.repository
                .list_relationships_for_characters(&branch_id, &character_ids)
                .await?
        };

        let subjects = if include_subjects {
            let cursor_position = cursor_scene
                .as_ref()
                .map(|scene| (scene.book_number, scene.chapter_number, scene.scene_order));
            let mut subject_snapshots = Vec::new();
            for character in &characters {
                let state =
                    if let Some((book_number, chapter_number, scene_order)) = cursor_position {
                        self.repository
                            .resolve_character_state_for_branch(
                                &branch_id,
                                &character.id,
                                book_number,
                                chapter_number,
                                scene_order + 1,
                            )
                            .await
                            .ok()
                            .flatten()
                    } else {
                        None
                    };
                let relationship_summaries = relationships
                    .iter()
                    .filter(|rel| rel.in_id == character.id || rel.out_id == character.id)
                    .map(|rel| RelationshipSummary {
                        // The SQLite RelatesTo has no surrogate id (composite
                        // primary key (in, out, branch_id)). Build a stable
                        // synthetic id so callers can refer to the edge.
                        relationship_id: format!(
                            "relationship:{}:{}:{}",
                            rel.in_id, rel.out_id, rel.branch_id
                        ),
                        source_character_id: rel.in_id.clone(),
                        target_character_id: rel.out_id.clone(),
                        relationship_type: rel.relationship_type.clone(),
                        trust: rel.trust,
                        tension: rel.tension,
                        dynamics: rel.dynamics.clone(),
                    })
                    .collect::<Vec<_>>();
                subject_snapshots.push(WriterStateSubjectSnapshot {
                    subject: SubjectRef {
                        subject_id: character.id.clone(),
                        kind: "character".to_string(),
                        name: character.name.clone(),
                    },
                    summary: character.summary.clone(),
                    role: Some(character.role.clone()),
                    status: state.map(|s| s.status).unwrap_or_default(),
                    relationships: relationship_summaries,
                });
            }
            subject_snapshots
        } else {
            Vec::new()
        };

        let suggested_subjects = subjects
            .iter()
            .take(DEFAULT_WRITER_STATE_SUGGESTED_SUBJECT_LIMIT)
            .map(|s| s.subject.clone())
            .collect::<Vec<_>>();
        let persisted_next_focus = writer_position.as_ref().and_then(|p| p.next_focus.clone());
        let next = WriterStateNext {
            intended_focus: persisted_next_focus.or_else(|| {
                next_scene
                    .as_ref()
                    .map(|scene| {
                        format!(
                            "Draft Book {} Chapter {} Scene {}: {}",
                            scene.book_number,
                            scene.chapter_number,
                            scene.scene_order,
                            scene.summary
                        )
                    })
                    .or_else(|| {
                        cursor_scene.as_ref().map(|scene| {
                            format!(
                                "Continue Book {} Chapter {} from Scene {}",
                                scene.book_number, scene.chapter_number, scene.scene_order
                            )
                        })
                    })
            }),
            outline_section_ref: next_scene.as_ref().map(|scene| OutlineRef {
                chapter_id: Some(scene.chapter_id.clone()),
                scene_order: Some(scene.scene_order),
                label: format!(
                    "book {} chapter {} scene {}",
                    scene.book_number, scene.chapter_number, scene.scene_order
                ),
            }),
            suggested_subjects,
        };

        let recent_scenes = if let Some(scene) = cursor_scene.as_ref() {
            let mut recent = self
                .repository
                .list_recent_scenes_by_project_and_branch(
                    &project.id,
                    &branch_id,
                    scene.book_number,
                    scene.chapter_number,
                    scene.scene_order + 1,
                    DEFAULT_WRITER_STATE_RECENT_SCENE_LIMIT,
                )
                .await?;
            if recent
                .last()
                .map(|candidate| candidate.id != scene.id)
                .unwrap_or(true)
            {
                recent.push(scene.clone());
            }
            recent
                .into_iter()
                .rev()
                .take(DEFAULT_WRITER_STATE_RECENT_SCENE_LIMIT)
                .collect::<Vec<_>>()
                .into_iter()
                .rev()
                .map(format::writer_state_recent_scene_summary)
                .collect()
        } else {
            Vec::new()
        };

        let open_promises_due_now = if let Some(scene) = cursor_scene.as_ref() {
            let cursor = format::story_index_from_scene(scene);
            self.repository
                .list_narrative_promise_history_by_branch(&project.id, &branch_id)
                .await?
                .into_iter()
                .filter(|scoped| scoped.promise.archived_at.is_none())
                .filter_map(|scoped| {
                    let status = scoped.status_at(cursor)?;
                    if promise_status_is_closed(status) {
                        return None;
                    }
                    let status = status.to_owned();
                    let promise = scoped.promise;
                    Some(WriterStateNarrativePromiseSummary {
                        narrative_promise_id: promise.id,
                        promise_type: promise.promise_type,
                        description: promise.description,
                        status,
                        planted_at: promise.planted_at.into_core(),
                        planned_payoff: promise.planned_payoff.map(|p| p.into_core()),
                        notes: promise.notes,
                    })
                })
                .collect()
        } else {
            Vec::new()
        };

        let active_overlays = self
            .repository
            .list_system_overlays_by_project_and_branch(&project.id, &branch_id)
            .await?
            .into_iter()
            .map(|overlay| OverlayWithTrajectory {
                overlay_id: overlay.id.clone(),
                name: overlay.system_name.clone(),
                current_value: json!({
                    "system_type": overlay.system_type,
                    "visibility": overlay.visibility,
                    "progression_currency": overlay.progression_currency,
                    "stats": overlay.stats,
                    "advancement_tiers": overlay.advancement_tiers,
                    "rules": overlay.rules,
                }),
                trajectory_delta_since_last_chapter: json!({}),
                recent_events: Vec::new(),
                provenance: Provenance {
                    source: "system_overlay".to_string(),
                    updated_at: Some(overlay.updated_at.to_rfc3339()),
                },
            })
            .collect::<Vec<_>>();

        // Risk #7 (closed): walk scene_source_link rows for any scene in
        // the cursor scene's chapter and emit divergence entries against
        // the on-disk file. Mirrors services/mod.rs:8466 in 705b835^.
        let unsynced_local_files = if let Some(scene) = cursor_scene.as_ref() {
            use spindle_core::models::UnsyncedFileEntry;
            let links = self
                .repository
                .list_scene_source_links_by_project(&project.id)
                .await?;
            let chapter_scene_map: std::collections::BTreeMap<
                String,
                &crate::sqlite::records::Scene,
            > = scenes
                .iter()
                .filter(|candidate| {
                    candidate.book_number == scene.book_number
                        && candidate.chapter_number == scene.chapter_number
                })
                .map(|s| (s.id.clone(), s))
                .collect();
            links
                .into_iter()
                .filter_map(|link| {
                    let scene = chapter_scene_map.get(&link.scene_id)?;
                    let observation =
                        crate::sqlite::source_bridge::evaluate_scene_divergence(&link, scene)?;
                    Some(UnsyncedFileEntry {
                        scene_id: scene.id.clone(),
                        source_path: link.source_path,
                        kind: observation.kind,
                        detail: observation.detail,
                    })
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let drift_warnings = unsynced_local_files
            .iter()
            .map(|entry| spindle_core::models::DriftWarning {
                code: "source_divergence".to_string(),
                message: format!("{}: {}", entry.source_path, entry.detail),
            })
            .collect::<Vec<_>>();

        let recent_session_activity = if include_recent_activity {
            self.repository
                .list_recent_session_activity(&project.id, &branch_id, recent_activity_limit as i64)
                .await?
                .into_iter()
                .map(|row| SessionActivitySummary {
                    kind: row.kind,
                    subject_table: row.subject_table,
                    subject_id: row.subject_id,
                    summary: row.summary,
                    created_at: row.created_at.to_rfc3339(),
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let chapter_outline = if let Some(scene) = cursor_scene.as_ref() {
            self.repository
                .get_chapter_outline(&scene.chapter_id, &branch_id)
                .await?
                .map(|outline| spindle_core::models::ChapterOutline {
                    chapter_id: outline.chapter_id,
                    branch_id: outline.branch_id,
                    format: outline.format,
                    content: outline.content,
                    beats: outline.beats.into_iter().map(|b| b.into_core()).collect(),
                    updated_at: outline.updated_at.to_rfc3339(),
                })
        } else {
            None
        };
        let book_outline = if let Some(scene) = cursor_scene.as_ref() {
            self.repository
                .get_book_outline(&scene.book_id, &branch_id)
                .await?
                .map(|outline| spindle_core::models::BookOutline {
                    book_id: outline.book_id,
                    branch_id: outline.branch_id,
                    format: outline.format,
                    content: outline.content,
                    updated_at: outline.updated_at.to_rfc3339(),
                })
        } else {
            None
        };
        let has_chapter_outline = chapter_outline.is_some();
        let has_book_outline = book_outline.is_some();

        let current = WriterStateCurrent {
            project: ProjectSummary {
                project_id: project.id.clone(),
                name: project.name,
                project_type: project.project_type,
                genre: project.genre,
                active_style_profile_id: project.active_style_profile_id.clone(),
            },
            branch: format::branch_summary(&branch, Some(active_branch.id.as_str())),
            book: book_summary,
            chapter: chapter_summary,
            scene: scene_summary,
            last_completed_scene_summary,
            intent: writer_position
                .as_ref()
                .map(|p| format::parse_writer_intent(&p.intent))
                .unwrap_or_else(|| {
                    if cursor_scene.is_some() {
                        WriterIntent::Drafting
                    } else {
                        WriterIntent::Idle
                    }
                }),
        };

        let mut state = WriterState {
            current,
            next,
            hard_constraints,
            subjects,
            recent_scenes,
            open_promises_due_now,
            active_overlays,
            drift_warnings,
            unsynced_local_files,
            recent_session_activity,
            chapter_outline,
            book_outline,
            bundle_summary: ContextBundleSummary {
                format: format_fmt,
                estimated_tokens: 0,
                token_budget: Some(token_budget),
                truncated: false,
                included_sections: format::writer_state_included_sections(
                    include_subjects,
                    include_recent_activity,
                    has_chapter_outline,
                    has_book_outline,
                ),
            },
            omissions: Vec::new(),
        };

        format::enforce_writer_state_budget(format_fmt, token_budget, &mut state)?;

        Ok(state)
    }

    /// Build the public `get_writer_state` tool envelope while keeping
    /// markdown rendering with the application service instead of the MCP
    /// transport adapter.
    pub async fn get_writer_state_envelope(
        &self,
        input: spindle_core::models::GetWriterStateInput,
    ) -> Result<spindle_core::models::WriterStateEnvelope> {
        use crate::format::DEFAULT_WRITER_STATE_BUDGET_TOKENS;
        use spindle_core::context_bundle::{estimate_json_tokens, estimate_text_tokens};
        use spindle_core::models::WriterState;

        let format = input
            .format
            .unwrap_or(spindle_core::models::ContextFormat::Markdown);
        let token_budget = input
            .budget_tokens
            .unwrap_or(DEFAULT_WRITER_STATE_BUDGET_TOKENS);
        // Build the unbudgeted payload once, then fit the actual envelope
        // (structured fields plus rendered markdown) to the caller's budget.
        let mut input = input;
        input.budget_tokens = Some(usize::MAX / 8);
        let mut payload = self.get_writer_state(input).await?;
        let mut measure = |state: &WriterState| {
            let mut probe = state.clone();
            // Reserve for the final estimated-token digits.
            probe.bundle_summary.estimated_tokens = usize::MAX;
            let envelope = writer_state_envelope_from_payload(format, probe);
            // MCP returns the envelope as both `content` (the JSON text) and
            // `structured_content`. The text copy is itself JSON-escaped, so
            // measure that escaped string rather than assuming 2x.
            let structured =
                serde_json::to_value(&envelope).expect("writer state envelope to json");
            let text = serde_json::to_string(&structured).expect("writer state text copy");
            let escaped_text = serde_json::to_string(&text).expect("escaped writer state text");
            estimate_json_tokens(&structured)
                .saturating_add(estimate_text_tokens(&escaped_text))
                .saturating_add(64)
        };
        crate::format::fit_writer_state_to_budget(token_budget, &mut payload, &mut measure)?;
        Ok(writer_state_envelope_from_payload(format, payload))
    }

    /// Assemble a budget-aware chapter briefing for the requested chapter,
    /// folding in the scene-context slice for the first/requested scene
    /// when enough fields are pinned down. Mirrors services/mod.rs:
    /// 9524..9890 in 705b835^. Pure projections live in `crate::format::*`;
    /// only the per-call DB orchestration (continuity sheets, scene-context
    /// callback, branch lookup) lives here.
    ///
    /// Build the pre-draft in-world-time hard constraint for a scene position:
    /// the previous scene's end clock (the expected start for this scene), this
    /// scene's own clock and elapsed gap when already stamped, and the grounding
    /// instruction to signal elapsed time. `None` when the project declares no
    /// calendar or no nearby clock carries a day. Shared by `get_scene_context`
    /// and `get_chapter_briefing` so both drafting surfaces agree.
    pub(super) async fn temporal_anchor_constraint(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
        scene_order: i32,
    ) -> Result<Option<spindle_core::models::HardConstraint>> {
        use crate::format::story_index;
        use spindle_core::models::HardConstraint;

        let Some(project_calendar) = self.repository.get_project_calendar(project_id).await? else {
            return Ok(None);
        };
        let cursor_index = story_index(book_number, chapter_number, scene_order);
        let current_clock = self
            .repository
            .latest_scene_clock_at_or_before(project_id, branch_id, cursor_index)
            .await?;
        let prior_clock = if cursor_index > 0 {
            self.repository
                .latest_scene_clock_at_or_before(project_id, branch_id, cursor_index - 1)
                .await?
        } else {
            None
        };
        // Resolve the previous scene's location name (the spatial half of the
        // anchor). Best-effort: a missing scene/location degrades to a clock-only
        // statement rather than failing context assembly.
        let prior_location = match prior_clock.as_ref() {
            Some(prior) => {
                let location_id = self
                    .repository
                    .get_scene(&prior.scene_id)
                    .await
                    .ok()
                    .and_then(|scene| scene.location_id);
                match location_id {
                    Some(id) => self.repository.get_location(&id).await.ok().map(|l| l.name),
                    None => None,
                }
            }
            None => None,
        };
        Ok(temporal_anchor_statement(
            &project_calendar.calendar,
            prior_clock.as_ref(),
            current_clock.as_ref(),
            prior_location.as_deref(),
        )
        .map(|statement| HardConstraint {
            id: "[IN-WORLD TIME]".to_string(),
            statement,
        }))
    }

    /// Divergences from the reference:
    ///   * The bundled scene-context slice inherits the same
    ///     semantic-references / explicit-draft constraint gaps already
    ///     called out on `get_scene_context`.
    pub async fn get_chapter_briefing(
        &self,
        input: spindle_core::models::GetChapterBriefingInput,
    ) -> Result<spindle_core::models::GetChapterBriefingOutput> {
        self.get_authoring_chapter_briefing(input)
            .await
            .map(|(briefing, _)| briefing)
    }

    /// Keep plan provenance from the read that supplied the briefing even when
    /// the requested context budget omits the plan from the rendered result.
    pub async fn get_authoring_chapter_briefing(
        &self,
        input: spindle_core::models::GetChapterBriefingInput,
    ) -> Result<(
        spindle_core::models::GetChapterBriefingOutput,
        spindle_core::models::AuthoringDraftPlan,
    )> {
        self.read_context_snapshot(self.get_authoring_chapter_briefing_in_snapshot(input))
            .await
    }

    async fn get_authoring_chapter_briefing_in_snapshot(
        &self,
        input: spindle_core::models::GetChapterBriefingInput,
    ) -> Result<(
        spindle_core::models::GetChapterBriefingOutput,
        spindle_core::models::AuthoringDraftPlan,
    )> {
        use crate::format::{
            CHAPTER_BRIEFING_SCENE_CONTEXT_SECTIONS, DEFAULT_CHAPTER_BRIEFING_BUDGET_TOKENS,
            DEFAULT_CHAPTER_BRIEFING_RECENT_LIMIT, MAX_CHAPTER_BRIEFING_RECENT_LIMIT,
            apply_chapter_briefing_bundle_trims, build_chapter_briefing_bundle,
            canonical_fact_hard_constraint, canonical_fact_read_model,
            fit_chapter_briefing_hard_constraints, format_chapter_briefing_markdown,
            is_hard_constraint_budget_error, recent_chapter_summaries_for_briefing,
            truncate_markdown_at_line_boundary,
        };
        use spindle_core::context_bundle::estimate_text_tokens;
        use spindle_core::models::{
            CanonicalFactReadModel, ChapterBriefingSceneSeed, ChapterPlanBriefing,
            ChapterSummaryBriefing, ContextFormat, GetChapterBriefingOutput, GetSceneContextInput,
            HardConstraint, StoryPlacement,
        };
        use spindle_core::subject::{Subject, SubjectTable};

        let format_fmt = input.format.unwrap_or(ContextFormat::Markdown);
        let budget_tokens = input
            .budget_tokens
            .or(input.token_budget)
            .unwrap_or(DEFAULT_CHAPTER_BRIEFING_BUDGET_TOKENS);

        self.repository.get_project(&input.project_id).await?;
        let active_branch = self.repository.get_active_branch(&input.project_id).await?;

        let recent_limit = input
            .recent_chapter_limit
            .unwrap_or(DEFAULT_CHAPTER_BRIEFING_RECENT_LIMIT)
            .min(MAX_CHAPTER_BRIEFING_RECENT_LIMIT);
        let recent_chapter_summaries = recent_chapter_summaries_for_briefing(
            self.repository
                .list_chapter_summaries_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?,
            input.book_number,
            input.chapter_number,
            recent_limit,
        )
        .into_iter()
        .map(|summary| ChapterSummaryBriefing {
            book_number: summary.book_number,
            chapter_number: summary.chapter_number,
            summary: summary.summary,
            key_events: summary.key_events,
            character_changes: summary.character_changes,
            relationship_shifts: summary.relationship_shifts,
            arc_advances: summary.arc_advances,
            promise_events: summary.promise_events,
        })
        .collect::<Vec<_>>();

        let chapter_plan = self
            .repository
            .list_chapter_plans_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?
            .into_iter()
            .find(|plan| {
                plan.book_number == input.book_number && plan.chapter_number == input.chapter_number
            });
        let draft_plan = chapter_plan
            .as_ref()
            .map(|plan| plan.draft_plan_identity())
            .transpose()?
            .unwrap_or(spindle_core::models::AuthoringDraftPlan::RunManifest);
        let chapter_plan = chapter_plan.map(ChapterPlanBriefing::from);

        #[cfg(test)]
        if let Ok(gate) = AFTER_BRIEFING_PLAN.try_with(std::sync::Arc::clone) {
            gate.0.notify_one();
            gate.1.notified().await;
        }

        // Hydrate the plan-targeted narrative threads (themes, conflicts, plot
        // lines, theme-connected motifs) at the briefing top level, mirroring
        // the scene-context novel layer. Empty when the chapter has no plan.
        let mut active_threads = if let Some(plan) = chapter_plan.as_ref() {
            self.assemble_active_threads(
                &input.project_id,
                &active_branch.id,
                &plan.target_theme_ids,
                &plan.target_conflict_ids,
                &plan.target_plot_line_ids,
            )
            .await?
        } else {
            Vec::new()
        };

        active_threads.extend(
            self.editorial_threads(
                &input.project_id,
                &active_branch.id,
                (input.book_number, input.chapter_number),
                None,
                None,
            )
            .await?,
        );

        let chapter_scene_orders = self
            .repository
            .list_scenes_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?
            .into_iter()
            .filter(|scene| {
                scene.book_number == input.book_number
                    && scene.chapter_number == input.chapter_number
            })
            .map(|scene| scene.scene_order)
            .collect::<Vec<_>>();

        let resolved_scene_order = input
            .scene_order
            .or_else(|| {
                chapter_plan
                    .as_ref()
                    .and_then(|plan| plan.scenes.first().map(|scene| scene.scene_order))
            })
            .or_else(|| chapter_scene_orders.first().copied());

        let resolved_character_ids = if !input.character_ids.is_empty() {
            input.character_ids.clone()
        } else if let Some(scene_order) = resolved_scene_order {
            chapter_plan
                .as_ref()
                .and_then(|plan| {
                    plan.scenes
                        .iter()
                        .find(|scene| scene.scene_order == scene_order)
                        .map(|scene| scene.character_ids.clone())
                })
                .unwrap_or_default()
        } else {
            Vec::new()
        };

        let resolved_location_id = input.location_id.clone();

        let mut missing_fields = Vec::new();
        if resolved_scene_order.is_none() {
            missing_fields.push("scene_order".to_string());
        }
        if resolved_character_ids.is_empty() {
            missing_fields.push("character_ids".to_string());
        }
        if resolved_location_id.is_none() {
            missing_fields.push("location_id".to_string());
        }

        let scene_context = if missing_fields.is_empty() {
            match self
                .get_scene_context_for_branch(
                    GetSceneContextInput {
                        project_id: input.project_id.clone(),
                        book_number: input.book_number,
                        chapter_number: input.chapter_number,
                        chapter_id: None,
                        scene_order: resolved_scene_order.expect("checked above"),
                        character_ids: resolved_character_ids.clone(),
                        max_character_count: None,
                        location_id: resolved_location_id.clone().expect("checked above"),
                        format: Some(ContextFormat::Json),
                        budget_tokens: Some(
                            input
                                .budget_tokens
                                .or(input.token_budget)
                                .unwrap_or(DEFAULT_CHAPTER_BRIEFING_BUDGET_TOKENS),
                        ),
                        token_budget: Some(
                            input
                                .budget_tokens
                                .or(input.token_budget)
                                .unwrap_or(DEFAULT_CHAPTER_BRIEFING_BUDGET_TOKENS),
                        ),
                        sections: Some(
                            CHAPTER_BRIEFING_SCENE_CONTEXT_SECTIONS
                                .iter()
                                .map(|section| section.to_string())
                                .collect(),
                        ),
                    },
                    Some(&active_branch.id),
                    None,
                )
                .await
            {
                Ok(scene_context) => Some(scene_context.output),
                Err(error) if is_hard_constraint_budget_error(&error) => None,
                Err(error) => return Err(error),
            }
        } else {
            None
        };

        let scene_seed = ChapterBriefingSceneSeed {
            scene_order: resolved_scene_order,
            character_ids: resolved_character_ids.clone(),
            location_id: resolved_location_id.clone(),
            missing_fields,
            scene_context_available: scene_context.is_some(),
        };

        // Continuity-sheet subjects: POV + requested characters + location.
        let continuity_sheets = {
            let placement = StoryPlacement {
                book_number: input.book_number,
                chapter_number: input.chapter_number,
                scene_order: resolved_scene_order,
                note: None,
            };
            let mut seen = std::collections::BTreeSet::new();
            let mut subjects: Vec<Subject> = Vec::new();
            let mut push_subject = |table: SubjectTable, subject_id: String| -> Result<()> {
                let key = format!("{}:{subject_id}", table.as_str());
                if seen.insert(key) {
                    subjects.push(
                        Subject::new(table, subject_id)
                            .map_err(|err| anyhow::anyhow!(err.to_string()))?,
                    );
                }
                Ok(())
            };

            if let Some(pov_character_id) = chapter_plan
                .as_ref()
                .and_then(|plan| plan.pov_character_id.clone())
            {
                push_subject(SubjectTable::Character, pov_character_id)?;
            }
            for character_id in &resolved_character_ids {
                push_subject(SubjectTable::Character, character_id.clone())?;
            }
            if let Some(location_id) = resolved_location_id.as_deref() {
                push_subject(SubjectTable::Location, location_id.to_string())?;
            }

            if subjects.is_empty() {
                Vec::new()
            } else {
                let (mut snapshots, voice_sources) = self
                    .repository
                    .assemble_subject_snapshots_with_voice_sources(
                        &input.project_id,
                        &active_branch.id,
                        &subjects,
                        &placement,
                        None,
                    )
                    .await?;
                #[cfg(test)]
                if let Ok(gate) = AFTER_CONTINUITY_SNAPSHOTS.try_with(std::sync::Arc::clone) {
                    gate.0.notify_one();
                    gate.1.notified().await;
                }
                if snapshots
                    .iter()
                    .any(|snapshot| snapshot.subject().table() == SubjectTable::Character)
                {
                    let scene_order = resolved_scene_order.unwrap_or(1);
                    let scenes = self
                        .repository
                        .list_scenes_resolved_for_branch(&input.project_id, &active_branch.id)
                        .await?;
                    let rating = self
                        .resolve_target_scene_rating(
                            &input.project_id,
                            &active_branch.id,
                            &scenes,
                            (input.book_number, input.chapter_number, scene_order),
                        )
                        .await?
                        .as_deref()
                        .and_then(parse_content_rating_str);
                    let cue_history = self
                        .repository
                        .list_drafting_cue_history(&input.project_id)
                        .await?;
                    let scope = craft::DraftingEvidenceScope {
                        scenes: &scenes,
                        cue_history: &cue_history,
                        position: (input.book_number, input.chapter_number, scene_order),
                        rating: rating.as_ref(),
                    };
                    let states = self
                        .repository
                        .list_character_state_history_for_branch(
                            &input.project_id,
                            &active_branch.id,
                        )
                        .await?;
                    let lineage = self
                        .repository
                        .resolve_branch_lineage(&input.project_id, &active_branch.id)
                        .await?;
                    let entry_states = scope.entry_states(&states, &lineage);
                    for snapshot in &mut snapshots {
                        let id = snapshot.subject().id();
                        let state = id.and_then(|id| entry_states.get(id));
                        let voice_source = id.and_then(|id| voice_sources.get(id));
                        let present = id.is_some_and(|id| {
                            resolved_character_ids
                                .iter()
                                .any(|character_id| character_id == id)
                        });
                        snapshot.replace_character_state(state.map(craft::snapshot_entry_state));
                        snapshot.filter_voice_profile(|profile| {
                            if present {
                                scope.snapshot_voice_profile(profile, voice_source)
                            } else {
                                None
                            }
                        });
                    }
                }
                snapshots
            }
        };

        let chapter_record = self
            .repository
            .get_chapter_by_number(&input.project_id, input.book_number, input.chapter_number)
            .await
            .ok();
        let book_record = self
            .repository
            .get_book_by_number(&input.project_id, input.book_number)
            .await
            .ok();
        let chapter_outline = if let Some(chapter) = chapter_record.as_ref() {
            self.repository
                .get_chapter_outline(&chapter.id, &active_branch.id)
                .await?
                .map(|outline| spindle_core::models::ChapterOutline {
                    chapter_id: outline.chapter_id,
                    branch_id: outline.branch_id,
                    format: outline.format,
                    content: outline.content,
                    beats: outline
                        .beats
                        .into_iter()
                        .map(|beat| beat.into_core())
                        .collect(),
                    updated_at: outline.updated_at.to_rfc3339(),
                })
        } else {
            None
        };
        let book_outline = if let Some(book) = book_record.as_ref() {
            self.repository
                .get_book_outline(&book.id, &active_branch.id)
                .await?
                .map(|outline| spindle_core::models::BookOutline {
                    book_id: outline.book_id,
                    branch_id: outline.branch_id,
                    format: outline.format,
                    content: outline.content,
                    updated_at: outline.updated_at.to_rfc3339(),
                })
        } else {
            None
        };

        let hard_constraints_from_scene_context: Option<Vec<HardConstraint>> = scene_context
            .as_ref()
            .map(|ctx| ctx.hard_constraints.clone());
        let canonical_facts_from_scene_context: Option<Vec<CanonicalFactReadModel>> = scene_context
            .as_ref()
            .map(|ctx| ctx.canonical_facts.clone());

        let (hard_constraints, canonical_facts): (
            Vec<HardConstraint>,
            Vec<CanonicalFactReadModel>,
        ) = match (
            hard_constraints_from_scene_context,
            canonical_facts_from_scene_context,
        ) {
            (Some(constraints), Some(canonical_facts)) => (constraints, canonical_facts),
            _ => {
                let rules = self
                    .repository
                    .list_world_rules_by_project_and_branch(&input.project_id, &active_branch.id)
                    .await?;
                let placement = StoryPlacement {
                    book_number: input.book_number,
                    chapter_number: input.chapter_number,
                    scene_order: resolved_scene_order,
                    note: None,
                };
                let project_wide_facts = self
                    .repository
                    .list_canonical_facts_for_project_wide(
                        &input.project_id,
                        &active_branch.id,
                        &placement,
                    )
                    .await?;
                let canonical_fact_models = project_wide_facts
                    .iter()
                    .map(canonical_fact_read_model)
                    .collect::<Vec<_>>();
                let constraints = rules
                    .into_iter()
                    .map(|rule| HardConstraint {
                        id: rule.rule_name,
                        statement: rule.description,
                    })
                    .chain(
                        project_wide_facts
                            .iter()
                            .map(canonical_fact_hard_constraint),
                    )
                    .collect::<Vec<_>>();
                (constraints, canonical_fact_models)
            }
        };

        // Ensure the temporal anchor reaches the briefing even on the fallback
        // path (no bundled scene context — e.g. no characters resolved), where
        // hard_constraints are rebuilt from world rules + facts only and would
        // otherwise drop it. The inherited path already carries it, so only add
        // when absent.
        let mut hard_constraints = hard_constraints;
        if !hard_constraints
            .iter()
            .any(|constraint| constraint.id.contains("IN-WORLD TIME"))
            && let Some(constraint) = self
                .temporal_anchor_constraint(
                    &input.project_id,
                    &active_branch.id,
                    input.book_number,
                    input.chapter_number,
                    resolved_scene_order.unwrap_or(1),
                )
                .await?
        {
            hard_constraints.insert(0, constraint);
        }

        let (hard_constraints, hard_constraints_compacted) = fit_chapter_briefing_hard_constraints(
            format_fmt,
            budget_tokens,
            input.book_number,
            input.chapter_number,
            resolved_scene_order,
            &hard_constraints,
        )?;

        let briefing_markdown = format_chapter_briefing_markdown(
            input.book_number,
            input.chapter_number,
            resolved_scene_order,
            &hard_constraints,
            &continuity_sheets,
            &recent_chapter_summaries,
            chapter_outline.as_ref(),
            book_outline.as_ref(),
            chapter_plan.as_ref(),
            &active_threads,
            scene_context.as_ref(),
            &scene_seed,
        );
        let compact_shelf_digest = scene_context
            .as_ref()
            .and_then(|context| context.compact_shelf_digest.clone());
        let mut output = GetChapterBriefingOutput {
            hard_constraints: hard_constraints.clone(),
            canonical_facts: if hard_constraints_compacted {
                Vec::new()
            } else {
                canonical_facts
            },
            continuity_sheets,
            briefing_markdown,
            recent_chapter_summaries,
            chapter_outline,
            book_outline,
            chapter_plan,
            active_threads,
            scene_seed,
            scene_context,
            compact_shelf_digest,
        };

        let mut bundle = build_chapter_briefing_bundle(
            format_fmt,
            budget_tokens,
            input.book_number,
            input.chapter_number,
            resolved_scene_order,
            &output.hard_constraints,
            &output.canonical_facts,
            &output.continuity_sheets,
            &output.recent_chapter_summaries,
            output.chapter_outline.as_ref(),
            output.book_outline.as_ref(),
            output.chapter_plan.as_ref(),
            &output.active_threads,
            output.scene_context.as_ref(),
            &output.scene_seed,
        );
        let budget_report = bundle
            .enforce_budget()
            .map_err(|err| anyhow::anyhow!(err.to_string()))?;
        apply_chapter_briefing_bundle_trims(
            &budget_report.truncated_section_ids,
            &mut output.canonical_facts,
            &mut output.continuity_sheets,
            &mut output.recent_chapter_summaries,
            &mut output.chapter_outline,
            &mut output.book_outline,
            &mut output.chapter_plan,
            &mut output.active_threads,
            &mut output.scene_context,
        );
        output.briefing_markdown = format_chapter_briefing_markdown(
            input.book_number,
            input.chapter_number,
            resolved_scene_order,
            &output.hard_constraints,
            &output.continuity_sheets,
            &output.recent_chapter_summaries,
            output.chapter_outline.as_ref(),
            output.book_outline.as_ref(),
            output.chapter_plan.as_ref(),
            &output.active_threads,
            output.scene_context.as_ref(),
            &output.scene_seed,
        );
        if format_fmt == ContextFormat::Markdown
            && estimate_text_tokens(&output.briefing_markdown) > budget_tokens
        {
            // Final fallback: keep markdown whole-line boundaries instead
            // of cutting headers mid-line when the trim loop still exceeds
            // budget.
            output.briefing_markdown =
                truncate_markdown_at_line_boundary(&output.briefing_markdown, budget_tokens);
        }

        Ok((output, draft_plan))
    }

    /// Hydrate the narrative threads a chapter plan explicitly targets into
    /// [`ActiveThreadSummary`] rows so the drafting agent sees the themes,
    /// conflicts, plot lines, and theme-connected motifs it is meant to advance.
    ///
    /// Rules (T-102): stale/nonexistent and archived ids are skipped silently;
    /// each statement is truncated char-boundary-safe; at most five entries per
    /// kind survive; ordering is deterministic — kind order
    /// theme→conflict→plot_line→motif, then id ascending within kind.
    pub(super) async fn assemble_active_threads(
        &self,
        project_id: &str,
        branch_id: &str,
        target_theme_ids: &[String],
        target_conflict_ids: &[String],
        target_plot_line_ids: &[String],
    ) -> Result<Vec<spindle_core::models::ActiveThreadSummary>> {
        use crate::format::truncate_active_thread_statement;
        use spindle_core::models::ActiveThreadSummary;

        const PER_KIND_CAP: usize = 5;

        let mut threads: Vec<ActiveThreadSummary> = Vec::new();

        // Themes: name/label doubles as the statement (the entity has no
        // separate name field); status renders the introduction/resolution
        // placement pair when either is set.
        let mut themes: Vec<ActiveThreadSummary> = Vec::new();
        for id in target_theme_ids {
            let Some(theme) = self.repository.get_theme(id).await.ok() else {
                continue;
            };
            if theme.archived_at.is_some() {
                continue;
            }
            let status = active_thread_placement_status(
                theme.introduction_point.as_ref().map(|p| p.chapter_number),
                theme.resolution_point.as_ref().map(|p| p.chapter_number),
            );
            themes.push(ActiveThreadSummary {
                id: theme.id,
                kind: "theme".to_string(),
                name: theme.theme_statement.clone(),
                statement: truncate_active_thread_statement(&theme.theme_statement),
                status,
                next_expectation: None,
            });
        }
        finalize_active_thread_kind(&mut themes, PER_KIND_CAP);
        threads.extend(themes);

        // Conflicts: statement = stakes; status = conflict_type; next
        // expectation = the first undelivered stated consequence.
        let mut conflicts: Vec<ActiveThreadSummary> = Vec::new();
        for id in target_conflict_ids {
            let Some(conflict) = self.repository.get_conflict(id).await.ok() else {
                continue;
            };
            if conflict.archived_at.is_some() {
                continue;
            }
            let next_expectation = conflict
                .stated_consequences
                .iter()
                .find(|consequence| !consequence.delivered)
                .map(|consequence| consequence.description.clone());
            conflicts.push(ActiveThreadSummary {
                id: conflict.id,
                kind: "conflict".to_string(),
                name: conflict.name.clone(),
                statement: truncate_active_thread_statement(&conflict.stakes),
                status: conflict.conflict_type.clone(),
                next_expectation,
            });
        }
        finalize_active_thread_kind(&mut conflicts, PER_KIND_CAP);
        threads.extend(conflicts);

        // Plot lines: statement = summary; status = the plot line's status.
        let mut plot_lines: Vec<ActiveThreadSummary> = Vec::new();
        for id in target_plot_line_ids {
            let Some(plot_line) = self.repository.get_plot_line(id).await.ok() else {
                continue;
            };
            if plot_line.archived_at.is_some() {
                continue;
            }
            plot_lines.push(ActiveThreadSummary {
                id: plot_line.id,
                kind: "plot_line".to_string(),
                name: plot_line.name.clone(),
                statement: truncate_active_thread_statement(&plot_line.summary),
                status: plot_line.status.clone(),
                next_expectation: None,
            });
        }
        finalize_active_thread_kind(&mut plot_lines, PER_KIND_CAP);
        threads.extend(plot_lines);

        // Motifs: theme-connected only — any motif whose connected_theme_ids
        // intersect the plan's target themes. statement = description; next
        // expectation = the per-chapter usage cap when one is set.
        if !target_theme_ids.is_empty() {
            let target_set: std::collections::HashSet<&str> =
                target_theme_ids.iter().map(String::as_str).collect();
            let mut motifs: Vec<ActiveThreadSummary> = self
                .repository
                .list_motifs_by_project_and_branch(project_id, branch_id)
                .await?
                .into_iter()
                .filter(|motif| motif.archived_at.is_none())
                .filter(|motif| {
                    motif
                        .connected_theme_ids
                        .iter()
                        .any(|theme_id| target_set.contains(theme_id.as_str()))
                })
                .map(|motif| {
                    let next_expectation = motif
                        .max_uses_per_chapter
                        .map(|n| format!("use sparingly: ≤{n} per chapter"));
                    ActiveThreadSummary {
                        id: motif.id,
                        kind: "motif".to_string(),
                        name: motif.name.clone(),
                        statement: truncate_active_thread_statement(&motif.description),
                        status: String::new(),
                        next_expectation,
                    }
                })
                .collect();
            finalize_active_thread_kind(&mut motifs, PER_KIND_CAP);
            threads.extend(motifs);
        }

        Ok(threads)
    }

    /// Assemble a budget-aware scene-context bundle for the requested scene
    /// position. Mirrors services/mod.rs:8612..9134 in 705b835^. Validates
    /// project + chapter ownership, derives the scene's location / characters
    /// / relationships / pacing / agency directly off the SQLite repository,
    /// then projects the result through the bundle helpers in
    /// `crate::format::*` to enforce `budget_tokens` (Markdown or JSON).
    ///
    /// Divergences from the reference:
    ///   * Semantic recall (`semantic_references`) is now ported: the present
    ///     cast + location form a query that is embedded and kNN-searched over
    ///     the project's embedding mirror (the same path as `search_bible`),
    ///     excluding the present-scene entities already rendered in the scene
    ///     layer. Subjects are still gathered from POV + character_ids +
    ///     location.
    ///   * No explicit-draft hard constraint is appended (the SQLite service
    ///     does not own a `ModelRouter`); the reference appended one when
    ///     the `draft` route had an explicit-rating override.
    pub(super) async fn assemble_fiction_writing_packet(
        &self,
        project_id: &str,
        active_style_profile_id: Option<&str>,
        style_notes: &[String],
        style_rules: &[spindle_core::style::StyleRule],
    ) -> (
        Option<spindle_core::style::antislop::CompactShelfDigest>,
        Vec<spindle_core::style::antislop::VoiceSample>,
        Vec<spindle_core::style::antislop::SceneNegative>,
    ) {
        let Ok(pack) = spindle_core::style::antislop::ShelfPack::load_default() else {
            return (None, Vec::new(), Vec::new());
        };
        let profile = match active_style_profile_id {
            Some(profile_id) => self
                .repository
                .get_style_profile(project_id, profile_id)
                .await
                .ok()
                .flatten(),
            None => None,
        };
        let mut style_texts = style_notes.to_vec();
        for rule in style_rules {
            style_texts.push(rule.rule_name.clone());
            style_texts.push(rule.description.clone());
        }
        let (digest, hooks) = spindle_core::style::antislop::assemble_writing_packet(
            &pack,
            active_style_profile_id,
            &style_texts,
            profile.as_ref().map(|card| &card.guidance),
        );
        (Some(digest), hooks.voice_samples, hooks.scene_negatives)
    }

    pub async fn get_scene_context(
        &self,
        input: spindle_core::models::GetSceneContextInput,
    ) -> Result<spindle_core::models::SceneContextOutput> {
        Ok(self
            .read_context_snapshot(self.get_scene_context_for_branch(input, None, None))
            .await?
            .output)
    }

    pub(crate) async fn get_scene_context_for_branch(
        &self,
        input: spindle_core::models::GetSceneContextInput,
        branch_id_override: Option<&str>,
        prepared_rating: Option<&spindle_core::models::ContentRating>,
    ) -> Result<SceneContextWithCoverage> {
        use crate::format::{
            DEFAULT_SCENE_CONTEXT_BUDGET_TOKENS, SCENE_CONTEXT_HARD_CONSTRAINT_HEADROOM_TOKENS,
            WorldRuleContextCharacter, agency_check_from_scene_history,
            apply_scene_context_bundle_trims, build_scene_context_bundle,
            canonical_fact_hard_constraint, canonical_fact_read_model, economy_summary,
            empty_agency_check_summary, empty_location_summary, empty_reader_contract,
            empty_world_state_summary, estimate_scene_context_tokens_with_packet,
            filter_relevant_world_rules, fit_voice_samples, format_writing_packet_markdown,
            future_knowledge_briefing_item, future_knowledge_summary, knowledge_fact_briefing_item,
            narrative_promise_due_summary, non_truncatable_prefix_tokens_scene_context,
            pacing_directives_for_scene_characters, story_index, story_index_from_placement,
            system_overlay_summary, timeline_event_summary_at_or_before,
        };
        use spindle_core::models::{
            CharacterStateSummary, ContextFormat, HardConstraint, LocationSummary,
            RelationshipSummary, SceneContextBudgetMeta, SceneContextNovelLayer,
            SceneContextOutput, SceneContextSceneLayer, StoryPlacement, WorldRuleSummary,
            WorldStateSummary,
        };
        use spindle_core::subject::{Subject, SubjectTable};

        let format_fmt = input.format.unwrap_or(ContextFormat::Markdown);
        let preferred_budget = input
            .budget_tokens
            .or(input.token_budget)
            .unwrap_or(DEFAULT_SCENE_CONTEXT_BUDGET_TOKENS);
        let mut budget_tokens = preferred_budget;

        let want_reader_contract = input.wants_novel_section("reader_contract");
        let want_style_directive = input.wants_novel_section("style_directive");
        let want_world_rules = input.wants_novel_section("world_rules");
        let want_system_overlays = input.wants_novel_section("system_overlays");
        let want_timeline_briefing = input.wants_novel_section("timeline_briefing");
        let want_future_knowledge_briefing = input.wants_novel_section("future_knowledge_briefing");
        let want_pacing_directives = input.wants_novel_section("pacing_directives");
        let want_narrative_promises_due = input.wants_novel_section("narrative_promises_due");
        let want_knowledge_briefing = input.wants_novel_section("knowledge_briefing");
        let want_semantic_references = input.wants_novel_section("semantic_references");
        let want_economy_briefing = input.wants_novel_section("economy_briefing");
        let want_subjects = input.wants_novel_section("subjects");
        let want_previous_scene_tail = input.wants_novel_section("previous_scene_tail");
        let want_recent_chapter_prose = input.wants_novel_section("recent_chapter_prose");

        let want_location = input.wants_scene_section("location");
        let want_world_state = input.wants_scene_section("world_state");
        let want_characters = input.wants_scene_section("characters");
        let want_relationships = input.wants_scene_section("relationships");
        let want_agency_check = input.wants_scene_section("agency_check");

        let project = self.repository.get_project(&input.project_id).await?;
        let active_branch = match branch_id_override
            .map(str::trim)
            .filter(|branch_id| !branch_id.is_empty())
        {
            Some(branch_id) => {
                let branch = self.repository.get_branch(branch_id).await?;
                if branch.project_id.as_deref() != Some(input.project_id.as_str()) {
                    anyhow::bail!(
                        "branch {branch_id} does not belong to project {}",
                        input.project_id
                    );
                }
                branch
            }
            None => self.repository.get_active_branch(&input.project_id).await?,
        };

        // Reconcile chapter_id vs book_number/chapter_number.
        let mut normalized = input.clone();
        if let Some(chapter_id) = input.chapter_id.as_deref() {
            let chapter = self.repository.get_chapter(chapter_id).await?;
            if chapter.project_id != input.project_id {
                anyhow::bail!("chapter does not belong to the requested project");
            }
            if input.book_number > 0 && input.book_number != chapter.book_number {
                anyhow::bail!(
                    "chapter_id {} does not match book_number {}",
                    chapter_id,
                    input.book_number
                );
            }
            if input.chapter_number > 0 && input.chapter_number != chapter.chapter_number {
                anyhow::bail!(
                    "chapter_id {} does not match chapter_number {}",
                    chapter_id,
                    input.chapter_number
                );
            }
            normalized.book_number = chapter.book_number;
            normalized.chapter_number = chapter.chapter_number;
        } else if input.book_number <= 0 || input.chapter_number <= 0 {
            anyhow::bail!(
                "get_scene_context requires chapter_id or both book_number and chapter_number"
            );
        }
        let input = normalized;
        let for_prepare_scene = prepared_rating.is_some();
        let branch_lineage = self
            .repository
            .resolve_branch_lineage(&input.project_id, &active_branch.id)
            .await?;
        let resolved_branch_scenes = if prepared_rating.is_none()
            || want_pacing_directives
            || want_previous_scene_tail
            || want_recent_chapter_prose
            || want_characters
            || want_subjects
        {
            Some(
                self.repository
                    .list_scenes_resolved_for_branch(&input.project_id, &active_branch.id)
                    .await?,
            )
        } else {
            None
        };
        let target_rating_str = match prepared_rating {
            Some(rating) => Some(rating.as_str().to_string()),
            None => {
                self.resolve_target_scene_rating(
                    &input.project_id,
                    &active_branch.id,
                    resolved_branch_scenes.as_deref().unwrap_or_default(),
                    (input.book_number, input.chapter_number, input.scene_order),
                )
                .await?
            }
        };
        let target_rating_enum = target_rating_str
            .as_deref()
            .and_then(parse_content_rating_str);
        let cue_history = self
            .repository
            .list_drafting_cue_history(&input.project_id)
            .await?;
        let evidence_scope = craft::DraftingEvidenceScope {
            scenes: resolved_branch_scenes.as_deref().unwrap_or_default(),
            cue_history: &cue_history,
            position: (input.book_number, input.chapter_number, input.scene_order),
            rating: target_rating_enum.as_ref(),
        };

        let location = self.repository.get_location(&input.location_id).await?;
        if location.project_id != input.project_id {
            anyhow::bail!("location does not belong to the requested project");
        }

        let world_state = if want_world_state {
            self.repository
                .get_world_state_for_location(&active_branch.id, &input.location_id)
                .await
                .ok()
                .flatten()
        } else {
            None
        };

        let system_overlays = if want_system_overlays {
            self.repository
                .list_system_overlays_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?
        } else {
            Vec::new()
        };

        let timeline_briefing = if want_timeline_briefing {
            self.repository
                .list_timeline_events_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?
                .into_iter()
                .filter_map(|event| {
                    timeline_event_summary_at_or_before(
                        event,
                        input.book_number,
                        input.chapter_number,
                        input.scene_order,
                    )
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        // Economies in play: surfaced as a briefing section (lore) and, more
        // importantly, added to the canonical-fact subject set below so any
        // economy-scoped price facts ride the never-trimmed hard-constraint path.
        let economies = self
            .repository
            .list_economies_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?
            .into_iter()
            .filter(|economy| economy.archived_at.is_none())
            .collect::<Vec<_>>();

        let economy_briefing = if want_economy_briefing {
            economies
                .iter()
                .cloned()
                .map(economy_summary)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        // Validate every requested character belongs to the project.
        let need_resolved_characters =
            want_characters || want_agency_check || want_semantic_references;
        let mut validated_characters = Vec::new();
        for character_id in &input.character_ids {
            let character = self.repository.get_character(character_id).await?;
            if character.project_id != input.project_id {
                anyhow::bail!(
                    "character {} does not belong to the requested project",
                    character.name
                );
            }
            if !branch_lineage.contains(&character.branch_id) {
                anyhow::bail!(
                    "character {} is not visible on the requested branch",
                    character.name
                );
            }
            validated_characters.push(character);
        }
        let included_characters = if let Some(max_character_count) = input.max_character_count {
            validated_characters
                .into_iter()
                .take(max_character_count)
                .collect::<Vec<_>>()
        } else {
            validated_characters
        };

        let ids = included_characters
            .iter()
            .map(|c| c.id.clone())
            .collect::<Vec<_>>();
        let character_names: std::collections::BTreeMap<String, String> = included_characters
            .iter()
            .filter_map(|c| {
                let trimmed = c.name.trim();
                (!trimmed.is_empty()).then(|| (c.id.clone(), trimmed.to_string()))
            })
            .collect();
        let world_rule_context_characters = included_characters
            .iter()
            .map(|character| WorldRuleContextCharacter {
                name: character.name.clone(),
                role: character.role.clone(),
                summary: character.summary.clone(),
            })
            .collect::<Vec<_>>();

        let states = if (need_resolved_characters && !ids.is_empty()) || want_subjects {
            self.repository
                .list_character_state_history_for_branch(&input.project_id, &active_branch.id)
                .await?
        } else {
            Vec::new()
        };
        let entry_states = evidence_scope.entry_states(&states, &branch_lineage);
        let mut resolved_characters: Vec<CharacterStateSummary> = Vec::new();
        if need_resolved_characters {
            for character in &included_characters {
                let state = entry_states.get(character.id.as_str());
                let (emotional_profile, voice_profile) = if want_characters {
                    let emotional_profile = self
                        .repository
                        .find_character_emotional_profile(&character.id)
                        .await?
                        .and_then(craft::emotional_profile);
                    let voice_profile = self
                        .repository
                        .find_character_voice_profile(&character.id)
                        .await?
                        .and_then(|profile| evidence_scope.character_voice_profile(profile));
                    (emotional_profile, voice_profile)
                } else {
                    (None, None)
                };
                resolved_characters.push(CharacterStateSummary {
                    character_id: character.id.clone(),
                    name: character.name.clone(),
                    summary: character.summary.clone(),
                    role: character.role.clone(),
                    emotional_state: state
                        .as_ref()
                        .map(|s| s.emotional_state.clone())
                        .unwrap_or_default(),
                    goals: state.as_ref().map(|s| s.goals.clone()).unwrap_or_default(),
                    status: state.as_ref().map(|s| s.status.clone()).unwrap_or_default(),
                    notes: state.as_ref().map(|s| s.notes.clone()).unwrap_or_default(),
                    emotional_profile,
                    voice_profile,
                });
            }
        }

        let all_world_rules = self
            .repository
            .list_world_rules_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?;

        // Style-typed world rules are prose-level directives, not lore. Pull
        // them regardless of relevance filtering so they always reach the
        // style directive (the brief's "untitled / buried" failure mode).
        let style_rules: Vec<spindle_core::style::StyleRule> = all_world_rules
            .iter()
            .filter(|rule| rule.rule_type.eq_ignore_ascii_case("style"))
            .map(|rule| spindle_core::style::StyleRule {
                rule_name: rule.rule_name.clone(),
                description: rule.description.clone(),
            })
            .collect();

        // Single source of truth for genre-voice enforcement: reader contract
        // + style world rules + narrator voice. Read by scene context, the
        // save gate, the style_compliance validator, and the review persona.
        let style_directive = spindle_core::style::StyleDirective::assemble(
            project.genre.clone(),
            project.project_type.clone(),
            project.reader_contract.promise.clone(),
            project.reader_contract.style_notes.clone(),
            project.reader_contract.boundaries.clone(),
            style_rules,
            project
                .narrator_voice
                .clone()
                .map(|stored| stored.into_core()),
        );

        let relevant_world_rules = filter_relevant_world_rules(
            &all_world_rules,
            &location,
            &world_rule_context_characters,
        );

        let relationships = if want_relationships && !ids.is_empty() {
            self.repository
                .list_relationships_for_characters(&active_branch.id, &ids)
                .await?
        } else {
            Vec::new()
        };

        // Story-position cursor for this scene; used to gate time-sensitive
        // knowledge so the drafting model never sees facts a POV character has
        // not reached yet.
        let cursor = story_index(input.book_number, input.chapter_number, input.scene_order);
        let raw_future_knowledge = if (want_future_knowledge_briefing || want_knowledge_briefing)
            && !ids.is_empty()
        {
            self.repository
                .list_future_knowledge_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?
                .into_iter()
                .filter(|knowledge| ids.contains(&knowledge.character_id))
                // Position gate: only surface future knowledge the character has
                // actually reached (learned_at <= cursor) and that has not expired
                // (expires_at >= cursor), so the generator is not primed with
                // premature reveals across long arcs.
                .filter(|knowledge| {
                    story_index_from_placement(&knowledge.learned_at) <= cursor
                        && knowledge
                            .expires_at
                            .as_ref()
                            .is_none_or(|expires| story_index_from_placement(expires) >= cursor)
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };
        let future_knowledge_briefing = if want_future_knowledge_briefing {
            raw_future_knowledge
                .iter()
                .map(future_knowledge_summary)
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let pacing_directives = if want_pacing_directives && !ids.is_empty() {
            pacing_directives_for_scene_characters(
                &self
                    .repository
                    .list_character_arcs_by_project_and_branch(&input.project_id, &active_branch.id)
                    .await?,
                &self
                    .repository
                    .list_pacing_trackers_by_project_and_branch(
                        &input.project_id,
                        &active_branch.id,
                    )
                    .await?,
                &self
                    .repository
                    .chapter_arc_advances(
                        &input.project_id,
                        &active_branch.id,
                        Some(input.book_number),
                        Some(input.chapter_number),
                    )
                    .await?,
                &ids,
                (input.book_number, input.chapter_number, input.scene_order),
            )
        } else {
            Vec::new()
        };

        // Realized-intensity feed-forward (T-109): summarize the trend across the
        // last up-to-3 annotated chapters strictly before this one so the drafting
        // agent sees the pacing trajectory it is about to extend. Book/chapter
        // level, independent of the per-arc pacing directives above; rides the
        // same pacing_directives render/budget/trim path.
        let realized_intensity_trend = if want_pacing_directives {
            let annotations = self
                .repository
                .list_scene_beat_annotations_by_project_and_branch(
                    &input.project_id,
                    &active_branch.id,
                )
                .await?;
            let annotations = annotations
                .into_iter()
                .filter(|annotation| evidence_scope.allows(Some(&annotation.scene_id)))
                .collect::<Vec<_>>();
            let chapter_means =
                crate::format::chapter_mean_intensities(evidence_scope.scenes, &annotations);
            let (max_chapter, intensity_points) = self
                .book_intensity_plan(&input.project_id, &branch_lineage, input.book_number)
                .await?;
            crate::format::realized_intensity_trend_directive(
                &chapter_means,
                input.book_number,
                input.chapter_number,
                &intensity_points,
                max_chapter,
            )
        } else {
            None
        };

        let narrative_promises_due = if want_narrative_promises_due {
            self.repository
                .list_narrative_promise_history_by_branch(&input.project_id, &active_branch.id)
                .await?
                .into_iter()
                .filter(|scoped| scoped.promise.archived_at.is_none())
                .filter_map(|scoped| {
                    let status = if story_index_from_placement(&scoped.promise.planted_at) > cursor
                    {
                        // Upcoming plants are planning context for the writer.
                        scoped.promise.initial_status()
                    } else {
                        scoped.status_at(cursor)?
                    };
                    if promise_status_is_closed(status) {
                        return None;
                    }
                    let status = status.to_owned();
                    let mut promise = scoped.promise;
                    promise.status = status;
                    Some(narrative_promise_due_summary(
                        &promise,
                        input.book_number,
                        input.chapter_number,
                        input.scene_order,
                    ))
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        // Raw, cursor-gated knowledge rows for the cast and snapshot subjects. Kept as rows
        // (not yet mapped to briefing items) so the secret-knowledge gate can
        // strip secret-linked entries by `secret_of_fact_id` before rendering —
        // the briefing item drops that link. Filtered + mapped after the gate.
        let mut knowledge_rows = if want_subjects || !ids.is_empty() {
            self.repository
                .list_knowledge_facts_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?
                .into_iter()
                .filter(|fact| want_subjects || ids.contains(&fact.character_id))
                .filter(|fact| {
                    fact.learned_at
                        .as_ref()
                        .is_none_or(|placement| story_index_from_placement(placement) <= cursor)
                })
                .collect::<Vec<_>>()
        } else {
            Vec::new()
        };

        let recent_scenes = if want_agency_check {
            Some(
                self.repository
                    .list_recent_scenes_by_project_and_branch(
                        &input.project_id,
                        &active_branch.id,
                        input.book_number,
                        input.chapter_number,
                        input.scene_order,
                        50,
                    )
                    .await?,
            )
        } else {
            None
        };
        let agency_check = if let Some(recent_scenes) = recent_scenes.as_deref() {
            agency_check_from_scene_history(
                recent_scenes,
                &resolved_characters,
                input.book_number,
                input.chapter_number,
                input.scene_order,
            )
        } else {
            empty_agency_check_summary()
        };

        // Semantic recall: surface canon that is *topically* related to the
        // scene's present cast and setting but may be structurally distant
        // (a different chapter or book), so relevance — not just adjacency —
        // drives what resurfaces. Reuses the exact embed→kNN path as
        // `search_bible`; the query is the present characters + location.
        let mut unavailable_passes = Vec::new();
        let semantic_references: Vec<spindle_core::models::SearchBibleResultItem> =
            if want_semantic_references {
                const SEMANTIC_REFERENCE_LIMIT: usize = 5;
                let mut query_parts: Vec<&str> = Vec::new();
                for character in &included_characters {
                    query_parts.push(character.name.as_str());
                    if !character.summary.is_empty() {
                        query_parts.push(character.summary.as_str());
                    }
                }
                query_parts.push(location.name.as_str());
                if !location.summary.is_empty() {
                    query_parts.push(location.summary.as_str());
                }
                let query = query_parts.join(". ");
                if query.trim().is_empty() {
                    Vec::new()
                } else {
                    let recall_result: Result<Vec<spindle_core::models::SearchBibleResultItem>> =
                        async {
                            let query_embedding = self
                                .repository
                                .embed_query_for_active_generation(&input.project_id, &query)
                                .await?;
                            // Over-fetch so excluding present-scene entities (which are
                            // already rendered in the scene layer) can't starve the slice.
                            let k = SEMANTIC_REFERENCE_LIMIT + ids.len() + 1;
                            let hits = self
                                .repository
                                .knn_search_embeddings(
                                    &input.project_id,
                                    Some(&active_branch.id),
                                    &query_embedding,
                                    k,
                                )
                                .await?;
                            let present: std::collections::HashSet<&str> = ids
                                .iter()
                                .map(String::as_str)
                                .chain(std::iter::once(input.location_id.as_str()))
                                .collect();
                            Ok(hits
                                .into_iter()
                                .filter(|(se, _)| !present.contains(se.entity_id.as_str()))
                                .take(SEMANTIC_REFERENCE_LIMIT)
                                .map(|(se, distance)| {
                                    spindle_core::models::SearchBibleResultItem {
                                        entity_type: se.entity_table,
                                        entity_id: se.entity_id,
                                        title: se.title,
                                        excerpt: se.excerpt,
                                        // Lower distance = more similar; report as a [0, 1]
                                        // score where higher is better, mirroring search_bible.
                                        score: 1.0 / (1.0 + distance),
                                    }
                                })
                                .collect())
                        }
                        .await;
                    match recall_result {
                        Ok(items) => items,
                        Err(err) if for_prepare_scene => {
                            unavailable_passes.push(
                                spindle_core::models::PrepareSceneUnavailablePass {
                                    pass: "semantic_references".to_string(),
                                    reason: err.to_string(),
                                },
                            );
                            Vec::new()
                        }
                        Err(err) => return Err(err),
                    }
                }
            } else {
                Vec::new()
            };

        let placement = StoryPlacement {
            book_number: input.book_number,
            chapter_number: input.chapter_number,
            scene_order: Some(input.scene_order),
            note: None,
        };
        let scene_id = self
            .repository
            .find_scene_by_natural_key(
                &input.project_id,
                &active_branch.id,
                input.book_number,
                input.chapter_number,
                input.scene_order,
            )
            .await?
            .map(|scene| scene.id);

        // Subjects for canonical-fact lookup: characters + location + scene.
        let mut canonical_subjects: Vec<Subject> = Vec::new();
        let mut seen_subjects = std::collections::BTreeSet::new();
        for character_id in &input.character_ids {
            if seen_subjects.insert(format!("character:{character_id}")) {
                canonical_subjects.push(
                    Subject::new(SubjectTable::Character, character_id.clone())
                        .map_err(|err| anyhow::anyhow!(err.to_string()))?,
                );
            }
        }
        if seen_subjects.insert(format!("location:{}", input.location_id)) {
            canonical_subjects.push(
                Subject::new(SubjectTable::Location, input.location_id.clone())
                    .map_err(|err| anyhow::anyhow!(err.to_string()))?,
            );
        }
        if let Some(scene_id) = scene_id.as_ref()
            && seen_subjects.insert(format!("scene:{scene_id}"))
        {
            canonical_subjects.push(
                Subject::new(SubjectTable::Scene, scene_id.clone())
                    .map_err(|err| anyhow::anyhow!(err.to_string()))?,
            );
        }
        // Economy subjects so economy-scoped canonical facts (e.g. named prices)
        // are loaded and rendered as hard constraints alongside character facts.
        for economy in &economies {
            if seen_subjects.insert(format!("economy:{}", economy.id)) {
                canonical_subjects.push(
                    Subject::new(SubjectTable::Economy, economy.id.clone())
                        .map_err(|err| anyhow::anyhow!(err.to_string()))?,
                );
            }
        }

        let mut canonical_facts = self
            .repository
            .list_canonical_facts_for_subjects(
                &input.project_id,
                &active_branch.id,
                &canonical_subjects,
                &placement,
            )
            .await?;
        canonical_facts.extend(
            self.repository
                .list_canonical_facts_for_project_wide(
                    &input.project_id,
                    &active_branch.id,
                    &placement,
                )
                .await?,
        );

        // ── Secret-knowledge context gate (design §2.2) ──────────────────
        // The single chokepoint: resolve every secret fact's visibility for
        // this scene (cast = scene character ids; pov = chapter-plan POV;
        // cursor = the same story index the knowledge/temporal filters use),
        // then strip gated secrets from EVERY carrier via one helper. No-op
        // when the project declares no secret facts (byte-identical output).
        let mut secret_facts: Vec<crate::sqlite::records::CanonicalFact> = canonical_facts
            .iter()
            .filter(|fact| fact.secret)
            .cloned()
            .collect();
        let (withheld_links, linked_facts) = self
            .repository
            .linked_secrets_at(
                &input.project_id,
                &active_branch.id,
                &placement,
                knowledge_rows
                    .iter()
                    .filter_map(|row| row.secret_of_fact_id.clone())
                    .collect(),
            )
            .await?;
        knowledge_rows.retain(|fact| {
            fact.secret_of_fact_id
                .as_ref()
                .is_none_or(|id| !withheld_links.contains(id))
        });
        let displayed_secrets: std::collections::HashSet<_> =
            secret_facts.iter().map(|fact| fact.id.clone()).collect();
        secret_facts.extend(
            linked_facts
                .into_iter()
                .filter(|fact| !displayed_secrets.contains(&fact.id)),
        );
        let secret_gate = if secret_facts.is_empty() {
            SceneSecretGate::default()
        } else {
            // POV: the chapter plan's pov_character_id, when one exists.
            let pov_character_id = self
                .repository
                .list_chapter_plans_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?
                .into_iter()
                .find(|plan| {
                    plan.book_number == input.book_number
                        && plan.chapter_number == input.chapter_number
                })
                .and_then(|plan| plan.pov_character_id);
            // Name map for the envelope rosters. Covers every project character
            // so circle members outside the present cast still resolve.
            let name_of: std::collections::BTreeMap<String, String> = self
                .repository
                .list_characters_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?
                .into_iter()
                .map(|character| (character.id, character.name))
                .collect();
            self.resolve_scene_secret_gate(
                &input.project_id,
                &active_branch.id,
                &secret_facts,
                &SceneSecretGateParams {
                    scene_cast: &input.character_ids,
                    pov: pov_character_id.as_deref(),
                    cursor,
                    name_of: &name_of,
                },
            )
            .await?
        };

        // Strip gated secrets from the loaded fact list BEFORE deriving read
        // models and hard-constraint fact lines — every gated secret leaves the
        // normal carriers and lives only in the [SECRETS IN PLAY] block.
        if !secret_gate.is_empty() {
            canonical_facts.retain(|fact| !secret_gate.gated_fact_ids.contains(&fact.id));
        }

        let canonical_fact_read_models = canonical_facts
            .iter()
            .map(canonical_fact_read_model)
            .collect::<Vec<_>>();

        let (mut subjects_snapshots, voice_sources) = if want_subjects {
            let mut subject_keys = std::collections::BTreeSet::new();
            let mut subjects = Vec::new();
            let mut push_subject = |subject: Subject| -> anyhow::Result<()> {
                let key = subject.to_string();
                if subject_keys.insert(key) {
                    subjects.push(subject);
                }
                Ok(())
            };
            if let Some(pov_character_id) = self
                .repository
                .list_chapter_plans_by_project_and_branch(&input.project_id, &active_branch.id)
                .await?
                .into_iter()
                .find(|plan| {
                    plan.book_number == input.book_number
                        && plan.chapter_number == input.chapter_number
                })
                .and_then(|plan| plan.pov_character_id)
            {
                push_subject(
                    Subject::new(SubjectTable::Character, pov_character_id)
                        .map_err(|err| anyhow::anyhow!(err.to_string()))?,
                )?;
            }
            for character_id in &ids {
                push_subject(
                    Subject::new(SubjectTable::Character, character_id.clone())
                        .map_err(|err| anyhow::anyhow!(err.to_string()))?,
                )?;
            }
            push_subject(
                Subject::new(SubjectTable::Location, input.location_id.clone())
                    .map_err(|err| anyhow::anyhow!(err.to_string()))?,
            )?;
            // Controlling-faction subject (best-effort name match).
            if let Some(name) = world_state
                .as_ref()
                .and_then(|state| state.controlling_faction.as_deref())
            {
                let normalized_name = name.trim().to_ascii_lowercase();
                if !normalized_name.is_empty() {
                    for faction in self
                        .repository
                        .list_factions_by_project_and_branch(&input.project_id, &active_branch.id)
                        .await?
                    {
                        if faction.name.trim().to_ascii_lowercase() == normalized_name {
                            push_subject(
                                Subject::new(SubjectTable::Faction, faction.id)
                                    .map_err(|err| anyhow::anyhow!(err.to_string()))?,
                            )?;
                            break;
                        }
                    }
                }
            }

            #[cfg(test)]
            if let Ok(gate) = BEFORE_CONTEXT_SUBJECTS.try_with(std::sync::Arc::clone) {
                gate.0.notify_one();
                gate.1.notified().await;
            }

            self.repository
                .assemble_subject_snapshots_with_voice_sources(
                    &input.project_id,
                    &active_branch.id,
                    &subjects,
                    &placement,
                    Some(&knowledge_rows),
                )
                .await?
        } else {
            (Vec::new(), Default::default())
        };

        // Secret gate: strip gated secrets from every subject snapshot's
        // canonical_facts (one of the carriers §2.2 requires covering).
        for snapshot in &mut subjects_snapshots {
            let id = snapshot.subject().id();
            let state = id.and_then(|id| entry_states.get(id));
            let voice_source = id.and_then(|id| voice_sources.get(id));
            let present = id.is_some_and(|id| ids.iter().any(|cid| cid == id));
            snapshot.replace_character_state(state.map(craft::snapshot_entry_state));
            // Present speakers carry their guidance alongside their state. A subjects-only
            // request still receives bounded, cleared guidance for its requested speakers.
            snapshot.filter_voice_profile(|profile| {
                if present && !want_characters {
                    evidence_scope.snapshot_voice_profile(profile, voice_source)
                } else {
                    None
                }
            });
        }
        apply_secret_visibility(&secret_gate, &mut subjects_snapshots);

        // The linked fact's secrecy also applies to ordinary per-character
        // knowledge after a later assertion takes its place in canon.
        let knowledge_briefing = if want_knowledge_briefing && !ids.is_empty() {
            let mut briefing = knowledge_rows
                .into_iter()
                .filter(|fact| ids.contains(&fact.character_id))
                .map(knowledge_fact_briefing_item)
                .collect::<Vec<_>>();
            briefing.extend(
                raw_future_knowledge
                    .iter()
                    .map(future_knowledge_briefing_item),
            );
            briefing
        } else {
            Vec::new()
        };

        // Hydrate the narrative threads this chapter's plan explicitly targets
        // (themes, conflicts, plot lines, theme-connected motifs) so the
        // drafting agent can advance them. No-op when the chapter has no plan.
        let mut active_threads = if let Some(plan) = self
            .repository
            .list_chapter_plans_by_project_and_branch(&input.project_id, &active_branch.id)
            .await?
            .into_iter()
            .find(|plan| {
                plan.book_number == input.book_number && plan.chapter_number == input.chapter_number
            }) {
            self.assemble_active_threads(
                &input.project_id,
                &active_branch.id,
                &plan.target_theme_ids,
                &plan.target_conflict_ids,
                &plan.target_plot_line_ids,
            )
            .await?
        } else {
            Vec::new()
        };

        if input.wants_novel_section("active_threads") {
            let editorial = self
                .editorial_threads(
                    &input.project_id,
                    &active_branch.id,
                    (input.book_number, input.chapter_number),
                    Some(input.scene_order),
                    target_rating_enum.as_ref().map(|rating| rating.as_str()),
                )
                .await?;
            active_threads.splice(..0, editorial);
            active_threads.extend(
                self.reader_question_threads(
                    &input.project_id,
                    &active_branch.id,
                    input.book_number,
                    input.chapter_number,
                    target_rating_str.as_deref(),
                )
                .await?,
            );
        }

        // Resolve the immediately preceding scene's closing prose and the
        // chapter-prose momentum window using the same fail-closed cross-rating
        // elision boundary.
        let previous_scene_tail = if want_previous_scene_tail {
            let previous_scene = resolved_branch_scenes.as_ref().and_then(|scenes| {
                if input.scene_order > 1 {
                    scenes
                        .iter()
                        .filter(|scene| {
                            scene.book_number == input.book_number
                                && scene.chapter_number == input.chapter_number
                                && scene.scene_order < input.scene_order
                        })
                        .max_by_key(|scene| scene.scene_order)
                        .cloned()
                } else if input.chapter_number > 1 {
                    scenes
                        .iter()
                        .filter(|scene| {
                            scene.book_number == input.book_number
                                && scene.chapter_number == input.chapter_number - 1
                        })
                        .max_by_key(|scene| scene.scene_order)
                        .cloned()
                } else {
                    None
                }
            });

            match previous_scene {
                Some(scene) => {
                    match cross_rating_prose_disposition(&scene, target_rating_str.as_deref()) {
                        CrossRatingProse::Elided { summary, reason } => {
                            Some(spindle_core::models::PreviousSceneTail {
                                scene_id: scene.id,
                                chapter_number: scene.chapter_number,
                                scene_order: scene.scene_order,
                                excerpt: summary,
                                elided_reason: Some(reason),
                            })
                        }
                        CrossRatingProse::Withheld => None,
                        CrossRatingProse::Allowed => {
                            crate::format::scene_closing_excerpt(&scene.full_text).map(|excerpt| {
                                spindle_core::models::PreviousSceneTail {
                                    scene_id: scene.id,
                                    chapter_number: scene.chapter_number,
                                    scene_order: scene.scene_order,
                                    excerpt,
                                    elided_reason: None,
                                }
                            })
                        }
                    }
                }
                None => None,
            }
        } else {
            None
        };

        let recent_chapter_prose = if want_recent_chapter_prose {
            let (candidates, mut remaining_chars) = match resolved_branch_scenes.as_ref() {
                Some(scenes) if input.scene_order > 1 => {
                    let mut list: Vec<&crate::sqlite::records::Scene> = scenes
                        .iter()
                        .filter(|scene| {
                            scene.book_number == input.book_number
                                && scene.chapter_number == input.chapter_number
                                && scene.scene_order < input.scene_order
                        })
                        .collect();
                    list.sort_by_key(|scene| scene.scene_order);
                    (list, crate::format::CHAPTER_PROSE_SO_FAR_CHARS)
                }
                Some(scenes) if input.chapter_number > 1 => {
                    let mut prev_ch_scenes: Vec<&crate::sqlite::records::Scene> = scenes
                        .iter()
                        .filter(|scene| {
                            scene.book_number == input.book_number
                                && scene.chapter_number == input.chapter_number - 1
                        })
                        .collect();
                    prev_ch_scenes.sort_by_key(|scene| scene.scene_order);
                    let candidates = match prev_ch_scenes.last().copied() {
                        Some(last_scene) => {
                            let last_allowed = matches!(
                                cross_rating_prose_disposition(
                                    last_scene,
                                    target_rating_str.as_deref()
                                ),
                                CrossRatingProse::Allowed
                            );
                            if last_allowed {
                                vec![last_scene]
                            } else {
                                // When the prior chapter's closer is elided/withheld across a
                                // rating boundary, also include the latest rating-cleared scene
                                // from that chapter so EditorialMemory stays populated.
                                let earlier_allowed = prev_ch_scenes[..prev_ch_scenes.len() - 1]
                                    .iter()
                                    .rev()
                                    .copied()
                                    .find(|s| {
                                        matches!(
                                            cross_rating_prose_disposition(
                                                s,
                                                target_rating_str.as_deref()
                                            ),
                                            CrossRatingProse::Allowed
                                        )
                                    });
                                let mut picked = Vec::new();
                                if let Some(earlier) = earlier_allowed {
                                    picked.push(earlier);
                                }
                                picked.push(last_scene);
                                picked
                            }
                        }
                        None => Vec::new(),
                    };
                    (candidates, crate::format::PRIOR_CHAPTER_HANDOFF_CHARS)
                }
                _ => (Vec::new(), 0),
            };
            let mut excerpts = Vec::new();
            for scene in candidates.into_iter().rev() {
                if remaining_chars == 0 {
                    break;
                }
                match cross_rating_prose_disposition(scene, target_rating_str.as_deref()) {
                    CrossRatingProse::Elided { summary, reason } => {
                        let used = summary.chars().count();
                        let (prose, truncated) = if used > remaining_chars {
                            (truncate_chars(&summary, remaining_chars), true)
                        } else {
                            (summary, false)
                        };
                        remaining_chars = remaining_chars.saturating_sub(prose.chars().count());
                        excerpts.push(spindle_core::models::ChapterProseExcerpt {
                            scene_id: scene.id.clone(),
                            chapter_number: scene.chapter_number,
                            scene_order: scene.scene_order,
                            prose,
                            elided_reason: Some(reason),
                            truncated,
                        });
                    }
                    CrossRatingProse::Withheld => {}
                    CrossRatingProse::Allowed => {
                        if let Some((prose, truncated)) = crate::format::scene_tail_paragraph_safe(
                            &scene.full_text,
                            remaining_chars,
                        ) {
                            remaining_chars = remaining_chars.saturating_sub(prose.chars().count());
                            excerpts.push(spindle_core::models::ChapterProseExcerpt {
                                scene_id: scene.id.clone(),
                                chapter_number: scene.chapter_number,
                                scene_order: scene.scene_order,
                                prose,
                                elided_reason: None,
                                truncated,
                            });
                        }
                    }
                }
            }
            excerpts.reverse();
            excerpts
        } else {
            Vec::new()
        };

        let wants_progression_cadence = !system_overlays.is_empty() || {
            let intent = style_directive.intent();
            intent.wants_progression || intent.wants_litrpg
        };

        let mut novel_layer = SceneContextNovelLayer {
            reader_contract: if want_reader_contract {
                project.reader_contract.into_core()
            } else {
                empty_reader_contract()
            },
            style_directive: if want_style_directive && !style_directive.is_empty() {
                Some(style_directive)
            } else {
                None
            },
            active_style_profile_id: project.active_style_profile_id.clone(),
            world_rules: if want_world_rules {
                let mut summaries: Vec<WorldRuleSummary> = relevant_world_rules
                    .clone()
                    .into_iter()
                    .map(|rule| WorldRuleSummary {
                        rule_name: rule.rule_name,
                        rule_type: rule.rule_type,
                        description: rule.description,
                    })
                    .collect();
                // Surface style-typed rules first so they read as prose-level
                // directives, not lore buried in a long list.
                summaries.sort_by_key(|summary| {
                    if summary.rule_type.eq_ignore_ascii_case("style") {
                        0
                    } else {
                        1
                    }
                });
                summaries
            } else {
                Vec::new()
            },
            subjects: subjects_snapshots,
            system_overlays: if want_system_overlays {
                system_overlays
                    .into_iter()
                    .map(system_overlay_summary)
                    .collect()
            } else {
                Vec::new()
            },
            timeline_briefing,
            future_knowledge_briefing,
            pacing_directives,
            realized_intensity_trend,
            narrative_promises_due,
            knowledge_briefing,
            semantic_references,
            economy_briefing,
            active_threads,
            previous_scene_tail,
            recent_chapter_prose,
        };

        let mut scene_layer = SceneContextSceneLayer {
            location: if want_location {
                LocationSummary {
                    location_id: location.id.clone(),
                    name: location.name.clone(),
                    kind: location.kind.clone(),
                    realm: location.realm.clone(),
                    summary: location.summary.clone(),
                }
            } else {
                empty_location_summary()
            },
            world_state: if let Some(world_state) = world_state {
                WorldStateSummary {
                    controlling_faction: world_state.controlling_faction,
                    status: world_state.status,
                    prosperity: world_state.prosperity,
                    stability: world_state.stability,
                    threat_level: world_state.threat_level,
                    sensory_details: world_state.sensory_details,
                }
            } else {
                empty_world_state_summary()
            },
            characters: if want_characters {
                resolved_characters
            } else {
                Vec::new()
            },
            relationships: if want_relationships {
                relationships
                    .into_iter()
                    .map(|relationship| RelationshipSummary {
                        // SQLite stores relationships as a junction table with
                        // composite PK (in_id, out_id, branch_id); synthesize
                        // a deterministic relationship_id from the pair.
                        relationship_id: format!("{}|{}", relationship.in_id, relationship.out_id),
                        source_character_id: relationship.in_id,
                        target_character_id: relationship.out_id,
                        relationship_type: relationship.relationship_type,
                        trust: relationship.trust,
                        tension: relationship.tension,
                        dynamics: relationship.dynamics,
                    })
                    .collect()
            } else {
                Vec::new()
            },
            agency_check,
        };

        let mut hard_constraints: Vec<HardConstraint> = relevant_world_rules
            .iter()
            .map(|rule| HardConstraint {
                // Mark style-typed rules so they read as mandatory prose-level
                // directives even in the flat hard-constraints list.
                id: if rule.rule_type.eq_ignore_ascii_case("style") {
                    format!("[STYLE DIRECTIVE] {}", rule.rule_name)
                } else {
                    rule.rule_name.clone()
                },
                statement: rule.description.clone(),
            })
            .chain(canonical_facts.iter().map(canonical_fact_hard_constraint))
            .collect();

        // Secret gate: append the [SECRETS IN PLAY] block(s) as non-truncatable
        // hard constraints (same tier as STORY SO FAR / IN-WORLD TIME, appended
        // after the existing constraints per §2.2). Empty for no-secrets scenes.
        hard_constraints.extend(secret_gate.envelope_blocks.iter().cloned());

        // Surface the in-world time as a non-truncatable hard constraint so the
        // drafting model anchors WHEN this scene takes place relative to the
        // previous one and signals any elapsed time. This is the temporal twin
        // of the spatial grounding rule, and the prevention half of the
        // temporal-coherence subsystem (the `temporal_coherence` check is the
        // detection half). No-op for projects that never declare a calendar /
        // scene clocks.
        if let Some(constraint) = self
            .temporal_anchor_constraint(
                &input.project_id,
                &active_branch.id,
                input.book_number,
                input.chapter_number,
                input.scene_order,
            )
            .await?
        {
            hard_constraints.insert(0, constraint);
        }

        // Quantity state: surface each scene character's current band/amount per
        // declared measure as a hard constraint, so drafting stays consistent with
        // established wealth/progression. No-op when the project declares no scheme.
        let quantity_schemes = self
            .repository
            .list_project_quantity_schemes(&input.project_id, &active_branch.id)
            .await?;
        if !quantity_schemes.is_empty() {
            let cursor_index =
                story_index(input.book_number, input.chapter_number, input.scene_order);
            let prior_scenes_for_drought = if wants_progression_cadence {
                match recent_scenes {
                    Some(scenes) => Some(scenes),
                    None => Some(
                        self.repository
                            .list_recent_scenes_by_project_and_branch(
                                &input.project_id,
                                &active_branch.id,
                                input.book_number,
                                input.chapter_number,
                                input.scene_order,
                                50,
                            )
                            .await?,
                    ),
                }
            } else {
                None
            };
            let current_pos = (input.book_number, input.chapter_number, input.scene_order);
            let mut lines: Vec<String> = Vec::new();
            for character_id in &input.character_ids {
                for stored_scheme in &quantity_schemes {
                    let measure = stored_scheme.scheme.measure.as_str();
                    let Some(state) = self
                        .repository
                        .latest_quantity_state_at_or_before(
                            &input.project_id,
                            &active_branch.id,
                            "character",
                            character_id,
                            measure,
                            cursor_index,
                        )
                        .await?
                    else {
                        continue;
                    };
                    let mut parts: Vec<String> = Vec::new();
                    if let Some(band) = state.state.band.as_deref() {
                        parts.push(band.to_string());
                    }
                    if let Some(amount) = state.state.amount {
                        match state.state.unit.as_deref() {
                            Some(unit) => parts.push(format!("{amount} {unit}")),
                            None => parts.push(format!("{amount}")),
                        }
                    }
                    if !parts.is_empty() {
                        let display = match character_names.get(character_id.as_str()) {
                            Some(name) => format!("{name} ({character_id})"),
                            None => character_id.clone(),
                        };
                        let mut line = format!("- {display} {measure}: {}", parts.join(", "));
                        // Per-book trajectory: note where this measure started the
                        // book so the model keeps the arc consistent, not just the
                        // current value (a pure read; no digest table).
                        if let Some(current_band) = state.state.band.as_deref()
                            && let Some(first) = self
                                .repository
                                .earliest_quantity_state_in_book(
                                    &input.project_id,
                                    &active_branch.id,
                                    "character",
                                    character_id,
                                    measure,
                                    cursor_index,
                                )
                                .await?
                            && let Some(first_band) = first.state.band.as_deref()
                            && first_band != current_band
                        {
                            line.push_str(&format!(
                                " (book {} so far: {first_band} → {current_band})",
                                input.book_number
                            ));
                        }
                        if let Some(prior_scenes) = prior_scenes_for_drought.as_deref() {
                            let state_pos =
                                (state.book_number, state.chapter_number, state.scene_order);
                            let unchanged_scenes = prior_scenes
                                .iter()
                                .filter(|s| {
                                    let pos = (s.book_number, s.chapter_number, s.scene_order);
                                    pos > state_pos && pos < current_pos
                                })
                                .count();
                            if unchanged_scenes >= 3 {
                                line.push_str(&format!(
                                    " (unchanged for {unchanged_scenes} scenes — consider a tangible build choice, capability shift, or tactical cost)"
                                ));
                            }
                        }
                        lines.push(line);
                    }
                }
            }
            if !lines.is_empty() {
                hard_constraints.insert(
                    0,
                    HardConstraint {
                        id: "[WEALTH/STATE]".to_string(),
                        statement: format!(
                            "Current tracked quantities (do not contradict these amounts or this scale):\n{}",
                            lines.join("\n")
                        ),
                    },
                );
            }
        }

        let story_so_far = self
            .story_so_far(
                &input.project_id,
                &active_branch.id,
                input.book_number,
                input.chapter_number,
                input.scene_order,
            )
            .await?;
        if !story_so_far.is_empty() {
            hard_constraints.insert(
                0,
                HardConstraint {
                    id: "[STORY SO FAR]".into(),
                    statement: story_so_far,
                },
            );
        }

        let non_truncatable_cost =
            non_truncatable_prefix_tokens_scene_context(format_fmt, &hard_constraints);
        if non_truncatable_cost > budget_tokens {
            if for_prepare_scene {
                anyhow::bail!(
                    "budget_tokens ({budget_tokens}) too small to fit hard constraints (minimum required: {non_truncatable_cost} tokens). Increase budget_tokens or reduce world rules."
                );
            }
            budget_tokens =
                non_truncatable_cost.saturating_add(SCENE_CONTEXT_HARD_CONSTRAINT_HEADROOM_TOKENS);
        }

        let mut bundle = build_scene_context_bundle(
            format_fmt,
            budget_tokens,
            &hard_constraints,
            &novel_layer.subjects,
            &novel_layer,
            &scene_layer,
        );
        let budget_report = bundle
            .enforce_budget()
            .map_err(|err| anyhow::anyhow!(err.to_string()))?;
        apply_scene_context_bundle_trims(
            &budget_report.truncated_section_ids,
            &mut novel_layer,
            &mut scene_layer,
        );

        let novel_layer_truncated = !budget_report.truncated_section_ids.is_empty();

        let style_notes = novel_layer
            .style_directive
            .as_ref()
            .map(|directive| directive.style_notes.as_slice())
            .unwrap_or(novel_layer.reader_contract.style_notes.as_slice());
        let style_rules = novel_layer
            .style_directive
            .as_ref()
            .map(|directive| directive.style_rules.as_slice())
            .unwrap_or(&[]);
        let (compact_shelf_digest, mut voice_samples, mut scene_negatives) = self
            .assemble_fiction_writing_packet(
                &input.project_id,
                novel_layer.active_style_profile_id.as_deref(),
                style_notes,
                style_rules,
            )
            .await;
        let voice_sources = self
            .repository
            .list_voice_anchor_drafting_sources(&input.project_id)
            .await?;
        let (positive_anchors, anti_anchors) = self
            .select_voice_anchors_for_scene(
                &input.project_id,
                &active_branch.id,
                &ids,
                target_rating_enum.as_ref(),
                !novel_layer.system_overlays.is_empty(),
                |anchor| {
                    evidence_scope
                        .allows_cue(anchor.scene_id.as_deref(), voice_sources.get(&anchor.id))
                },
            )
            .await?;
        if !positive_anchors.is_empty() || !anti_anchors.is_empty() {
            let mut anchor_samples =
                Vec::with_capacity(positive_anchors.len() + voice_samples.len());
            for anchor in &positive_anchors {
                let speaker = anchor_speaker_label(anchor, &scene_layer.characters);
                anchor_samples.push(spindle_core::style::antislop::VoiceSample {
                    speaker,
                    excerpt: anchor.excerpt.clone(),
                    source: format!("voice_anchor:{}", anchor.id),
                });
            }
            anchor_samples.extend(voice_samples);
            voice_samples = anchor_samples;

            let mut anchor_negatives =
                Vec::with_capacity(anti_anchors.len() + scene_negatives.len());
            for anchor in anti_anchors {
                let note = match anchor
                    .note
                    .as_deref()
                    .map(str::trim)
                    .filter(|n| !n.is_empty())
                {
                    Some(note) => {
                        format!("{note} (avoid: {})", truncate_chars(&anchor.excerpt, 120))
                    }
                    None => format!(
                        "Avoid repeating this prose cadence/habit: {}",
                        truncate_chars(&anchor.excerpt, 140)
                    ),
                };
                anchor_negatives.push(spindle_core::style::antislop::SceneNegative {
                    shelf_id: None,
                    note,
                    source: format!("voice_anchor:{}", anchor.id),
                });
            }
            anchor_negatives.extend(scene_negatives);
            scene_negatives = anchor_negatives;
        }

        // Narrative context is fitted first. The extra room granted for hard
        // constraints does not increase the preferred budget for excerpts.
        let voice_fit = fit_voice_samples(voice_samples, preferred_budget, |samples| {
            let packet_markdown = format_writing_packet_markdown(
                compact_shelf_digest.as_ref(),
                samples,
                &scene_negatives,
            );
            estimate_scene_context_tokens_with_packet(
                format_fmt,
                &hard_constraints,
                &novel_layer,
                &scene_layer,
                &packet_markdown,
            )
        });

        Ok(SceneContextWithCoverage {
            output: SceneContextOutput {
                hard_constraints,
                canonical_facts: canonical_fact_read_models,
                novel: novel_layer,
                scene: scene_layer,
                budget: SceneContextBudgetMeta {
                    estimated_tokens: voice_fit.estimated_tokens,
                    token_budget: Some(budget_tokens),
                    novel_layer_truncated,
                    voice_samples_omitted: (voice_fit.omitted > 0).then_some(voice_fit.omitted),
                },
                compact_shelf_digest,
                voice_samples: voice_fit.kept,
                scene_negatives,
            },
            selected_voice_anchors: positive_anchors,
            bundle_estimated_tokens: budget_report.estimated_tokens,
            hard_constraint_tokens: non_truncatable_cost,
            truncated_section_ids: budget_report.truncated_section_ids,
            unavailable_passes,
        })
    }

    /// Use established planning records for the book's curve position.
    async fn book_intensity_plan(
        &self,
        project_id: &str,
        branch_lineage: &[String],
        book_number: i32,
    ) -> Result<(
        Option<i32>,
        Vec<crate::sqlite::json_records::StoredIntensityPoint>,
    )> {
        let curves = self
            .repository
            .list_pacing_curves_by_project(project_id)
            .await?;
        let intensity_points = branch_lineage
            .iter()
            .find_map(|branch_id| {
                curves
                    .iter()
                    .find(|curve| &curve.branch_id == branch_id && curve.book_number == book_number)
            })
            .map(|curve| curve.intensity_points.clone())
            .unwrap_or_default();
        if intensity_points.is_empty() {
            return Ok((None, intensity_points));
        }

        let configs = self
            .repository
            .list_pacing_configs_by_project(project_id)
            .await?;
        let configured_chapters = branch_lineage
            .iter()
            .find_map(|branch_id| configs.iter().find(|config| &config.branch_id == branch_id))
            .filter(|config| book_number <= config.total_planned_books)
            .map(|config| config.avg_chapters_per_book);
        let branch_id = branch_lineage
            .first()
            .context("missing effective pacing branch")?;
        let max_chapter = self
            .repository
            .list_chapter_plans_by_project_and_branch(project_id, branch_id)
            .await?
            .into_iter()
            .filter(|plan| plan.book_number == book_number)
            .map(|plan| plan.chapter_number)
            .chain(configured_chapters)
            .max();
        Ok((max_chapter, intensity_points))
    }

    /// Secret-knowledge gating (design §2.2): resolve, for one scene, which
    /// secret canonical facts must be withheld or enveloped, and produce the
    /// `[SECRETS IN PLAY]` hard-constraint block(s). This is the single
    /// chokepoint the context-assembly path calls; the per-carrier filtering
    /// (`apply_secret_visibility`) consumes the returned `SceneSecretGate` so no
    /// section decides secrecy on its own.
    ///
    /// `secret_facts` are the loaded canonical facts already flagged
    /// `secret = true`. The scene-scoping inputs (cast, POV, cursor, name map)
    /// ride in [`SceneSecretGateParams`].
    pub(super) async fn resolve_scene_secret_gate(
        &self,
        project_id: &str,
        branch_id: &str,
        secret_facts: &[crate::sqlite::records::CanonicalFact],
        params: &SceneSecretGateParams<'_>,
    ) -> Result<SceneSecretGate> {
        use crate::format::{
            SECRETS_IN_PLAY_CONSTRAINT_ID, SecretDecision, canonical_fact_value_display,
            resolve_secret_visibility, secret_in_play_block, story_index_from_placement,
        };
        use spindle_core::models::HardConstraint;

        let scene_cast = params.scene_cast;
        let pov = params.pov;
        let cursor = params.cursor;
        let name_of = params.name_of;

        // Resolve a roster of character ids to display names (unknown ids fall
        // back to the raw id so a roster line is never empty/misleading).
        let names = |ids: &[String]| -> Vec<String> {
            ids.iter()
                .map(|id| name_of.get(id).cloned().unwrap_or_else(|| id.clone()))
                .collect()
        };

        let mut gate = SceneSecretGate::default();
        for fact in secret_facts {
            if !fact.secret {
                continue;
            }
            // Circle-at-cursor: derived from the linked knowledge rows.
            let circle: Vec<(String, Option<i64>)> = self
                .repository
                .secret_circle_members(project_id, branch_id, &fact.id)
                .await?
                .into_iter()
                .map(|(character_id, learned_at)| {
                    let idx = learned_at.as_ref().map(story_index_from_placement);
                    (character_id, idx)
                })
                .collect();

            let decision = resolve_secret_visibility(
                &circle,
                scene_cast,
                pov,
                cursor,
                fact.concealment_note.as_deref(),
            );

            // Every gated secret leaves the normal carriers: it is withheld, or
            // it moves into the envelope block. In both cases it is stripped
            // from hard-constraint fact lines, read models, snapshots, and the
            // knowledge briefing — it only ever appears in [SECRETS IN PLAY].
            gate.gated_fact_ids.insert(fact.id.clone());
            gate.withheld_snapshot_facts
                .insert(snapshot_fact_string(fact));

            // Map the resolver's *id* rosters to display *names* so the block is
            // human-facing (design: "resolve character names from ids like other
            // blocks do"), keeping the pure formatter id-agnostic.
            let named_decision = match &decision {
                SecretDecision::Withhold => SecretDecision::Withhold,
                SecretDecision::Envelope {
                    known_to,
                    unaware_present,
                    concealment_note,
                } => SecretDecision::Envelope {
                    known_to: names(known_to),
                    unaware_present: names(unaware_present),
                    concealment_note: concealment_note.clone(),
                },
                SecretDecision::PovEnvelope {
                    known_to,
                    concealment_note,
                } => SecretDecision::PovEnvelope {
                    known_to: names(known_to),
                    concealment_note: concealment_note.clone(),
                },
            };

            if let Some(statement) = secret_in_play_block(
                &canonical_fact_value_display(fact),
                &named_decision,
                fact.concealment_note.as_deref(),
            ) {
                gate.envelope_blocks.push(HardConstraint {
                    id: SECRETS_IN_PLAY_CONSTRAINT_ID.to_string(),
                    statement,
                });
            }
        }
        Ok(gate)
    }

    /// Build the public `get_scene_context` tool envelope while keeping
    /// standards inclusion and markdown rendering in the application service
    /// boundary instead of the MCP transport adapter.
    pub async fn get_scene_context_envelope(
        &self,
        input: spindle_core::models::GetSceneContextInput,
    ) -> Result<spindle_core::models::SceneContextEnvelope> {
        let format = input
            .format
            .unwrap_or(spindle_core::models::ContextFormat::Markdown);
        let include_standards = input.wants_standards();
        let payload = self.get_scene_context(input).await?;
        let packet_markdown = crate::format::format_writing_packet_markdown(
            payload.compact_shelf_digest.as_ref(),
            &payload.voice_samples,
            &payload.scene_negatives,
        );
        let context_markdown =
            (format == spindle_core::models::ContextFormat::Markdown).then(|| {
                crate::format::format_scene_context_markdown_with_rendered_packet(
                    None,
                    &payload.hard_constraints,
                    &payload.novel,
                    &payload.scene,
                    &packet_markdown,
                )
            });

        Ok(spindle_core::models::SceneContextEnvelope {
            hard_constraints: payload.hard_constraints,
            standards: if include_standards {
                // Lead the standards block with the project-specific style
                // requirements so the genre-voice contract sits in the same
                // instruction the model reads first, not in a separate payload
                // it may deprioritize (the brief's Change 8).
                let mut standards = String::new();
                if let Some(directive) = payload
                    .novel
                    .style_directive
                    .as_ref()
                    .and_then(|directive| directive.render_markdown())
                {
                    standards.push_str(directive.trim_start());
                    standards.push_str("\n\n");
                }
                if !packet_markdown.is_empty() {
                    standards.push_str(&packet_markdown);
                    standards.push_str("\n\n");
                }
                standards.push_str(crate::guidance::standards_text());
                standards
            } else {
                String::new()
            },
            novel: payload.novel,
            scene: payload.scene,
            budget: payload.budget,
            compact_shelf_digest: payload.compact_shelf_digest,
            voice_samples: payload.voice_samples,
            scene_negatives: payload.scene_negatives,
            context_markdown,
        })
    }

    /// Specialised character-focused snapshot: same backbone as
    /// `get_entity` for the Character subject, but unpacks the voice
    /// profile / current_state / recent_appearances off the
    /// SubjectSnapshot for direct caller consumption. Mirrors
    /// services/mod.rs:9245..9310 in 705b835^.
    pub async fn get_character_snapshot(
        &self,
        input: spindle_core::models::GetCharacterSnapshotInput,
    ) -> Result<spindle_core::models::CharacterSnapshotOutput> {
        use spindle_core::models::{CharacterSnapshotOutput, StoryPlacement};
        use spindle_core::subject::{Subject, SubjectTable};

        self.repository.get_project(&input.project_id).await?;
        let active_branch = self.repository.get_active_branch(&input.project_id).await?;
        let branch = match input.branch_id.as_deref() {
            Some(branch_id) => {
                let branch = self.repository.get_branch(branch_id).await?;
                if branch.project_id.as_deref() != Some(input.project_id.as_str()) {
                    anyhow::bail!(
                        "branch {branch_id} does not belong to project {}",
                        input.project_id
                    );
                }
                branch
            }
            None => active_branch,
        };

        let character = self.repository.get_character(&input.character_id).await?;
        if character.project_id != input.project_id {
            anyhow::bail!(
                "character {} does not belong to project {}",
                input.character_id,
                input.project_id
            );
        }

        let placement = self
            .repository
            .list_scenes_by_project_and_branch(&input.project_id, &branch.id)
            .await?
            .last()
            .map(|scene| StoryPlacement {
                book_number: scene.book_number,
                chapter_number: scene.chapter_number,
                scene_order: Some(scene.scene_order),
                note: None,
            })
            .unwrap_or(StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                note: None,
            });

        let subject = Subject::new(SubjectTable::Character, character.id.clone())
            .map_err(|err| anyhow::anyhow!(err.to_string()))?;
        let snapshot = self
            .canon_routed_subject_snapshot(&input.project_id, &branch.id, &subject, &placement)
            .await?;

        Ok(CharacterSnapshotOutput {
            voice_profile: snapshot.voice_profile().cloned(),
            current_state: snapshot.current_state().cloned(),
            recent_appearances: snapshot.recent_appearances().to_vec(),
            snapshot,
        })
    }

    /// Assemble a deep `SubjectSnapshot` for an arbitrary entity on the
    /// requested branch (or the project's active branch when omitted).
    /// Mirrors services/mod.rs:9135..9184 in 705b835^. Backed by the
    /// freshly-ported `Repository::assemble_subject_snapshot` (commit
    /// d0e721d), which loads the entire `SnapshotBatchContext` for the
    /// branch and projects the requested subject through pure helpers.
    pub async fn get_entity(
        &self,
        input: spindle_core::models::GetEntityInput,
    ) -> Result<spindle_core::subject_snapshot::SubjectSnapshot> {
        use spindle_core::models::StoryPlacement;
        use spindle_core::subject::{Subject, SubjectTable};

        self.repository.get_project(&input.project_id).await?;
        let active_branch = self.repository.get_active_branch(&input.project_id).await?;
        let branch = match input.branch_id.as_deref() {
            Some(branch_id) => {
                let branch = self.repository.get_branch(branch_id).await?;
                if branch.project_id.as_deref() != Some(input.project_id.as_str()) {
                    anyhow::bail!(
                        "branch {branch_id} does not belong to project {}",
                        input.project_id
                    );
                }
                branch
            }
            None => active_branch,
        };

        if input.table == SubjectTable::Project {
            anyhow::bail!("get_entity does not support table=project");
        }

        let subject = Subject::new(input.table, input.entity_id)
            .map_err(|err| anyhow::anyhow!(err.to_string()))?;

        // Use the latest scene on the branch as the placement anchor;
        // fall back to (1,1,1) when the branch has no scenes yet so the
        // assembly's "as-of" filters still have a position to compare
        // against. Mirrors the reference behaviour.
        let placement = self
            .repository
            .list_scenes_by_project_and_branch(&input.project_id, &branch.id)
            .await?
            .last()
            .map(|scene| StoryPlacement {
                book_number: scene.book_number,
                chapter_number: scene.chapter_number,
                scene_order: Some(scene.scene_order),
                note: None,
            })
            .unwrap_or(StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                note: None,
            });

        self.canon_routed_subject_snapshot(&input.project_id, &branch.id, &subject, &placement)
            .await
    }

    /// Route snapshot reads through the cutover mode: legacy remains the default,
    /// shadow-read compares parity but still returns the legacy read, and
    /// canon-read uses the append-only projections.
    async fn canon_routed_subject_snapshot(
        &self,
        project_id: &str,
        branch_id: &str,
        subject: &spindle_core::subject::Subject,
        placement: &spindle_core::models::StoryPlacement,
    ) -> Result<spindle_core::subject_snapshot::SubjectSnapshot> {
        use spindle_core::canon::CanonCutoverModeV1;
        match self.repository.canon_cutover_mode(project_id).await? {
            CanonCutoverModeV1::CanonRead => {
                self.repository
                    .get_canon_projected_subject_snapshot(
                        project_id,
                        branch_id,
                        subject,
                        Some(placement),
                    )
                    .await
            }
            CanonCutoverModeV1::ShadowRead => {
                let legacy = self
                    .repository
                    .assemble_subject_snapshot(project_id, branch_id, subject, placement)
                    .await?;
                if let Ok(report) = self
                    .repository
                    .compare_canon_compatibility_shadow_reads(
                        project_id,
                        branch_id,
                        Some(placement.clone()),
                    )
                    .await
                    && !report.parity_clean
                {
                    tracing::warn!(
                        difference_count = report.differences.len(),
                        "canon shadow-read parity differs; legacy read retained"
                    );
                }
                Ok(legacy)
            }
            _ => {
                self.repository
                    .assemble_subject_snapshot(project_id, branch_id, subject, placement)
                    .await
            }
        }
    }

    /// Assemble a bounded, read-only scene preparation packet composing writer cursor
    /// state, chapter/scene purpose, branch-visible context, secret-gated canon,
    /// style guidance, optional research recall, and `DraftingPacketV1`.
    pub async fn prepare_scene(
        &self,
        input: spindle_core::models::PrepareSceneInput,
    ) -> Result<spindle_core::models::PrepareSceneOutput> {
        // Guidance, excerpts and their revision tokens must describe one view.
        let guarded = input.approved_context.is_some();
        let result = self
            .read_context_snapshot(self.prepare_scene_in_snapshot(input))
            .await;
        if guarded {
            result.map_err(|_| {
                anyhow::anyhow!("approved scene context is unavailable or has changed")
            })
        } else {
            result
        }
    }

    async fn prepare_scene_in_snapshot(
        &self,
        input: spindle_core::models::PrepareSceneInput,
    ) -> Result<spindle_core::models::PrepareSceneOutput> {
        use crate::format::{DEFAULT_SCENE_CONTEXT_BUDGET_TOKENS, fit_voice_samples};
        use spindle_core::models::{
            ContentRating, ContextFormat, GetSceneContextInput, PrepareSceneCoverage,
            PrepareSceneCursor, PrepareSceneEvidenceRef, PrepareSceneIntent, PrepareSceneOutput,
            PrepareScenePurpose, PrepareSceneResearchItem, PrepareSceneUnavailablePass,
            ResearchSearchInput, StoryPlacement,
        };

        let project = self.repository.get_project(&input.project_id).await?;
        let branch = match input
            .branch_id
            .as_deref()
            .map(str::trim)
            .filter(|branch_id| !branch_id.is_empty())
        {
            Some(branch_id) => {
                let branch = self.repository.get_branch(branch_id).await?;
                if branch.project_id.as_deref() != Some(project.id.as_str()) {
                    anyhow::bail!(
                        "branch {branch_id} does not belong to project {}",
                        project.id
                    );
                }
                branch
            }
            None => self.repository.get_active_branch(&project.id).await?,
        };

        let intent = input.intent.unwrap_or_default();
        let scenes = self
            .repository
            .list_scenes_resolved_for_branch(&project.id, &branch.id)
            .await?;
        let writer_position = self
            .repository
            .get_writer_position(&project.id, &branch.id)
            .await?;

        let cursor_scene = if let Some(position_scene_id) = writer_position
            .as_ref()
            .and_then(|pos| pos.scene_id.clone())
        {
            scenes
                .iter()
                .find(|candidate| candidate.id == position_scene_id)
                .cloned()
                .or_else(|| scenes.last().cloned())
        } else {
            scenes.last().cloned()
        };
        let cursor_index = cursor_scene
            .as_ref()
            .and_then(|scene| scenes.iter().position(|candidate| candidate.id == scene.id));
        let next_scene = cursor_index
            .and_then(|index| scenes.get(index + 1))
            .cloned();

        let writer_cursor = PrepareSceneCursor {
            cursor_scene_id: cursor_scene.as_ref().map(|scene| scene.id.clone()),
            cursor_placement: cursor_scene.as_ref().map(|scene| StoryPlacement {
                book_number: scene.book_number,
                chapter_number: scene.chapter_number,
                scene_order: Some(scene.scene_order),
                note: None,
            }),
            next_scene_id: next_scene.as_ref().map(|scene| scene.id.clone()),
            writer_intent: writer_position
                .as_ref()
                .map(|pos| crate::format::parse_writer_intent(&pos.intent)),
            notes: writer_position
                .as_ref()
                .and_then(|pos| pos.next_focus.clone())
                .or_else(|| project.notes.clone()),
        };

        // Resolve target scene / placement without mutating writer position.
        let mut target_scene: Option<crate::sqlite::records::Scene> = None;
        let mut resolved_chapter_id: Option<String> = None;
        let (book_number, chapter_number, scene_order) = if let Some(scene_id) = input
            .scene_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let scene = if let Some(found) = scenes.iter().find(|s| s.id == scene_id).cloned() {
                found
            } else {
                let raw = self.repository.get_scene(scene_id).await?;
                if raw.project_id != project.id || raw.branch_id != branch.id {
                    anyhow::bail!(
                        "scene {scene_id} does not belong to branch {} of project {}",
                        branch.id,
                        project.id
                    );
                }
                raw
            };
            let b = input.book_number.unwrap_or(scene.book_number);
            let c = input.chapter_number.unwrap_or(scene.chapter_number);
            let s = input.scene_order.unwrap_or(scene.scene_order);
            if b != scene.book_number || c != scene.chapter_number || s != scene.scene_order {
                anyhow::bail!(
                    "scene_id {} placement ({},{},{}) does not match requested placement ({},{},{})",
                    scene.id,
                    scene.book_number,
                    scene.chapter_number,
                    scene.scene_order,
                    b,
                    c,
                    s
                );
            }
            resolved_chapter_id = Some(scene.chapter_id.clone());
            target_scene = Some(scene);
            (b, c, s)
        } else if let Some(chapter_id) = input
            .chapter_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            let chapter = self.repository.get_chapter(chapter_id).await?;
            if chapter.project_id != project.id {
                anyhow::bail!("chapter does not belong to the requested project");
            }
            if let Some(b) = input.book_number
                && b > 0
                && b != chapter.book_number
            {
                anyhow::bail!("chapter_id {} does not match book_number {}", chapter_id, b);
            }
            if let Some(c) = input.chapter_number
                && c > 0
                && c != chapter.chapter_number
            {
                anyhow::bail!(
                    "chapter_id {} does not match chapter_number {}",
                    chapter_id,
                    c
                );
            }
            let b = chapter.book_number;
            let c = chapter.chapter_number;
            let s = input.scene_order.unwrap_or(1).max(1);
            resolved_chapter_id = Some(chapter.id);
            target_scene = scenes
                .iter()
                .find(|scene| {
                    scene.book_number == b && scene.chapter_number == c && scene.scene_order == s
                })
                .cloned();
            (b, c, s)
        } else if input.book_number.is_some() || input.chapter_number.is_some() {
            let b = input.book_number.unwrap_or(1);
            let c = input.chapter_number.unwrap_or(1);
            if b <= 0 || c <= 0 {
                anyhow::bail!("prepare_scene book_number and chapter_number must be positive");
            }
            let s = input.scene_order.unwrap_or(1).max(1);
            target_scene = scenes
                .iter()
                .find(|scene| {
                    scene.book_number == b && scene.chapter_number == c && scene.scene_order == s
                })
                .cloned();
            if let Some(scene) = target_scene.as_ref() {
                resolved_chapter_id = Some(scene.chapter_id.clone());
            }
            (b, c, s)
        } else if let Some(scene) = match intent {
            PrepareSceneIntent::Continue => next_scene.clone().or_else(|| cursor_scene.clone()),
            PrepareSceneIntent::Draft | PrepareSceneIntent::Revise => cursor_scene.clone(),
        } {
            let s = input.scene_order.unwrap_or(scene.scene_order).max(1);
            resolved_chapter_id = Some(scene.chapter_id.clone());
            if s == scene.scene_order {
                target_scene = Some(scene.clone());
            } else {
                target_scene = scenes
                    .iter()
                    .find(|candidate| {
                        candidate.book_number == scene.book_number
                            && candidate.chapter_number == scene.chapter_number
                            && candidate.scene_order == s
                    })
                    .cloned();
            }
            (scene.book_number, scene.chapter_number, s)
        } else {
            let s = input.scene_order.unwrap_or(1).max(1);
            (1, 1, s)
        };

        let chapters = self
            .repository
            .list_chapters_by_project(&project.id)
            .await?;
        let chapter_record = if let Some(chapter_id) = resolved_chapter_id.as_deref() {
            chapters.iter().find(|ch| ch.id == chapter_id).cloned()
        } else {
            chapters
                .iter()
                .find(|ch| ch.book_number == book_number && ch.chapter_number == chapter_number)
                .cloned()
        };
        if resolved_chapter_id.is_none() {
            resolved_chapter_id = chapter_record.as_ref().map(|ch| ch.id.clone());
        }

        let chapter_plan = self
            .repository
            .list_chapter_plans_by_project_and_branch(&project.id, &branch.id)
            .await?
            .into_iter()
            .find(|plan| plan.book_number == book_number && plan.chapter_number == chapter_number);

        let planned_scene = chapter_plan
            .as_ref()
            .and_then(|plan| plan.scenes.iter().find(|s| s.scene_order == scene_order));

        // When target_scene is inherited from an ancestor branch while chapter_plan was
        // authored on the requested branch (or when intent is Draft), prefer the branch
        // plan's cast/location/summary over the ancestor scene's defaults.
        let prefer_branch_plan = intent == PrepareSceneIntent::Draft
            || (target_scene
                .as_ref()
                .is_some_and(|s| s.branch_id != branch.id)
                && chapter_plan
                    .as_ref()
                    .is_some_and(|p| p.branch_id == branch.id));

        // A scene cast comes from the caller or the matching planned scene.
        let mut resolved_character_ids = input.character_ids;
        if resolved_character_ids.is_empty()
            && let Some(planned_scene) = planned_scene
        {
            for character_id in &planned_scene.character_ids {
                if !resolved_character_ids.contains(character_id) {
                    resolved_character_ids.push(character_id.clone());
                }
            }
        }

        let resolved_location_id = if let Some(loc_id) = input
            .location_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            loc_id.to_string()
        } else if prefer_branch_plan
            && let Some(loc_id) = planned_scene
                .and_then(|ps| ps.location_id.as_deref())
                .map(str::trim)
                .filter(|id| !id.is_empty())
        {
            loc_id.to_string()
        } else if let Some(loc_id) = target_scene
            .as_ref()
            .and_then(|s| s.location_id.as_deref())
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            loc_id.to_string()
        } else if let Some(loc_id) = planned_scene
            .and_then(|ps| ps.location_id.as_deref())
            .map(str::trim)
            .filter(|id| !id.is_empty())
        {
            loc_id.to_string()
        } else if let Some(loc_id) = scenes
            .iter()
            .filter(|s| s.book_number == book_number && s.chapter_number == chapter_number)
            .find_map(|s| {
                s.location_id
                    .as_deref()
                    .map(str::trim)
                    .filter(|id| !id.is_empty())
            })
        {
            loc_id.to_string()
        } else {
            let locations = self
                .repository
                .list_locations_by_project_and_branch(&project.id, &branch.id)
                .await?;
            locations.first().map(|loc| loc.id.clone()).ok_or_else(|| {
                anyhow::anyhow!(
                    "prepare_scene requires location_id or at least one location in the project"
                )
            })?
        };

        let pov_character_id = chapter_plan
            .as_ref()
            .and_then(|p| p.pov_character_id.clone())
            .or_else(|| resolved_character_ids.first().cloned());

        let planned_rating = planned_scene.and_then(|scene| scene.content_rating.clone());
        let saved_rating = target_scene
            .as_ref()
            .and_then(|scene| parse_content_rating_str(&scene.content_rating));
        // Revision and continuation carry saved prose, so their rating must
        // describe that manuscript even when a child branch has its own plan.
        let content_rating = match intent {
            PrepareSceneIntent::Draft => planned_rating
                .or_else(|| saved_rating.clone())
                .unwrap_or_default(),
            PrepareSceneIntent::Revise | PrepareSceneIntent::Continue if target_scene.is_some() => {
                saved_rating
                    .clone()
                    .ok_or_else(|| anyhow::anyhow!("saved scene has no valid content rating"))?
            }
            PrepareSceneIntent::Revise | PrepareSceneIntent::Continue => {
                planned_rating.unwrap_or_default()
            }
        };

        if let Some(approval) = &input.approved_context {
            anyhow::ensure!(
                craft::rating_clears(&content_rating, Some(&approval.max_content_rating)),
                "prepared scene exceeds the approved rating"
            );
        }

        // An omitted plan rating has historically allowed ordinary guidance.
        // Declared plan ratings must clear the effective manuscript rating.
        let clears_planned_rating = |rating: Option<&ContentRating>| {
            rating.is_none_or(|source| craft::rating_clears(source, Some(&content_rating)))
        };
        let cleared_planned_scene =
            planned_scene.filter(|scene| clears_planned_rating(scene.content_rating.as_ref()));
        let mut expected_beats = cleared_planned_scene
            .map(|ps| ps.beat_structure.clone())
            .unwrap_or_default();
        let mut chapter_guidance = None;
        let mut chapter_guidance_unavailable = false;
        if let Some(chapter_id) = resolved_chapter_id.as_deref()
            && let Some((outline, origin)) = self
                .repository
                .get_effective_chapter_outline(chapter_id, &branch.id)
                .await?
        {
            use crate::sqlite::repository::ChapterOutlineOrigin;

            if origin == ChapterOutlineOrigin::Derived {
                // A derived outline mirrors plan summaries. Reuse the cleared
                // summary so a stale or inherited mirror cannot bypass the gate.
                if expected_beats.is_empty()
                    && let Some(scene) = cleared_planned_scene
                    && !scene.summary.trim().is_empty()
                {
                    expected_beats.push(scene.summary.clone());
                }
            } else {
                // A scene link binds the beat to the visible manuscript scene,
                // even when its authoring order differs from the saved placement.
                let cleared_scene_id = target_scene
                    .as_ref()
                    .and_then(|target| scenes.iter().find(|scene| scene.id == target.id))
                    .filter(|scene| {
                        parse_content_rating_str(&scene.content_rating).is_some_and(|rating| {
                            craft::rating_clears(&rating, Some(&content_rating))
                        })
                    })
                    .map(|scene| scene.id.as_str());
                let outline_beats: Vec<_> = outline
                    .beats
                    .iter()
                    .filter(|beat| {
                        !beat.summary.trim().is_empty()
                            && match beat.scene_id.as_deref() {
                                Some(id) => cleared_scene_id == Some(id),
                                None => beat.order == scene_order,
                            }
                    })
                    .map(|beat| beat.summary.clone())
                    .collect();
                if !outline_beats.is_empty() {
                    expected_beats = outline_beats;
                }
            }
            if craft::has_free_form_chapter_guidance(&outline, origin) {
                chapter_guidance = craft::cleared_chapter_guidance(
                    &outline,
                    chapter_plan.as_ref(),
                    &scenes,
                    (book_number, chapter_number),
                    &content_rating,
                );
                chapter_guidance_unavailable = chapter_guidance.is_none();
            }
        }

        // The synopsis can describe any scene in the chapter plan.
        let plan_with_synopsis = chapter_plan
            .as_ref()
            .filter(|plan| !plan.synopsis.trim().is_empty());
        let cleared_plan_synopsis = plan_with_synopsis
            .filter(|plan| {
                plan.scenes
                    .iter()
                    .all(|scene| clears_planned_rating(scene.content_rating.as_ref()))
            })
            .map(|plan| plan.synopsis.as_str());
        let chapter_synopsis = cleared_plan_synopsis.map(str::to_owned).or_else(|| {
            chapter_record
                .as_ref()
                .and_then(|ch| ch.title.clone())
                .filter(|s| !s.trim().is_empty())
        });

        let scene_version = if let Some(scene) = target_scene.as_ref() {
            let versions = self.repository.list_scene_versions(&scene.id).await?;
            Some(versions.first().map(|v| v.version_number + 1).unwrap_or(1))
        } else {
            None
        };

        let planned_summary = cleared_planned_scene.map(|scene| scene.summary.as_str());
        let saved_summary = target_scene
            .as_ref()
            .filter(|_| {
                saved_rating
                    .as_ref()
                    .is_some_and(|source| craft::rating_clears(source, Some(&content_rating)))
            })
            .map(|scene| scene.summary.as_str());
        let nonblank_saved_summary = saved_summary.filter(|summary| !summary.trim().is_empty());
        let selected_planned_summary = if prefer_branch_plan {
            planned_summary.filter(|summary| !summary.trim().is_empty())
        } else {
            planned_summary.filter(|_| nonblank_saved_summary.is_none())
        };
        let scene_summary = selected_planned_summary
            .or(nonblank_saved_summary)
            .map(str::to_owned);

        // A plan with zero scenes is a current decision. Sending it lets the
        // writer distinguish a cleared plan from a legacy missing field.
        let chapter_placement =
            chapter_plan
                .as_ref()
                .map(|plan| spindle_core::models::PrepareSceneChapterPlacement {
                    planned_scene_count: plan.scenes.len() as u32,
                    is_closer: plan.scenes.iter().map(|scene| scene.scene_order).max()
                        == Some(scene_order),
                });
        let mut scene_purpose = PrepareScenePurpose {
            chapter_placement,
            chapter_synopsis,
            scene_title: chapter_record.as_ref().and_then(|ch| ch.title.clone()),
            scene_summary,
            planned_purpose: cleared_planned_scene
                .map(|scene| scene.purpose.trim())
                .filter(|purpose| !purpose.is_empty())
                .map(str::to_string),
            chapter_guidance,
            pov_character_id,
            location_id: resolved_location_id.clone(),
            character_ids: resolved_character_ids.clone(),
            content_rating,
            expected_beats,
            active_threads: Vec::new(),
        };

        let effective_budget = input
            .budget_tokens
            .unwrap_or(DEFAULT_SCENE_CONTEXT_BUDGET_TOKENS);
        let existing_prose_source = match intent {
            PrepareSceneIntent::Revise | PrepareSceneIntent::Continue => target_scene
                .as_ref()
                .map(|scene| scene.full_text.as_str())
                .filter(|text| !text.trim().is_empty()),
            PrepareSceneIntent::Draft => None,
        };
        let mut existing_prose_tokens = existing_prose_source
            .map(spindle_core::context_bundle::estimate_text_tokens)
            .unwrap_or(0);

        let scene_context_with_cov = self
            .get_scene_context_for_branch(
                GetSceneContextInput {
                    project_id: project.id.clone(),
                    chapter_id: resolved_chapter_id.clone(),
                    book_number,
                    chapter_number,
                    scene_order,
                    character_ids: resolved_character_ids.clone(),
                    location_id: resolved_location_id.clone(),
                    sections: None,
                    format: Some(ContextFormat::Markdown),
                    budget_tokens: Some(usize::MAX),
                    token_budget: None,
                    max_character_count: None,
                },
                Some(&branch.id),
                Some(&scene_purpose.content_rating),
            )
            .await?;

        #[cfg(test)]
        if let Ok(gate) = AFTER_SCENE_CONTEXT.try_with(std::sync::Arc::clone) {
            gate.0.notify_one();
            gate.1.notified().await;
        }

        // Clear planning normally survives supplementary context trims. If it
        // exceeds the available budget, fit whole directives after reserving
        // canon and any saved prose. The source plan stays in the dependency hash.
        let plan_budget = effective_budget
            .saturating_sub(scene_context_with_cov.hard_constraint_tokens)
            .saturating_sub(existing_prose_tokens);
        let planned_guidance_trimmed = fit_scene_plan_guidance(
            &mut scene_purpose,
            &writer_cursor,
            cleared_plan_synopsis.is_some(),
            selected_planned_summary.is_some(),
            plan_budget,
        );
        let purpose_cursor_tokens = purpose_and_cursor_chars(&scene_purpose, &writer_cursor) / 4;
        let hard_constraint_tokens = scene_context_with_cov
            .hard_constraint_tokens
            .saturating_add(purpose_cursor_tokens);
        if hard_constraint_tokens > effective_budget {
            anyhow::bail!(
                "budget_tokens ({effective_budget}) too small to fit hard constraints (minimum required: {hard_constraint_tokens} tokens). Increase budget_tokens or reduce world rules."
            );
        }

        let mut unavailable_passes = scene_context_with_cov.unavailable_passes;
        let planned_guidance_rating_limited = (planned_scene.is_some()
            && cleared_planned_scene.is_none())
            || (plan_with_synopsis.is_some() && cleared_plan_synopsis.is_none());
        if let Some(reason) = match (planned_guidance_trimmed, planned_guidance_rating_limited) {
            (true, true) => {
                Some("The preparation budget and scene's rating omitted some planned guidance.")
            }
            (true, false) => Some("The preparation budget omitted some planned guidance."),
            (false, true) => Some("Some planned guidance exceeds this scene's content rating."),
            (false, false) => None,
        } {
            unavailable_passes.push(PrepareSceneUnavailablePass {
                pass: "planned_guidance".into(),
                reason: reason.into(),
            });
        }
        if chapter_guidance_unavailable {
            unavailable_passes.push(PrepareSceneUnavailablePass {
                pass: "chapter_guidance".into(),
                reason: "Chapter guidance could not be cleared for this scene's rating.".into(),
            });
        }
        let selected_voice_anchors = scene_context_with_cov.selected_voice_anchors;
        let mut scene_context = scene_context_with_cov.output;
        let untruncated_section_tokens = scene_context_section_token_map(&scene_context);

        // Eliminate duplicated representations across top-level PrepareSceneOutput and novel.
        let mut reader_contract = std::mem::replace(
            &mut scene_context.novel.reader_contract,
            crate::format::empty_reader_contract(),
        );
        let mut style_directive = scene_context.novel.style_directive.take();
        scene_purpose.active_threads = std::mem::take(&mut scene_context.novel.active_threads);
        let world_rules_for_evidence = std::mem::take(&mut scene_context.novel.world_rules);

        // Optional research recall pass with bounded summaries.
        let mut research = Vec::new();
        let research_query = input
            .research_query
            .as_deref()
            .map(str::trim)
            .filter(|q| !q.is_empty());
        if let Some(query) = research_query {
            match self
                .research_search(ResearchSearchInput {
                    project_id: project.id.clone(),
                    branch_id: Some(branch.id.clone()),
                    query: query.to_string(),
                    tags: Vec::new(),
                    time_period: None,
                    location: None,
                    limit: Some(5),
                })
                .await
            {
                Ok(found) => {
                    for item in found.results {
                        let raw_summary = if item.preview.trim().is_empty()
                            || item.preview == item.title_or_summary
                        {
                            item.title_or_summary
                        } else {
                            format!("{}: {}", item.title_or_summary, item.preview)
                        };
                        research.push(PrepareSceneResearchItem {
                            id: item.id,
                            kind: item.item_type,
                            summary: truncate_chars(&raw_summary, 240),
                            source_id: item.source_title,
                        });
                    }
                }
                Err(err) => {
                    unavailable_passes.push(PrepareSceneUnavailablePass {
                        pass: "research_recall".to_string(),
                        reason: err.to_string(),
                    });
                }
            }
        }

        let placement = StoryPlacement {
            book_number,
            chapter_number,
            scene_order: Some(scene_order),
            note: None,
        };

        let dependency_tokens = self
            .compute_scene_preparation_dependencies(
                &project.id,
                &branch.id,
                &placement,
                target_scene.as_ref().map(|s| s.id.as_str()),
            )
            .await?;
        let context_revision_token = composite_context_revision_token(&dependency_tokens);
        // The revision describes the manuscript. Two valid requests at that
        // revision can still give writers different people, places, research
        // or excerpts. Bind the approval to the resolved view as well.
        let scope = serde_json::to_vec(&(
            &project.id,
            &branch.id,
            &placement,
            resolved_chapter_id.as_deref(),
            target_scene.as_ref().map(|scene| scene.id.as_str()),
            intent.as_str(),
            &context_revision_token,
            &resolved_character_ids,
            &resolved_location_id,
            effective_budget,
            research_query,
            &research,
        ))?;
        let preparation_id = format!("prep:{}", &generation_sha256_hex(&scope)[..16]);

        if let Some(approval) = &input.approved_context {
            // The approval, dependency tokens, and packet share the enclosing read snapshot.
            anyhow::ensure!(
                preparation_id == approval.expected_preparation_id
                    && context_revision_token == approval.expected_context_revision_token,
                "prepared scene does not match the approved request and revision"
            );
        }

        let mut existing_prose = existing_prose_source.map(str::to_owned);

        let current_scene_order = placement.scene_order.unwrap_or(1);
        let prior_memory_scenes: Vec<spindle_core::drafting::AcceptedSceneMemoryInputV1> = self
            .repository
            .list_scenes_resolved_for_branch(&project.id, &branch.id)
            .await?
            .into_iter()
            .filter(|scene| {
                scene.book_number == placement.book_number
                    && (scene.chapter_number, scene.scene_order)
                        < (placement.chapter_number, current_scene_order)
                    && !scene.full_text.trim().is_empty()
                    && matches!(
                        cross_rating_prose_disposition(
                            scene,
                            Some(scene_purpose.content_rating.as_str()),
                        ),
                        CrossRatingProse::Allowed
                    )
            })
            .map(|scene| spindle_core::drafting::AcceptedSceneMemoryInputV1 {
                scene_id: scene.id,
                chapter_number: scene.chapter_number.max(1) as u32,
                scene_order: scene.scene_order.max(1) as u32,
                text_sha256: generation_sha256_hex(scene.full_text.as_bytes()),
                text: scene.full_text,
                accepted: true,
            })
            .collect();
        let editorial_memory = spindle_core::drafting::build_editorial_memory(
            &spindle_core::drafting::EditorialMemoryBuildInputV1 {
                branch_id: branch.id.clone(),
                current_chapter: placement.chapter_number.max(1) as u32,
                current_scene_order: current_scene_order.max(1) as u32,
                scenes: prior_memory_scenes,
                rejected_text_hashes: Vec::new(),
                recent_scene_limit: spindle_core::drafting::DEFAULT_RECENT_MEMORY_SCENES,
            },
        );

        let mut drafting_packet_v1 = match build_drafting_packet_v1_for_prepare_scene(
            &preparation_id,
            &project.id,
            &branch.id,
            target_scene.as_ref(),
            scene_version,
            &placement,
            &dependency_tokens,
            &scene_purpose,
            &scene_context,
            &reader_contract,
            style_directive.as_ref(),
            &research,
            editorial_memory,
        ) {
            Ok(packet) => Some(packet),
            Err(reason) => {
                unavailable_passes.push(PrepareSceneUnavailablePass {
                    pass: "drafting_packet_v1".to_string(),
                    reason,
                });
                None
            }
        };

        let mut evidence_references = Vec::new();
        if let Some(scene) = target_scene.as_ref() {
            evidence_references.push(PrepareSceneEvidenceRef {
                id: scene.id.clone(),
                kind: "scene".to_string(),
                label: saved_summary.map_or_else(
                    || format!("Scene {scene_order}"),
                    |summary| truncate_chars(summary, 80),
                ),
            });
        }
        if let Some(plan) = chapter_plan.as_ref() {
            evidence_references.push(PrepareSceneEvidenceRef {
                id: plan.id.clone(),
                kind: "chapter_plan".to_string(),
                label: format!("Book {} Chapter {}", plan.book_number, plan.chapter_number),
            });
        }
        if !scene_context.scene.location.location_id.is_empty() {
            evidence_references.push(PrepareSceneEvidenceRef {
                id: scene_context.scene.location.location_id.clone(),
                kind: "location".to_string(),
                label: truncate_chars(&scene_context.scene.location.name, 80),
            });
        }
        for character in &scene_context.scene.characters {
            evidence_references.push(PrepareSceneEvidenceRef {
                id: character.character_id.clone(),
                kind: "character".to_string(),
                label: truncate_chars(&character.name, 80),
            });
        }
        for rule in &world_rules_for_evidence {
            evidence_references.push(PrepareSceneEvidenceRef {
                id: rule.rule_name.clone(),
                kind: "world_rule".to_string(),
                label: truncate_chars(&rule.rule_type, 80),
            });
        }
        for fact in &scene_context.canonical_facts {
            evidence_references.push(PrepareSceneEvidenceRef {
                id: fact.canonical_fact_id.clone(),
                kind: "canonical_fact".to_string(),
                label: truncate_chars(&fact.predicate, 80),
            });
        }
        for item in &research {
            evidence_references.push(PrepareSceneEvidenceRef {
                id: item.id.clone(),
                kind: "research".to_string(),
                label: truncate_chars(&item.kind, 80),
            });
        }

        let mut compact_shelf_digest = scene_context.compact_shelf_digest;
        let mut scene_negatives = scene_context.scene_negatives;
        let mut truncated_sections = scene_context_with_cov.truncated_section_ids;
        let push_truncated = |list: &mut Vec<String>, id: &str| {
            if !list.iter().any(|existing| existing == id) {
                list.push(id.to_string());
            }
        };

        if planned_guidance_trimmed {
            push_truncated(&mut truncated_sections, "planned_guidance");
        }

        let had_existing_prose = existing_prose.is_some();
        let had_research = !research.is_empty();
        let had_drafting_packet = drafting_packet_v1.is_some();
        let had_shelf_digest = compact_shelf_digest.is_some();
        let had_scene_negatives = !scene_negatives.is_empty();
        let had_evidence_references = !evidence_references.is_empty();

        let mut style_directive_tokens = style_directive
            .as_ref()
            .and_then(|d| d.render_markdown())
            .map(|m| spindle_core::context_bundle::estimate_text_tokens(&m))
            .unwrap_or(0);
        let mut shelf_digest_tokens = compact_shelf_digest
            .as_ref()
            .map(estimate_value_tokens)
            .unwrap_or(0);
        let mut scene_negatives_tokens = if scene_negatives.is_empty() {
            0
        } else {
            estimate_value_tokens(&scene_negatives)
        };
        let mut evidence_tokens = if evidence_references.is_empty() {
            0
        } else {
            estimate_value_tokens(&evidence_references)
        };
        let mut packet_tokens = drafting_packet_v1
            .as_ref()
            .map(estimate_value_tokens)
            .unwrap_or(0);
        let mut research_tokens = if research.is_empty() {
            0
        } else {
            estimate_value_tokens(&research)
        };

        // Whenever the compulsory prefix and incumbent both fit, exhaust the
        // supplementary context before considering any cut to the saved prose.
        let preserve_full_incumbent = had_existing_prose
            && existing_prose_tokens <= effective_budget.saturating_sub(hard_constraint_tokens);
        let bundle_tokens = if intent == PrepareSceneIntent::Revise || preserve_full_incumbent {
            // Charge the full compulsory prefix, including the scene context heading.
            let bundle_hard_tokens = untruncated_section_tokens
                .get("hard_constraints")
                .copied()
                .unwrap_or(0);
            scene_context_with_cov
                .bundle_estimated_tokens
                .saturating_sub(bundle_hard_tokens)
                .saturating_add(scene_context_with_cov.hard_constraint_tokens)
        } else {
            scene_context_with_cov.bundle_estimated_tokens
        };
        let mut estimated_tokens = bundle_tokens
            .saturating_add(purpose_cursor_tokens)
            .saturating_add(style_directive_tokens)
            .saturating_add(shelf_digest_tokens)
            .saturating_add(scene_negatives_tokens)
            .saturating_add(evidence_tokens)
            .saturating_add(packet_tokens)
            .saturating_add(research_tokens)
            .saturating_add(existing_prose_tokens);

        if estimated_tokens > effective_budget && drafting_packet_v1.is_some() {
            drafting_packet_v1 = None;
            estimated_tokens = estimated_tokens.saturating_sub(packet_tokens);
            packet_tokens = 0;
            push_truncated(&mut truncated_sections, "drafting_packet_v1");
        }
        if estimated_tokens > effective_budget && !evidence_references.is_empty() {
            evidence_references.clear();
            estimated_tokens = estimated_tokens.saturating_sub(evidence_tokens);
            evidence_tokens = 0;
            push_truncated(&mut truncated_sections, "evidence_references");
        }
        if estimated_tokens > effective_budget && !scene_negatives.is_empty() {
            scene_negatives.clear();
            estimated_tokens = estimated_tokens.saturating_sub(scene_negatives_tokens);
            scene_negatives_tokens = 0;
            push_truncated(&mut truncated_sections, "scene_negatives");
        }
        if estimated_tokens > effective_budget && compact_shelf_digest.is_some() {
            compact_shelf_digest = None;
            estimated_tokens = estimated_tokens.saturating_sub(shelf_digest_tokens);
            shelf_digest_tokens = 0;
            push_truncated(&mut truncated_sections, "compact_shelf_digest");
        }
        if estimated_tokens > effective_budget && !research.is_empty() {
            while estimated_tokens > effective_budget && !research.is_empty() {
                let removed = research.pop();
                if let Some(removed_item) = removed {
                    evidence_references
                        .retain(|r| !(r.kind == "research" && r.id == removed_item.id));
                }
                let new_research_tokens = if research.is_empty() {
                    0
                } else {
                    estimate_value_tokens(&research)
                };
                estimated_tokens = estimated_tokens
                    .saturating_sub(research_tokens)
                    .saturating_add(new_research_tokens);
                research_tokens = new_research_tokens;
            }
            push_truncated(&mut truncated_sections, "research");
        }

        const LOWER_SCENE_CONTEXT_SECTIONS: &[&str] = &[
            "semantic_references",
            "knowledge_briefing",
            "timeline_briefing",
            "economy_briefing",
            "future_knowledge_briefing",
            "pacing_directives",
            "narrative_promises_due",
            "system_overlays",
            "active_threads",
            "previous_scene_tail",
            "recent_chapter_prose",
            "subjects",
            "agency_check",
            "relationships",
        ];
        for &sec_id in LOWER_SCENE_CONTEXT_SECTIONS {
            if estimated_tokens <= effective_budget {
                break;
            }
            if !truncated_sections.iter().any(|s| s == sec_id) {
                let sec_cost = untruncated_section_tokens.get(sec_id).copied().unwrap_or(0);
                if sec_id == "active_threads" {
                    let original_count = scene_purpose.active_threads.len();
                    scene_purpose
                        .active_threads
                        .retain(|thread| thread.kind == "editorial");
                    if scene_purpose.active_threads.len() < original_count {
                        estimated_tokens = estimated_tokens
                            .saturating_sub(sec_cost)
                            .saturating_add(active_thread_tokens(&scene_purpose.active_threads));
                        push_truncated(&mut truncated_sections, sec_id);
                    }
                } else {
                    crate::format::apply_scene_context_bundle_trims(
                        &[sec_id.to_string()],
                        &mut scene_context.novel,
                        &mut scene_context.scene,
                    );
                    estimated_tokens = estimated_tokens.saturating_sub(sec_cost);
                    push_truncated(&mut truncated_sections, sec_id);
                }
            }
        }

        if estimated_tokens > effective_budget
            && existing_prose.is_some()
            && !preserve_full_incumbent
        {
            // The lower-context trims above leave only editorial threads. Reserve the
            // incumbent's budget before fitting those whole notes for a revision.
            let editorial_tokens = if intent == PrepareSceneIntent::Revise {
                active_thread_tokens(&scene_purpose.active_threads)
            } else {
                0
            };
            let other_tokens = estimated_tokens
                .saturating_sub(editorial_tokens)
                .saturating_sub(existing_prose_tokens)
                .max(hard_constraint_tokens);
            let allowed_tokens = effective_budget.saturating_sub(other_tokens);
            if allowed_tokens >= 8 && allowed_tokens < existing_prose_tokens {
                if let Some(prose) = existing_prose.as_mut() {
                    *prose = truncate_chars(prose, allowed_tokens * 4);
                }
                let new_prose_tokens = existing_prose
                    .as_deref()
                    .map(spindle_core::context_bundle::estimate_text_tokens)
                    .unwrap_or(0);
                estimated_tokens = other_tokens
                    .saturating_add(new_prose_tokens)
                    .saturating_add(editorial_tokens);
                existing_prose_tokens = new_prose_tokens;
                push_truncated(&mut truncated_sections, "existing_prose");
            }
        }

        if estimated_tokens > effective_budget && style_directive.is_some() {
            style_directive = None;
            estimated_tokens = estimated_tokens.saturating_sub(style_directive_tokens);
            style_directive_tokens = 0;
            push_truncated(&mut truncated_sections, "style_directive");
        }

        const UPPER_SCENE_CONTEXT_SECTIONS: &[&str] =
            &["characters", "world_state", "location", "reader_contract"];
        for &sec_id in UPPER_SCENE_CONTEXT_SECTIONS {
            if estimated_tokens <= effective_budget {
                break;
            }
            if !truncated_sections.iter().any(|s| s == sec_id) {
                let sec_cost = untruncated_section_tokens.get(sec_id).copied().unwrap_or(0);
                if sec_id == "reader_contract" {
                    reader_contract = crate::format::empty_reader_contract();
                } else {
                    crate::format::apply_scene_context_bundle_trims(
                        &[sec_id.to_string()],
                        &mut scene_context.novel,
                        &mut scene_context.scene,
                    );
                }
                estimated_tokens = estimated_tokens.saturating_sub(sec_cost);
                push_truncated(&mut truncated_sections, sec_id);
            }
        }

        if estimated_tokens > effective_budget && !scene_purpose.active_threads.is_empty() {
            let remaining_cost = estimated_tokens
                .saturating_sub(active_thread_tokens(&scene_purpose.active_threads))
                .max(hard_constraint_tokens);
            let available = effective_budget.saturating_sub(remaining_cost);
            let mut retained = Vec::new();
            let mut omitted = Vec::new();
            for thread in scene_purpose.active_threads.drain(..) {
                retained.push(thread);
                if active_thread_tokens(&retained) > available {
                    omitted.push(retained.pop().expect("thread was just appended").id);
                }
            }
            scene_purpose.active_threads = retained;
            estimated_tokens =
                remaining_cost.saturating_add(active_thread_tokens(&scene_purpose.active_threads));
            if !omitted.is_empty() {
                push_truncated(&mut truncated_sections, "active_threads");
                let ids = omitted
                    .iter()
                    .take(8)
                    .map(String::as_str)
                    .collect::<Vec<_>>()
                    .join(", ");
                unavailable_passes.push(PrepareSceneUnavailablePass {
                    pass: "editorial_guidance".into(),
                    reason: format!(
                        "The preparation budget omitted {} author-selected editorial notes. Inspect accepted items in the editorial queue for this scene. Omitted item IDs include {}.",
                        omitted.len(), ids,
                    ),
                });
            }
        }
        if estimated_tokens > effective_budget
            && existing_prose.is_some()
            && !preserve_full_incumbent
        {
            let other_tokens = estimated_tokens
                .saturating_sub(existing_prose_tokens)
                .max(hard_constraint_tokens);
            if effective_budget > other_tokens && effective_budget - other_tokens >= 4 {
                let allowed_tokens = effective_budget - other_tokens;
                if let Some(prose) = existing_prose.as_mut() {
                    *prose = truncate_chars(prose, allowed_tokens * 4);
                }
                let new_prose_tokens = existing_prose
                    .as_deref()
                    .map(spindle_core::context_bundle::estimate_text_tokens)
                    .unwrap_or(0);
                estimated_tokens = other_tokens.saturating_add(new_prose_tokens);
                let _ = (
                    packet_tokens,
                    evidence_tokens,
                    scene_negatives_tokens,
                    shelf_digest_tokens,
                    style_directive_tokens,
                    new_prose_tokens,
                );
            } else {
                existing_prose = None;
                estimated_tokens = other_tokens;
            }
            push_truncated(&mut truncated_sections, "existing_prose");
        }
        if intent == PrepareSceneIntent::Revise
            && truncated_sections
                .iter()
                .any(|section| section == "existing_prose")
            && let Some(scene) = target_scene.as_ref()
        {
            let disposition = if existing_prose.is_some() {
                "shortened"
            } else {
                "omitted"
            };
            unavailable_passes.push(PrepareSceneUnavailablePass {
                pass: "existing_prose".into(),
                reason: format!(
                    "The preparation budget {disposition} the incumbent prose. Read the complete full_text at bible://{} before revising.",
                    scene.id,
                ),
            });
        }
        estimated_tokens = estimated_tokens.max(hard_constraint_tokens);

        // Charge a single voice budget for the public and native representations.
        // Only a retained native packet can render the approved exemplars.
        let mut approved_exemplars = if drafting_packet_v1.is_some() {
            drafting_packet_exemplars(&selected_voice_anchors, &scene_context.voice_samples)
        } else {
            Vec::new()
        };
        let voice_fit = fit_voice_samples(
            scene_context.voice_samples,
            effective_budget.saturating_sub(estimated_tokens),
            |samples| estimate_prepared_voice_tokens(samples, &approved_exemplars),
        );
        estimated_tokens = estimated_tokens.saturating_add(voice_fit.estimated_tokens);
        if voice_fit.omitted > 0 {
            push_truncated(&mut truncated_sections, "voice_samples");
        }
        if let Some(packet) = &mut drafting_packet_v1 {
            approved_exemplars.retain(|exemplar| {
                voice_fit
                    .kept
                    .iter()
                    .any(|sample| sample.source == exemplar.item.source.source_id)
            });
            packet.source_versions.extend(
                approved_exemplars
                    .iter()
                    .map(|exemplar| exemplar.item.source.clone()),
            );
            packet.source_versions.sort();
            packet.voice.exemplars = approved_exemplars;
        }

        // Compute included vs truncated sections.
        const PREPARE_SCENE_SECTIONS: &[&str] = &[
            "reader_contract",
            "style_directive",
            "world_rules",
            "subjects",
            "system_overlays",
            "timeline_briefing",
            "future_knowledge_briefing",
            "pacing_directives",
            "narrative_promises_due",
            "knowledge_briefing",
            "semantic_references",
            "economy_briefing",
            "active_threads",
            "previous_scene_tail",
            "recent_chapter_prose",
            "location",
            "world_state",
            "characters",
            "relationships",
            "agency_check",
        ];
        let truncated_set: std::collections::HashSet<&str> =
            truncated_sections.iter().map(String::as_str).collect();
        let mut included_sections = vec!["hard_constraints".to_string()];
        for section in PREPARE_SCENE_SECTIONS {
            if !truncated_set.contains(*section)
                || (*section == "active_threads" && !scene_purpose.active_threads.is_empty())
            {
                included_sections.push((*section).to_string());
            }
        }
        for (section, was_present) in [
            ("compact_shelf_digest", had_shelf_digest),
            ("voice_samples", !voice_fit.kept.is_empty()),
            ("scene_negatives", had_scene_negatives),
            ("existing_prose", had_existing_prose),
            ("research", had_research),
            ("drafting_packet_v1", had_drafting_packet),
            ("evidence_references", had_evidence_references),
        ] {
            if was_present && (section == "voice_samples" || !truncated_set.contains(section)) {
                included_sections.push(section.to_string());
            }
        }

        let coverage = PrepareSceneCoverage {
            budget_tokens: effective_budget,
            estimated_tokens,
            hard_constraint_tokens,
            included_sections,
            truncated_sections,
            voice_samples_omitted: (voice_fit.omitted > 0).then_some(voice_fit.omitted),
            evidence_references,
            unavailable_passes,
        };

        Ok(PrepareSceneOutput {
            preparation_id,
            project_id: project.id,
            branch_id: branch.id,
            branch_name: branch.name,
            intent,
            placement,
            chapter_id: resolved_chapter_id,
            scene_id: target_scene.as_ref().map(|s| s.id.clone()),
            scene_version,
            context_revision_token,
            dependency_tokens,
            writer_cursor,
            scene_purpose,
            hard_constraints: scene_context.hard_constraints,
            reader_contract,
            style_directive,
            compact_shelf_digest,
            voice_samples: voice_fit.kept,
            scene_negatives,
            novel: scene_context.novel,
            scene: scene_context.scene,
            existing_prose,
            research,
            drafting_packet_v1,
            coverage,
        })
    }

    /// Evaluate whether a previously prepared scene packet's dependencies are still fresh
    /// against current project state on the given branch and placement.
    pub async fn check_prepare_scene_freshness(
        &self,
        project_id: &str,
        branch_id: &str,
        placement: &spindle_core::models::StoryPlacement,
        scene_id: Option<&str>,
        expected_dependencies: &spindle_core::models::ScenePreparationDependencies,
    ) -> Result<spindle_core::models::ScenePreparationFreshness> {
        let current_dependencies = self
            .compute_scene_preparation_dependencies(project_id, branch_id, placement, scene_id)
            .await?;
        let current_context_revision_token =
            composite_context_revision_token(&current_dependencies);

        let mut stale_components = Vec::new();
        if current_dependencies.scene_text_hash != expected_dependencies.scene_text_hash {
            stale_components.push("scene_text".to_string());
        }
        if current_dependencies.canon_snapshot_hash != expected_dependencies.canon_snapshot_hash {
            stale_components.push("canon".to_string());
        }
        if current_dependencies.style_revision_hash != expected_dependencies.style_revision_hash {
            stale_components.push("style".to_string());
        }
        if current_dependencies.plan_revision_hash != expected_dependencies.plan_revision_hash {
            stale_components.push("plan".to_string());
        }
        if current_dependencies.editorial_revision_hash
            != expected_dependencies.editorial_revision_hash
        {
            stale_components.push("editorial".to_string());
        }

        Ok(spindle_core::models::ScenePreparationFreshness {
            fresh: stale_components.is_empty(),
            current_context_revision_token,
            current_dependencies,
            stale_components,
        })
    }

    pub(crate) async fn compute_scene_preparation_dependencies(
        &self,
        project_id: &str,
        branch_id: &str,
        placement: &spindle_core::models::StoryPlacement,
        scene_id: Option<&str>,
    ) -> Result<spindle_core::models::ScenePreparationDependencies> {
        let project = self.repository.get_project(project_id).await?;
        let scenes = self
            .repository
            .list_scenes_resolved_for_branch(project_id, branch_id)
            .await?;
        let scene_order = placement.scene_order.unwrap_or(1);

        let target_scene = if let Some(id) = scene_id {
            scenes.iter().find(|s| s.id == id).cloned()
        } else {
            scenes
                .iter()
                .find(|s| {
                    s.book_number == placement.book_number
                        && s.chapter_number == placement.chapter_number
                        && s.scene_order == scene_order
                })
                .cloned()
        };

        let scene_text_hash = if let Some(scene) = target_scene.as_ref() {
            let versions = self.repository.list_scene_versions(&scene.id).await?;
            let version_number = versions.first().map(|v| v.version_number + 1).unwrap_or(1);
            let payload = serde_json::json!({
                "id": scene.id,
                "version_number": version_number,
                "summary": scene.summary,
                "full_text": scene.full_text,
                "tone": scene.tone,
                "location_id": scene.location_id,
                "content_rating": scene.content_rating,
            });
            Some(format!(
                "scene:{}",
                &generation_sha256_hex(&serde_json::to_vec(&payload).unwrap_or_default())[..16]
            ))
        } else {
            None
        };

        let mut characters = self
            .repository
            .list_characters_by_project_and_branch(project_id, branch_id)
            .await?;
        characters.sort_by(|a, b| a.id.cmp(&b.id));
        let character_ids: Vec<String> = characters.iter().map(|c| c.id.clone()).collect();
        let chapter_plan = self
            .repository
            .list_chapter_plans_by_project_and_branch(project_id, branch_id)
            .await?
            .into_iter()
            .find(|plan| {
                plan.book_number == placement.book_number
                    && plan.chapter_number == placement.chapter_number
            });
        // Include the two possible rating scopes for this placement. Prospective
        // drafting may explicitly prefer the plan, and a revision uses saved prose.
        let stored_rating = target_scene
            .as_ref()
            .and_then(|scene| parse_content_rating_str(&scene.content_rating));
        let planned_rating = chapter_plan
            .as_ref()
            .and_then(|plan| {
                plan.scenes
                    .iter()
                    .find(|scene| scene.scene_order == scene_order)
            })
            .and_then(|scene| scene.content_rating.as_ref());
        let editorial_position = (placement.book_number, placement.chapter_number);
        let revision_rating = stored_rating.as_ref().or(planned_rating);
        // Adding a plan at the saved rating cannot change the effective
        // character, voice or editorial evidence. Record an alternate view
        // only when a prospective draft could use a different rating.
        let alternate_rating = planned_rating.filter(|rating| Some(*rating) != revision_rating);
        let editorial_threads = self
            .editorial_threads(
                project_id,
                branch_id,
                editorial_position,
                Some(scene_order),
                revision_rating.map(|rating| rating.as_str()),
            )
            .await?;
        let mut plan_editorial_threads = Vec::new();
        if let Some(rating) = alternate_rating {
            plan_editorial_threads = self
                .editorial_threads(
                    project_id,
                    branch_id,
                    editorial_position,
                    Some(scene_order),
                    Some(rating.as_str()),
                )
                .await?;
        }
        let editorial_revision_hash =
            if editorial_threads.is_empty() && plan_editorial_threads.is_empty() {
                None
            } else {
                let payload = serde_json::to_vec(&(editorial_threads, plan_editorial_threads))?;
                Some(format!("editorial:{}", generation_sha256_hex(&payload)))
            };
        let states = self
            .repository
            .list_character_state_history_for_branch(project_id, branch_id)
            .await?;
        let branch_lineage = self
            .repository
            .resolve_branch_lineage(project_id, branch_id)
            .await?;
        let cue_history = self
            .repository
            .list_drafting_cue_history(project_id)
            .await?;
        let evidence_scope = craft::DraftingEvidenceScope {
            scenes: &scenes,
            cue_history: &cue_history,
            position: (placement.book_number, placement.chapter_number, scene_order),
            rating: revision_rating,
        };
        let entry_states = evidence_scope.entry_states(&states, &branch_lineage);
        let alternate_scope = alternate_rating.map(|rating| craft::DraftingEvidenceScope {
            rating: Some(rating),
            ..evidence_scope
        });
        let planned_entry_states = alternate_scope
            .as_ref()
            .map(|scope| scope.entry_states(&states, &branch_lineage));
        let mut character_states = Vec::new();
        for character in &characters {
            let emotional_profile = self
                .repository
                .find_character_emotional_profile(&character.id)
                .await?
                .and_then(craft::emotional_profile);
            let voice_profile = self
                .repository
                .find_character_voice_profile(&character.id)
                .await?;
            let voice_source = voice_profile
                .as_ref()
                .and_then(|profile| profile.established_in_scene_id.as_deref())
                .and_then(|id| scenes.iter().find(|scene| scene.id == id))
                .map(|scene| {
                    (
                        scene.book_number,
                        scene.chapter_number,
                        scene.scene_order,
                        &scene.content_rating,
                    )
                });
            character_states.push(serde_json::json!({
                "id": character.id,
                "name": character.name,
                "role": character.role,
                "summary": character.summary,
                "aliases": character.aliases,
                "emotional_profile": emotional_profile,
                "voice_profile": voice_profile.map(|profile| serde_json::json!({
                    "tone": profile.tone,
                    "vocabulary": profile.vocabulary,
                    "sentence_structure": profile.sentence_structure,
                    "tics": profile.tics,
                    "forbidden_words": profile.forbidden_words,
                    "example_lines": profile.example_lines,
                    "established_in_scene_id": profile.established_in_scene_id,
                    "drafting_source": profile.drafting_source,
                    "drafting_source_cleared": evidence_scope.allows_cue(
                        profile.established_in_scene_id.as_deref(), profile.drafting_source.as_ref()
                    ),
                    "planned_drafting_source_cleared": alternate_scope.as_ref().map(|scope| {
                        scope.allows_cue(profile.established_in_scene_id.as_deref(), profile.drafting_source.as_ref())
                    }),
                })),
                "voice_source": voice_source,
                "state": entry_states.get(character.id.as_str()).map(craft::snapshot_entry_state),
                "planned_state": planned_entry_states.as_ref()
                    .and_then(|states| states.get(character.id.as_str()))
                    .map(craft::snapshot_entry_state),
            }));
        }

        let mut relationships = if character_ids.is_empty() {
            Vec::new()
        } else {
            self.repository
                .list_relationships_for_characters(branch_id, &character_ids)
                .await?
        };
        relationships.sort_by(|a, b| (&a.in_id, &a.out_id).cmp(&(&b.in_id, &b.out_id)));
        let relationship_entries: Vec<_> = relationships
            .iter()
            .map(|r| {
                serde_json::json!({
                    "in_id": r.in_id,
                    "out_id": r.out_id,
                    "relationship_type": r.relationship_type,
                    "trust": r.trust,
                    "tension": r.tension,
                    "dynamics": r.dynamics,
                })
            })
            .collect();

        let mut locations = self
            .repository
            .list_locations_by_project_and_branch(project_id, branch_id)
            .await?;
        locations.sort_by(|a, b| a.id.cmp(&b.id));
        let mut location_entries = Vec::new();
        for loc in &locations {
            let ws = self
                .repository
                .get_world_state_for_location(branch_id, &loc.id)
                .await
                .ok()
                .flatten();
            location_entries.push(serde_json::json!({
                "id": loc.id,
                "name": loc.name,
                "kind": loc.kind,
                "realm": loc.realm,
                "summary": loc.summary,
                "world_state": ws.map(|w| serde_json::json!({
                    "controlling_faction": w.controlling_faction,
                    "status": w.status,
                    "prosperity": w.prosperity,
                    "stability": w.stability,
                    "threat_level": w.threat_level,
                    "sensory_details": w.sensory_details,
                })),
            }));
        }

        let all_world_rules = self
            .repository
            .list_world_rules_by_project_and_branch(project_id, branch_id)
            .await?;
        let mut lore_rules: Vec<_> = all_world_rules
            .iter()
            .filter(|r| !r.rule_type.eq_ignore_ascii_case("style"))
            .map(|r| (&r.id, &r.rule_name, &r.rule_type, &r.description, &r.notes))
            .collect();
        lore_rules.sort_by(|a, b| a.0.cmp(b.0));

        let mut style_rules: Vec<_> = all_world_rules
            .iter()
            .filter(|r| r.rule_type.eq_ignore_ascii_case("style"))
            .map(|r| (&r.id, &r.rule_name, &r.description))
            .collect();
        style_rules.sort_by(|a, b| a.0.cmp(b.0));

        let mut canonical_facts = self
            .repository
            .list_canonical_facts_by_project_and_branch(project_id, branch_id)
            .await?;
        canonical_facts.sort_by(|a, b| a.id.cmp(&b.id));
        let fact_entries: Vec<_> = canonical_facts
            .iter()
            .map(|f| {
                serde_json::json!({
                    "id": f.id,
                    "subject_table": f.subject_table,
                    "subject_id": f.subject_id,
                    "predicate": f.predicate,
                    "value_kind": f.value_kind,
                    "value_text": f.value_text,
                    "value_number": f.value_number,
                    "unit": f.unit,
                    "value_json": f.value_json,
                    "secret": f.secret,
                    "valid_from": f.valid_from,
                    "valid_until": f.valid_until,
                })
            })
            .collect();

        let mut knowledge_facts = self
            .repository
            .list_knowledge_facts_by_project_and_branch(project_id, branch_id)
            .await?;
        knowledge_facts.sort_by(|a, b| a.id.cmp(&b.id));
        let knowledge_entries: Vec<_> = knowledge_facts
            .iter()
            .map(|k| {
                (
                    &k.id,
                    &k.character_id,
                    &k.fact,
                    &k.learned_at,
                    &k.secret_of_fact_id,
                )
            })
            .collect();

        let mut future_knowledge = self
            .repository
            .list_future_knowledge_by_project_and_branch(project_id, branch_id)
            .await?;
        future_knowledge.sort_by(|a, b| a.id.cmp(&b.id));
        let future_knowledge_entries: Vec<_> = future_knowledge
            .iter()
            .map(|fk| {
                (
                    &fk.id,
                    &fk.character_id,
                    &fk.knowledge_summary,
                    &fk.learned_at,
                    &fk.expires_at,
                )
            })
            .collect();

        let mut promises = self
            .repository
            .list_narrative_promises_by_project_and_branch(project_id, branch_id)
            .await?;
        promises.sort_by(|a, b| a.id.cmp(&b.id));
        let promise_entries: Vec<_> = promises
            .iter()
            .map(|p| (&p.id, &p.description, &p.status, &p.planned_payoff))
            .collect();

        let mut timeline_events = self
            .repository
            .list_timeline_events_by_project_and_branch(project_id, branch_id)
            .await?;
        timeline_events.sort_by(|a, b| a.id.cmp(&b.id));
        let timeline_entries: Vec<_> = timeline_events
            .iter()
            .map(|t| (&t.id, &t.title, &t.event_type, &t.summary, &t.placement))
            .collect();

        let cursor_index = crate::format::story_index(
            placement.book_number,
            placement.chapter_number,
            scene_order,
        );
        let project_calendar = self
            .repository
            .get_project_calendar(project_id)
            .await?
            .map(|c| c.calendar);
        let current_clock = self
            .repository
            .latest_scene_clock_at_or_before(project_id, branch_id, cursor_index)
            .await?;
        let prior_clock = if cursor_index > 0 {
            self.repository
                .latest_scene_clock_at_or_before(project_id, branch_id, cursor_index - 1)
                .await?
        } else {
            None
        };
        let mut scene_clocks = self
            .repository
            .list_scene_clocks_by_project_and_branch(project_id, branch_id)
            .await?;
        scene_clocks.sort_by(|a, b| a.scene_id.cmp(&b.scene_id));
        let clock_entries: Vec<_> = scene_clocks
            .iter()
            .map(|c| {
                serde_json::json!({
                    "scene_id": c.scene_id,
                    "day_index": c.clock.day_index,
                    "time_of_day": c.clock.time_of_day,
                    "duration_days": c.clock.duration_days,
                    "precision": c.clock.precision,
                    "temporal_mode": c.temporal_mode,
                    "thread_key": c.thread_key,
                })
            })
            .collect();

        let quantity_schemes = self
            .repository
            .list_project_quantity_schemes(project_id, branch_id)
            .await?;
        let scheme_entries: Vec<_> = quantity_schemes.iter().map(|s| &s.scheme).collect();
        let quantity_states = self
            .repository
            .list_quantity_states_by_project_and_branch(project_id, branch_id)
            .await?;
        let quantity_state_entries: Vec<_> = quantity_states
            .iter()
            .filter(|q| {
                crate::format::story_index(q.book_number, q.chapter_number, q.scene_order)
                    <= cursor_index
            })
            .map(|q| {
                serde_json::json!({
                    "id": q.id,
                    "subject_table": q.subject_table,
                    "subject_id": q.subject_id,
                    "measure": q.measure,
                    "amount": q.state.amount,
                    "unit": q.state.unit,
                    "band": q.state.band,
                    "book_number": q.book_number,
                    "chapter_number": q.chapter_number,
                    "scene_order": q.scene_order,
                })
            })
            .collect();

        let mut prior_scenes: Vec<_> = scenes
            .iter()
            .filter(|s| {
                (s.book_number, s.chapter_number, s.scene_order)
                    < (placement.book_number, placement.chapter_number, scene_order)
            })
            .collect();
        prior_scenes.sort_by_key(|s| (s.book_number, s.chapter_number, s.scene_order));
        let prior_scene_entries: Vec<_> = prior_scenes
            .iter()
            .map(|s| {
                serde_json::json!({
                    "id": s.id,
                    "book_number": s.book_number,
                    "chapter_number": s.chapter_number,
                    "scene_order": s.scene_order,
                    "summary": s.summary,
                    "full_text": s.full_text,
                    "content_rating": s.content_rating,
                    "location_id": s.location_id,
                })
            })
            .collect();

        let chapter_summaries = self
            .repository
            .list_chapter_summaries_by_project_and_branch(project_id, branch_id)
            .await?;
        let prior_chapter_summaries: Vec<_> = chapter_summaries
            .iter()
            .filter(|s| {
                (s.book_number, s.chapter_number)
                    < (placement.book_number, placement.chapter_number)
            })
            .map(|s| (&s.id, s.book_number, s.chapter_number, &s.summary))
            .collect();

        let canon_payload = serde_json::json!({
            "characters": character_states,
            "relationships": relationship_entries,
            "locations": location_entries,
            "lore_rules": lore_rules,
            "canonical_facts": fact_entries,
            "knowledge_facts": knowledge_entries,
            "future_knowledge": future_knowledge_entries,
            "promises": promise_entries,
            "timeline_events": timeline_entries,
            "project_calendar": project_calendar,
            "current_clock": current_clock.as_ref().map(|c| (&c.scene_id, c.clock.day_index, c.clock.time_of_day, c.clock.duration_days, &c.clock.precision)),
            "prior_clock": prior_clock.as_ref().map(|c| (&c.scene_id, c.clock.day_index, c.clock.time_of_day, c.clock.duration_days, &c.clock.precision)),
            "scene_clocks": clock_entries,
            "quantity_schemes": scheme_entries,
            "quantity_states": quantity_state_entries,
            "prior_scenes": prior_scene_entries,
            "prior_chapter_summaries": prior_chapter_summaries,
        });
        let canon_snapshot_hash = format!(
            "canon:{}",
            &generation_sha256_hex(&serde_json::to_vec(&canon_payload).unwrap_or_default())[..16]
        );

        let active_style_profile =
            if let Some(profile_id) = project.active_style_profile_id.as_deref() {
                self.repository
                    .get_style_profile(project_id, profile_id)
                    .await
                    .ok()
                    .flatten()
            } else {
                None
            };
        let voice_sources = self
            .repository
            .list_voice_anchor_drafting_sources(project_id)
            .await?;
        let mut visible_voice_anchors = self
            .repository
            .list_voice_anchors_by_project_and_branch(project_id, branch_id, false)
            .await?;
        visible_voice_anchors.sort_by(|a, b| a.id.cmp(&b.id));
        let voice_anchor_evidence: Vec<_> = visible_voice_anchors
            .iter()
            .map(|anchor| {
                let source = voice_sources.get(&anchor.id);
                (
                    anchor,
                    source,
                    evidence_scope.allows_cue(anchor.scene_id.as_deref(), source),
                    alternate_scope
                        .as_ref()
                        .map(|scope| scope.allows_cue(anchor.scene_id.as_deref(), source)),
                )
            })
            .collect();
        let style_payload = serde_json::json!({
            "voice_anchors": voice_anchor_evidence,
            "genre": project.genre,
            "project_type": project.project_type,
            "reader_contract": project.reader_contract,
            "narrator_voice": project.narrator_voice,
            "active_style_profile_id": project.active_style_profile_id,
            "active_style_profile": active_style_profile.map(|p| serde_json::json!({
                "profile_id": p.profile_id,
                "name": p.name,
                "guidance": p.guidance,
            })),
            "style_rules": style_rules,
        });
        let style_revision_hash = format!(
            "style:{}",
            &generation_sha256_hex(&serde_json::to_vec(&style_payload).unwrap_or_default())[..16]
        );

        let chapters = self.repository.list_chapters_by_project(project_id).await?;
        let chapter_record = chapters.iter().find(|ch| {
            ch.book_number == placement.book_number && ch.chapter_number == placement.chapter_number
        });
        let chapter_outline = if let Some(ch) = chapter_record {
            self.repository
                .get_effective_chapter_outline(&ch.id, branch_id)
                .await?
        } else {
            None
        };
        let (planned_chapter_count, intensity_points) = self
            .book_intensity_plan(project_id, &branch_lineage, placement.book_number)
            .await?;
        // A later scene can change the clearance for chapter-wide authored
        // guidance even though it is outside this scene's prior prose.
        let chapter_guidance_ratings = chapter_outline
            .as_ref()
            .filter(|(outline, origin)| craft::has_free_form_chapter_guidance(outline, *origin))
            .map(|(outline, _)| {
                let saved_ratings = scenes
                    .iter()
                    .filter(|scene| {
                        (scene.book_number, scene.chapter_number)
                            == (placement.book_number, placement.chapter_number)
                    })
                    .map(|scene| (scene.scene_order, &scene.content_rating))
                    .collect::<Vec<_>>();
                (outline.guidance_source_rating.clone(), saved_ratings)
            });
        let plan_payload = serde_json::json!({
            "chapter_guidance_ratings": chapter_guidance_ratings,
            "planned_chapter_count": planned_chapter_count,
            "intensity_points": intensity_points,
            "chapter": chapter_record.map(|ch| serde_json::json!({
                "id": ch.id,
                "title": ch.title,
            })),
            "chapter_plan": chapter_plan.map(|plan| serde_json::json!({
                "id": plan.id,
                "synopsis": plan.synopsis,
                "pov_character_id": plan.pov_character_id,
                "scenes": plan.scenes,
                "plan_revision": plan.plan_revision,
                "target_theme_ids": plan.target_theme_ids,
                "target_conflict_ids": plan.target_conflict_ids,
                "target_plot_line_ids": plan.target_plot_line_ids,
            })),
            "chapter_outline": chapter_outline.map(|(outline, origin)| {
                use crate::sqlite::repository::ChapterOutlineOrigin;

                serde_json::json!({
                    "branch_id": outline.branch_id,
                    "updated_at": outline.updated_at,
                    "origin": match origin {
                        ChapterOutlineOrigin::Authored => "authored",
                        ChapterOutlineOrigin::Derived => "derived",
                        ChapterOutlineOrigin::Legacy => "legacy",
                    },
                    "format": outline.format,
                    "content": outline.content,
                    "beats": outline.beats,
                })
            }),
        });
        let plan_revision_hash = format!(
            "plan:{}",
            &generation_sha256_hex(&serde_json::to_vec(&plan_payload).unwrap_or_default())[..16]
        );

        Ok(spindle_core::models::ScenePreparationDependencies {
            scene_text_hash,
            canon_snapshot_hash,
            style_revision_hash,
            plan_revision_hash,
            editorial_revision_hash,
        })
    }
}

pub(crate) struct SceneContextWithCoverage {
    pub output: spindle_core::models::SceneContextOutput,
    pub selected_voice_anchors: Vec<spindle_core::models::VoiceAnchor>,
    pub bundle_estimated_tokens: usize,
    pub hard_constraint_tokens: usize,
    pub truncated_section_ids: Vec<String>,
    pub unavailable_passes: Vec<spindle_core::models::PrepareSceneUnavailablePass>,
}

pub(super) fn composite_context_revision_token(
    deps: &spindle_core::models::ScenePreparationDependencies,
) -> String {
    let payload = serde_json::to_vec(deps).unwrap_or_default();
    format!("ctxrev:{}", &generation_sha256_hex(&payload)[..16])
}

fn truncate_chars(text: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }
    if text.chars().count() <= max_chars {
        return text.to_string();
    }
    let keep = max_chars.saturating_sub(3);
    if keep == 0 {
        return text.chars().take(max_chars).collect();
    }
    let mut out: String = text.chars().take(keep).collect();
    out.push_str("...");
    out
}

fn estimate_value_tokens(value: &impl serde::Serialize) -> usize {
    serde_json::to_value(value)
        .map(|v| spindle_core::context_bundle::estimate_json_tokens(&v))
        .unwrap_or(0)
}

fn purpose_and_cursor_chars(
    purpose: &spindle_core::models::PrepareScenePurpose,
    cursor: &spindle_core::models::PrepareSceneCursor,
) -> usize {
    [
        purpose.chapter_synopsis.as_deref(),
        purpose.scene_title.as_deref(),
        purpose.scene_summary.as_deref(),
        purpose.planned_purpose.as_deref(),
        cursor.notes.as_deref(),
    ]
    .into_iter()
    .flatten()
    .chain(purpose.expected_beats.iter().map(String::as_str))
    .map(|text| text.chars().count() + 1)
    .sum::<usize>()
        + purpose.chapter_guidance.as_ref().map_or(0, |guidance| {
            "- Chapter guidance: ".len() + guidance.content.chars().count() + 1
        })
}

fn fit_scene_plan_guidance(
    purpose: &mut spindle_core::models::PrepareScenePurpose,
    cursor: &spindle_core::models::PrepareSceneCursor,
    has_planned_synopsis: bool,
    has_planned_summary: bool,
    budget_tokens: usize,
) -> bool {
    if purpose_and_cursor_chars(purpose, cursor) / 4 <= budget_tokens {
        return false;
    }

    let synopsis = if has_planned_synopsis {
        purpose.chapter_synopsis.take()
    } else {
        None
    };
    let summary = if has_planned_summary {
        purpose.scene_summary.take()
    } else {
        None
    };
    let planned_purpose = purpose.planned_purpose.take();
    let guidance = purpose.chapter_guidance.take();
    let mut beats = std::mem::take(&mut purpose.expected_beats);

    let mut remaining_chars = budget_tokens
        .saturating_mul(4)
        .saturating_sub(purpose_and_cursor_chars(purpose, cursor));
    let mut omitted = false;
    let mut fits = |text: &str, heading_chars: usize| {
        let cost = heading_chars + text.chars().count() + 1;
        if let Some(left) = remaining_chars.checked_sub(cost) {
            remaining_chars = left;
            true
        } else {
            omitted = true;
            false
        }
    };

    purpose.planned_purpose = planned_purpose.filter(|text| fits(text, 0));
    // Prefer the final beat for the closer, without changing narrative order.
    let closing_beat = if purpose.chapter_placement.is_some_and(|slot| slot.is_closer) {
        beats.pop().filter(|text| fits(text, 0))
    } else {
        None
    };
    beats.retain(|text| fits(text, 0));
    beats.extend(closing_beat);
    purpose.expected_beats = beats;
    purpose.chapter_guidance =
        guidance.filter(|guidance| fits(&guidance.content, "- Chapter guidance: ".len()));
    if has_planned_summary {
        purpose.scene_summary = summary.filter(|text| fits(text, 0));
    }
    if has_planned_synopsis {
        purpose.chapter_synopsis = synopsis.filter(|text| fits(text, 0));
    }
    omitted
}

fn active_thread_tokens(threads: &[spindle_core::models::ActiveThreadSummary]) -> usize {
    let markdown = crate::format::format_scene_context_active_threads_markdown(threads);
    spindle_core::context_bundle::estimate_text_tokens(markdown.trim_start_matches('\n'))
}

fn scene_context_section_token_map(
    scene_context: &spindle_core::models::SceneContextOutput,
) -> std::collections::BTreeMap<String, usize> {
    use spindle_core::models::ContextFormat;
    let bundle = crate::format::build_scene_context_bundle(
        ContextFormat::Markdown,
        usize::MAX,
        &scene_context.hard_constraints,
        &scene_context.novel.subjects,
        &scene_context.novel,
        &scene_context.scene,
    );
    bundle
        .sections()
        .iter()
        .map(|sec| {
            (
                sec.id().to_string(),
                sec.token_estimate(ContextFormat::Markdown),
            )
        })
        .collect()
}

fn parse_content_rating_str(raw: &str) -> Option<spindle_core::models::ContentRating> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "general" => Some(spindle_core::models::ContentRating::General),
        "teen" => Some(spindle_core::models::ContentRating::Teen),
        "mature" => Some(spindle_core::models::ContentRating::Mature),
        "explicit" => Some(spindle_core::models::ContentRating::Explicit),
        _ => None,
    }
}

enum CrossRatingProse {
    Allowed,
    Elided { summary: String, reason: String },
    Withheld,
}

fn cross_rating_prose_disposition(
    scene: &crate::sqlite::records::Scene,
    target_rating: Option<&str>,
) -> CrossRatingProse {
    let Some(source) = parse_content_rating_str(&scene.content_rating) else {
        return CrossRatingProse::Withheld;
    };
    let target = target_rating.and_then(parse_content_rating_str);
    if craft::rating_clears(&source, target.as_ref()) {
        return CrossRatingProse::Allowed;
    }
    let source = source.as_str();
    let reason = match target {
        Some(rating) => format!(
            "previous scene is {source}. This scene is rated {}. Its context uses the previous scene summary in place of higher-rated prose",
            rating.as_str()
        ),
        None => format!(
            "previous scene is {source} and this scene has no planned content rating, so its closing prose is replaced by the scene summary until the rating is known"
        ),
    };
    let summary = scene.summary.trim();
    if summary.is_empty() {
        CrossRatingProse::Withheld
    } else {
        CrossRatingProse::Elided {
            summary: summary.to_string(),
            reason,
        }
    }
}

fn anchor_speaker_label(
    anchor: &spindle_core::models::VoiceAnchor,
    scene_characters: &[spindle_core::models::CharacterStateSummary],
) -> String {
    if let Some(character_id) = anchor.character_id.as_deref()
        && let Some(character) = scene_characters
            .iter()
            .find(|c| c.character_id == character_id)
    {
        return character.name.clone();
    }
    match anchor.kind {
        spindle_core::models::VoiceAnchorKind::NarratorVoice => "Narrator".to_string(),
        spindle_core::models::VoiceAnchorKind::CharacterDialogue => anchor
            .character_id
            .clone()
            .unwrap_or_else(|| "Dialogue".to_string()),
        spindle_core::models::VoiceAnchorKind::ActionRhythm => "Action Rhythm".to_string(),
        spindle_core::models::VoiceAnchorKind::IntimacyChemistry => "Chemistry".to_string(),
        spindle_core::models::VoiceAnchorKind::SystemVoice => "System".to_string(),
        spindle_core::models::VoiceAnchorKind::AntiExample => "Avoid".to_string(),
    }
}

fn normalize_scene_type(tone: Option<&str>) -> Option<String> {
    let normalized = tone?.trim().to_lowercase().replace('_', "-");
    match normalized.as_str() {
        "action" | "quiet-interior" | "dialogue-heavy" | "reveal" | "chapter-closer" => {
            Some(normalized)
        }
        _ => None,
    }
}

fn infer_pov_person_and_tense(
    style_directive: Option<&spindle_core::style::StyleDirective>,
    reader_contract: &spindle_core::models::ReaderContract,
) -> (
    spindle_core::drafting::NarrativePerson,
    spindle_core::drafting::NarrativeTense,
) {
    use spindle_core::drafting::{NarrativePerson, NarrativeTense};

    let mut haystack = String::new();
    haystack.push_str(&reader_contract.promise);
    for note in &reader_contract.style_notes {
        haystack.push(' ');
        haystack.push_str(note);
    }
    if let Some(dir) = style_directive {
        haystack.push(' ');
        haystack.push_str(&dir.promise);
        for note in &dir.style_notes {
            haystack.push(' ');
            haystack.push_str(note);
        }
        for rule in &dir.style_rules {
            haystack.push(' ');
            haystack.push_str(&rule.description);
        }
        if let Some(voice) = &dir.narrator_voice {
            for note in &voice.notes {
                haystack.push(' ');
                haystack.push_str(note);
            }
        }
    }
    let lower = haystack.to_ascii_lowercase();
    let person = if lower.contains("first person")
        || lower.contains("first-person")
        || lower.contains("1st person")
    {
        NarrativePerson::First
    } else {
        NarrativePerson::Third
    };
    let tense = if lower.contains("present tense") || lower.contains("present-tense") {
        NarrativeTense::Present
    } else {
        NarrativeTense::Past
    };
    (person, tense)
}

fn format_emotional_state(state: &std::collections::BTreeMap<String, serde_json::Value>) -> String {
    let mut parts = Vec::new();
    for (k, v) in state {
        let rendered_val = match v {
            serde_json::Value::String(s) => s.trim().to_string(),
            other => other.to_string(),
        };
        if !rendered_val.is_empty() {
            parts.push(format!("{}: {rendered_val}", k.trim()));
        }
    }
    truncate_chars(&parts.join(", "), 120)
}

fn map_constraint_kind(id: &str, statement: &str) -> spindle_core::drafting::ConstraintKind {
    use spindle_core::drafting::ConstraintKind;
    let combined = format!(
        "{} {}",
        id.to_ascii_lowercase(),
        statement.to_ascii_lowercase()
    );
    if combined.contains("style directive")
        || combined.contains("author lock")
        || combined.contains("boundary")
    {
        ConstraintKind::AuthorLock
    } else if combined.contains("knowledge") || combined.contains("secret") {
        ConstraintKind::Knowledge
    } else if combined.contains("clock") || combined.contains("chronolog") {
        ConstraintKind::Time
    } else if combined.contains("location") {
        ConstraintKind::Location
    } else {
        ConstraintKind::Canon
    }
}

fn format_canonical_fact_item(
    fact: &spindle_core::models::CanonicalFactReadModel,
) -> Option<String> {
    let val = if let Some(text) = fact
        .value_text
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
    {
        text.to_string()
    } else if let Some(num) = fact.value_number {
        match fact
            .value_unit
            .as_deref()
            .map(str::trim)
            .filter(|s| !s.is_empty())
        {
            Some(unit) => format!("{num} {unit}"),
            None => num.to_string(),
        }
    } else {
        fact.value_json.as_ref()?.to_string()
    };
    let subject = fact
        .subject_id
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|id| format!("{}:{id}", fact.subject_table))
        .unwrap_or_else(|| fact.subject_table.clone());
    Some(truncate_chars(
        &format!(
            "{} -> {} = {} (scope: {})",
            subject,
            fact.predicate.trim(),
            val,
            fact.scope.trim()
        ),
        200,
    ))
}

fn format_prior_scene_tail_text(
    context: &spindle_core::models::SceneContextOutput,
) -> Option<String> {
    if !context.novel.recent_chapter_prose.is_empty() {
        let mut blocks = Vec::new();
        for excerpt in &context.novel.recent_chapter_prose {
            let body = excerpt.prose.trim();
            if body.is_empty() {
                continue;
            }
            if let Some(reason) = excerpt
                .elided_reason
                .as_deref()
                .map(str::trim)
                .filter(|r| !r.is_empty())
            {
                blocks.push(format!(
                    "### Ch {}.{}\n[prose withheld — {}]\nSummary: {body}",
                    excerpt.chapter_number, excerpt.scene_order, reason
                ));
            } else if excerpt.truncated {
                blocks.push(format!(
                    "### Ch {}.{} (continued)\n…{body}",
                    excerpt.chapter_number, excerpt.scene_order
                ));
            } else {
                blocks.push(format!(
                    "### Ch {}.{}\n{body}",
                    excerpt.chapter_number, excerpt.scene_order
                ));
            }
        }
        let combined = blocks.join("\n\n");
        return crate::format::scene_tail_paragraph_safe(&combined, 4_800).map(|(text, _)| text);
    }

    context.novel.previous_scene_tail.as_ref().and_then(|tail| {
        let body = tail.excerpt.trim();
        if body.is_empty() {
            return None;
        }
        let raw = match tail
            .elided_reason
            .as_deref()
            .map(str::trim)
            .filter(|r| !r.is_empty())
        {
            Some(reason) => format!("[prose withheld — {reason}]\nSummary: {body}"),
            None => body.to_string(),
        };
        crate::format::scene_tail_paragraph_safe(&raw, 4_800).map(|(text, _)| text)
    })
}

fn scope_editorial_memory(
    mut mem: spindle_core::drafting::EditorialMemory,
    source_versions: &mut Vec<spindle_core::drafting::PacketSource>,
) -> spindle_core::drafting::EditorialMemory {
    let mut scope_bucket = |prefix: &str, items: &mut [spindle_core::drafting::PacketItem]| {
        for (idx, item) in items.iter_mut().enumerate() {
            source_versions.push(item.source.clone());
            item.proposition_id = format!("{prefix}:{idx}:{}", item.proposition_id);
        }
    };
    scope_bucket("ed:open", &mut mem.recent_openings);
    scope_bucket("ed:end", &mut mem.recent_endings);
    scope_bucket("ed:img", &mut mem.recurring_images);
    scope_bucket("ed:phr", &mut mem.repeated_phrases);
    scope_bucket("ed:pace", &mut mem.pacing_history);
    mem
}

#[allow(clippy::too_many_arguments)]
fn build_drafting_packet_v1_for_prepare_scene(
    preparation_id: &str,
    project_id: &str,
    branch_id: &str,
    target_scene: Option<&crate::sqlite::records::Scene>,
    scene_version: Option<i32>,
    placement: &spindle_core::models::StoryPlacement,
    dependencies: &spindle_core::models::ScenePreparationDependencies,
    purpose: &spindle_core::models::PrepareScenePurpose,
    context: &spindle_core::models::SceneContextOutput,
    reader_contract: &spindle_core::models::ReaderContract,
    style_directive: Option<&spindle_core::style::StyleDirective>,
    research: &[spindle_core::models::PrepareSceneResearchItem],
    editorial_memory: spindle_core::drafting::EditorialMemory,
) -> std::result::Result<spindle_core::drafting::DraftingPacketV1, String> {
    use spindle_core::drafting::{
        CraftRubric, DraftingPacketV1, EmotionShift, PacketChapter, PacketConstraint,
        PacketContinuity, PacketItem, PacketLocation, PacketParticipant, PacketPov, PacketSource,
        PacketVoice, SceneCardV1, TargetWords, ValueShift,
    };

    let pov_char = match purpose.pov_character_id.as_deref() {
        Some(pov_id) => context
            .scene
            .characters
            .iter()
            .find(|character| character.character_id == pov_id)
            .ok_or_else(|| {
                format!("assigned POV {pov_id} has no character context for this scene")
            })?,
        None => context.scene.characters.first().ok_or_else(|| {
            "no POV or scene character available for the drafting packet".to_string()
        })?,
    };

    let plan_source = PacketSource {
        branch_id: branch_id.to_string(),
        source_id: format!(
            "plan:{}:{}:{}",
            placement.book_number,
            placement.chapter_number,
            placement.scene_order.unwrap_or(1)
        ),
        revision_hash: dependencies.plan_revision_hash.clone(),
    };
    let canon_source = PacketSource {
        branch_id: branch_id.to_string(),
        source_id: format!("canon:{project_id}"),
        revision_hash: dependencies.canon_snapshot_hash.clone(),
    };

    let mut source_versions = vec![plan_source.clone(), canon_source.clone()];

    let raw_goal = purpose
        .scene_summary
        .as_deref()
        .filter(|s| !s.trim().is_empty())
        .or_else(|| purpose.expected_beats.first().map(String::as_str))
        .or(purpose.chapter_synopsis.as_deref())
        .unwrap_or("Advance the planned scene beat");
    let goal = truncate_chars(raw_goal, 160);

    let raw_turn = purpose
        .expected_beats
        .last()
        .map(String::as_str)
        .or(purpose.scene_summary.as_deref())
        .unwrap_or("Deliver the scene's narrative turn");
    let turn = truncate_chars(raw_turn, 160);

    let participants = context
        .scene
        .characters
        .iter()
        .map(|c| PacketParticipant {
            id: c.character_id.clone(),
            display_name: c.name.clone(),
            role: c.role.clone(),
        })
        .collect();

    let (person, tense) = infer_pov_person_and_tense(style_directive, reader_contract);
    let entry_emotion = format_emotional_state(&pov_char.emotional_state);

    let planned_purpose = purpose.planned_purpose.as_deref();

    let scene_order = placement.scene_order.unwrap_or(1).max(1);
    let scene_index = scene_order as u32;
    let planned_scene_count = purpose
        .chapter_placement
        .map(|slot| slot.planned_scene_count)
        .filter(|&count| count > 0);
    let is_closer = purpose.chapter_placement.is_some_and(|slot| slot.is_closer);

    let char_name = |id: &str| -> String {
        context
            .scene
            .characters
            .iter()
            .find(|c| c.character_id == id)
            .map(|c| c.name.trim().to_string())
            .filter(|s| !s.is_empty())
            .unwrap_or_else(|| id.to_string())
    };
    let relationship_opposition = context
        .scene
        .relationships
        .iter()
        .filter(|rel| rel.tension >= 4)
        .max_by_key(|rel| rel.tension)
        .map(|rel| {
            let src = char_name(&rel.source_character_id);
            let dst = char_name(&rel.target_character_id);
            let dyn_note = rel
                .dynamics
                .iter()
                .map(|s| s.trim())
                .find(|s| !s.is_empty());
            match dyn_note {
                Some(note) => format!(
                    "{src} vs {dst} ({}, tension {}): {note}",
                    rel.relationship_type.trim(),
                    rel.tension
                ),
                None => format!(
                    "{src} vs {dst} ({}, tension {})",
                    rel.relationship_type.trim(),
                    rel.tension
                ),
            }
        });
    let conflict_thread = purpose
        .active_threads
        .iter()
        .find(|t| t.kind.eq_ignore_ascii_case("conflict"))
        .map(|t| {
            let name = t.name.trim();
            let stmt = t.statement.trim();
            if !name.is_empty() && !stmt.is_empty() {
                format!("{name}: {stmt}")
            } else if !stmt.is_empty() {
                stmt.to_string()
            } else {
                name.to_string()
            }
        })
        .filter(|s| !s.trim().is_empty());
    let threat_opposition = context
        .scene
        .world_state
        .threat_level
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|lvl| format!("Environmental threat: {lvl}"));
    let opposition = truncate_chars(
        relationship_opposition
            .as_deref()
            .or(conflict_thread.as_deref())
            .or(threat_opposition.as_deref())
            .unwrap_or("Scene conflict"),
        180,
    );
    let intended_outcome = planned_purpose
        .map(|p| truncate_chars(p, 160))
        .unwrap_or_else(|| goal.clone());
    let value_shift = if let Some(thread) = purpose
        .active_threads
        .iter()
        .find(|t| t.kind.eq_ignore_ascii_case("theme") || t.kind.eq_ignore_ascii_case("conflict"))
        .filter(|t| !t.name.trim().is_empty() || !t.statement.trim().is_empty())
    {
        let axis = if !thread.name.trim().is_empty() {
            truncate_chars(thread.name.trim(), 80)
        } else {
            truncate_chars(thread.kind.trim(), 40)
        };
        let after = if !thread.statement.trim().is_empty() {
            truncate_chars(thread.statement.trim(), 120)
        } else {
            "shifted".to_string()
        };
        ValueShift {
            axis,
            before: "opening tension".to_string(),
            after,
        }
    } else if let Some(p) = planned_purpose {
        ValueShift {
            axis: "scene turn".to_string(),
            before: "entering state".to_string(),
            after: truncate_chars(p, 120),
        }
    } else {
        ValueShift {
            axis: "narrative".to_string(),
            before: "opening".to_string(),
            after: "shifted".to_string(),
        }
    };
    let boundary_source: &[String] = style_directive
        .filter(|dir| !dir.boundaries.is_empty())
        .map(|dir| dir.boundaries.as_slice())
        .unwrap_or(reader_contract.boundaries.as_slice());
    let prohibited_outcomes: Vec<String> = boundary_source
        .iter()
        .map(|b| b.trim())
        .filter(|b| !b.is_empty())
        .take(6)
        .map(|b| truncate_chars(b, 160))
        .collect();

    let story_clock = context
        .novel
        .timeline_briefing
        .last()
        .map(|ev| truncate_chars(&format!("{}: {}", ev.title.trim(), ev.summary.trim()), 120))
        .filter(|s| !s.trim().is_empty())
        .unwrap_or_default();

    let mut seen_constraint_ids = std::collections::BTreeSet::new();
    let mut hard_constraints = Vec::new();
    for hc in &context.hard_constraints {
        let id = hc.id.trim();
        let statement = hc.statement.trim();
        if id.is_empty() || statement.is_empty() || !seen_constraint_ids.insert(id.to_string()) {
            continue;
        }
        hard_constraints.push(PacketConstraint {
            id: id.to_string(),
            kind: map_constraint_kind(id, statement),
            statement: statement.to_string(),
            source: canon_source.clone(),
            scope: "scene".to_string(),
        });
    }

    let character_states = context
        .scene
        .characters
        .iter()
        .enumerate()
        .filter_map(|(idx, ch)| {
            let mut bits = vec![format!("{} ({})", ch.name.trim(), ch.role.trim())];
            if !ch.summary.trim().is_empty() {
                bits.push(truncate_chars(ch.summary.trim(), 120));
            }
            if !ch.emotional_state.is_empty() {
                bits.push(format!(
                    "emotion: {}",
                    format_emotional_state(&ch.emotional_state)
                ));
            }
            if !ch.goals.is_empty() {
                bits.push(format!(
                    "goals: {}",
                    truncate_chars(&ch.goals.join("; "), 90)
                ));
            }
            if !ch.status.is_empty() {
                bits.push(format!(
                    "status: {}",
                    truncate_chars(&ch.status.join("; "), 90)
                ));
            }
            let text = bits.join(" | ");
            if text.trim().is_empty() {
                return None;
            }
            Some(PacketItem {
                source: canon_source.clone(),
                proposition_id: format!("cs:{idx}:{}", ch.character_id),
                text,
                relevance: 900,
                recency: 100,
            })
        })
        .collect();

    let knowledge_boundaries = context
        .novel
        .future_knowledge_briefing
        .iter()
        .enumerate()
        .filter_map(|(idx, fk)| {
            let summary = fk.knowledge_summary.trim();
            if summary.is_empty() {
                return None;
            }
            Some(PacketItem {
                source: canon_source.clone(),
                proposition_id: format!("kb:{idx}:{}", fk.character_id),
                text: truncate_chars(
                    &format!(
                        "{} MUST NOT know or imply yet (learned later at Bk {} Ch {}): {}",
                        fk.character_id,
                        fk.learned_at.book_number,
                        fk.learned_at.chapter_number,
                        summary
                    ),
                    220,
                ),
                relevance: 950,
                recency: 100,
            })
        })
        .collect();

    let mut facts = Vec::new();
    for (idx, fact) in context.canonical_facts.iter().take(24).enumerate() {
        if let Some(text) = format_canonical_fact_item(fact) {
            facts.push(PacketItem {
                source: canon_source.clone(),
                proposition_id: format!("fact:{idx}:{}", fact.canonical_fact_id),
                text,
                relevance: 750,
                recency: 100,
            });
        }
    }
    for (idx, item) in context.novel.knowledge_briefing.iter().take(16).enumerate() {
        let fact_text = item.fact.trim();
        if fact_text.is_empty() {
            continue;
        }
        facts.push(PacketItem {
            source: canon_source.clone(),
            proposition_id: format!("know:{idx}:{}", item.character_id),
            text: truncate_chars(
                &format!("{} knows ({}): {fact_text}", item.character_id, item.scope),
                200,
            ),
            relevance: 700,
            recency: 100,
        });
    }
    for (idx, ov) in context.novel.system_overlays.iter().take(8).enumerate() {
        let name = ov.system_name.trim();
        let rules = ov.rules.trim();
        let sys_type = ov.system_type.trim();
        if name.is_empty() && rules.is_empty() {
            continue;
        }
        let mut text = if !sys_type.is_empty() {
            format!("[System: {name} ({sys_type})]")
        } else {
            format!("[System: {name}]")
        };
        if !rules.is_empty() {
            text.push(' ');
            text.push_str(rules);
        }
        if !ov.stats.is_empty() {
            text.push_str(" | stats: ");
            text.push_str(&ov.stats.join(", "));
        }
        facts.push(PacketItem {
            source: canon_source.clone(),
            proposition_id: format!("sys:{idx}:{}", ov.system_name),
            text: truncate_chars(&text, 240),
            relevance: 850,
            recency: 100,
        });
    }

    let open_threads = purpose
        .active_threads
        .iter()
        .enumerate()
        .filter_map(|(idx, thread)| {
            let statement = thread.statement.trim();
            let name = thread.name.trim();
            if statement.is_empty() && name.is_empty() {
                return None;
            }
            let (source, text) = if thread.kind == "editorial" {
                let source = PacketSource {
                    branch_id: branch_id.to_string(),
                    source_id: thread.id.clone(),
                    revision_hash: dependencies.editorial_revision_hash.clone()?,
                };
                let text = if let Some(instruction) = &thread.next_expectation {
                    format!("Author's selected revision: {instruction}\nAdvisory reader reaction: {statement}")
                } else {
                    format!("Author's chapter revision note: {statement}")
                };
                source_versions.push(source.clone());
                (source, text)
            } else {
                (
                    plan_source.clone(),
                    truncate_chars(&format!("[{}] {}: {}", thread.kind, name, statement), 200),
                )
            };
            Some(PacketItem {
                source,
                proposition_id: format!("thread:{idx}:{}", thread.id),
                text,
                relevance: 850,
                recency: 100,
            })
        })
        .collect();

    let prior_scene_tail = format_prior_scene_tail_text(context).map(|text| PacketItem {
        source: canon_source.clone(),
        proposition_id: "prior-scene-tail".to_string(),
        text,
        relevance: 950,
        recency: 200,
    });

    let story_so_far = purpose
        .chapter_synopsis
        .as_deref()
        .map(str::trim)
        .filter(|s| !s.is_empty())
        .map(|syn| {
            vec![PacketItem {
                source: plan_source.clone(),
                proposition_id: "chapter-synopsis".to_string(),
                text: truncate_chars(syn, 400),
                relevance: 650,
                recency: 100,
            }]
        })
        .unwrap_or_default();

    let mut voice_rules = Vec::new();
    let mut push_voice_rule = |id: String, text: String, relevance: u32| {
        let trimmed = text.trim();
        if !trimmed.is_empty() {
            voice_rules.push(PacketItem {
                source: canon_source.clone(),
                proposition_id: id,
                text: trimmed.to_string(),
                relevance,
                recency: 100,
            });
        }
    };

    if let Some(dir) = style_directive {
        if !dir.promise.trim().is_empty() {
            push_voice_rule(
                "voice:promise".to_string(),
                format!(
                    "Reader promise ({}): {}",
                    dir.genre.trim(),
                    dir.promise.trim()
                ),
                920,
            );
        }
        for (idx, note) in dir.style_notes.iter().enumerate() {
            push_voice_rule(format!("voice:style-note:{idx}"), note.clone(), 900);
        }
        for (idx, boundary) in dir.boundaries.iter().enumerate() {
            push_voice_rule(
                format!("voice:boundary:{idx}"),
                format!("Boundary: {}", boundary.trim()),
                910,
            );
        }
        if let Some(nv) = &dir.narrator_voice {
            let mut parts = Vec::new();
            if let Some(v) = nv
                .emotional_register
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(format!("emotional register={v}"));
            }
            if let Some(v) = nv
                .comedy_density
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(format!("comedy={v}"));
            }
            if let Some(v) = nv.pacing_feel.as_deref().filter(|s| !s.trim().is_empty()) {
                parts.push(format!("pacing={v}"));
            }
            if let Some(v) = nv
                .interiority_ratio
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(format!("interiority={v}"));
            }
            if let Some(v) = nv
                .chapter_ending_style
                .as_deref()
                .filter(|s| !s.trim().is_empty())
            {
                parts.push(format!("chapter ending={v}"));
            }
            if !parts.is_empty() {
                push_voice_rule(
                    "voice:narrator".to_string(),
                    format!("Narrator voice: {}", parts.join("; ")),
                    930,
                );
            }
            for (idx, note) in nv.notes.iter().enumerate() {
                push_voice_rule(format!("voice:narrator-note:{idx}"), note.clone(), 900);
            }
        }
    } else if !reader_contract.promise.trim().is_empty() {
        push_voice_rule(
            "voice:promise".to_string(),
            format!("Reader promise: {}", reader_contract.promise.trim()),
            920,
        );
        for (idx, note) in reader_contract.style_notes.iter().enumerate() {
            push_voice_rule(format!("voice:contract-note:{idx}"), note.clone(), 900);
        }
    }
    for (idx, neg) in context.scene_negatives.iter().take(8).enumerate() {
        let note = neg.note.trim();
        if !note.is_empty() {
            push_voice_rule(format!("voice:neg:{idx}"), format!("Avoid: {note}"), 850);
        }
    }

    let research_evidence = research
        .iter()
        .enumerate()
        .filter_map(|(idx, item)| {
            let summary = item.summary.trim();
            if summary.is_empty() {
                return None;
            }
            Some(PacketItem {
                source: canon_source.clone(),
                proposition_id: format!("research:{idx}:{}", item.id),
                text: format!("[{}] {summary}", item.kind.trim()),
                relevance: 650,
                recency: 100,
            })
        })
        .collect();

    let editorial_memory = scope_editorial_memory(editorial_memory, &mut source_versions);

    source_versions.sort();
    source_versions.dedup();

    Ok(DraftingPacketV1 {
        schema_version: "drafting_packet_v1".to_string(),
        packet_id: preparation_id.to_string(),
        project_id: project_id.to_string(),
        branch_id: branch_id.to_string(),
        run_id: None,
        scene_id: target_scene.map(|s| s.id.clone()),
        scene_revision: scene_version.map(|v| v.max(1).to_string()),
        canon_snapshot_hash: dependencies.canon_snapshot_hash.clone(),
        plan_revision: dependencies.plan_revision_hash.clone(),
        source_versions,
        scene_card: SceneCardV1 {
            source: plan_source,
            pov: PacketPov {
                character_id: pov_char.character_id.clone(),
                display_name: pov_char.name.clone(),
                person,
                tense,
                source: canon_source,
            },
            goal: goal.clone(),
            opposition,
            turn,
            intended_outcome,
            value_shift,
            emotion: EmotionShift {
                entry: entry_emotion,
                exit: String::new(),
            },
            chapter: PacketChapter {
                book_number: placement.book_number.max(1) as u32,
                number: placement.chapter_number.max(1) as u32,
                scene_index,
                planned_scene_count,
                is_closer,
            },
            target_words: TargetWords {
                min: 800,
                preferred: 1_500,
                max: 3_000,
            },
            location: PacketLocation {
                id: context.scene.location.location_id.clone(),
                name: context.scene.location.name.clone(),
            },
            story_clock,
            rating: purpose.content_rating.clone(),
            tone: target_scene.and_then(|scene| scene.tone.clone()),
            scene_type: normalize_scene_type(target_scene.and_then(|scene| scene.tone.as_deref())),
            participants,
            required_beats: purpose
                .expected_beats
                .iter()
                .map(|b| truncate_chars(b, 120))
                .collect(),
            promises_due: context
                .novel
                .narrative_promises_due
                .iter()
                .map(|p| truncate_chars(&p.description, 120))
                .collect(),
            prohibited_outcomes,
        },
        hard_constraints,
        continuity: PacketContinuity {
            character_states,
            knowledge_boundaries,
            facts,
            prior_scene_tail,
            story_so_far,
            open_threads,
        },
        voice: PacketVoice {
            rules: voice_rules,
            exemplars: Vec::new(),
        },
        editorial_memory,
        craft_rubric: CraftRubric {
            version: crate::drafting::RUBRIC_VERSION.to_string(),
            text: crate::drafting::CRAFT_RUBRIC.to_string(),
        },
        research_evidence,
        assembly: None,
    })
}

fn drafting_packet_exemplars(
    selected: &[spindle_core::models::VoiceAnchor],
    samples: &[spindle_core::style::antislop::VoiceSample],
) -> Vec<spindle_core::drafting::ApprovedExemplar> {
    use spindle_core::drafting::{ApprovedExemplar, PacketItem, PacketSource};

    let mut exemplars = Vec::new();
    for (idx, anchor) in selected.iter().enumerate() {
        let Some(sample) = samples
            .iter()
            .find(|sample| sample.source.strip_prefix("voice_anchor:") == Some(anchor.id.as_str()))
        else {
            continue;
        };
        let excerpt = sample.excerpt.trim();
        if anchor.id.trim().is_empty()
            || anchor.branch_id.trim().is_empty()
            || anchor.source_sha256.trim().is_empty()
            || excerpt.is_empty()
        {
            continue;
        }
        let source = PacketSource {
            branch_id: anchor.branch_id.clone(),
            source_id: sample.source.clone(),
            revision_hash: anchor.source_sha256.clone(),
        };
        exemplars.push(ApprovedExemplar {
            item: PacketItem {
                source,
                proposition_id: format!("anchor:{idx}:{}", anchor.id),
                text: excerpt.to_string(),
                relevance: if anchor.pinned { 950 } else { 800 },
                recency: 100,
            },
            speaker_id: Some(sample.speaker.clone()),
            approved_revision_hash: anchor.source_sha256.clone(),
        });
    }
    exemplars
}

fn estimate_prepared_voice_tokens(
    samples: &[spindle_core::style::antislop::VoiceSample],
    approved_exemplars: &[spindle_core::drafting::ApprovedExemplar],
) -> usize {
    use crate::drafting::render_approved_exemplar_markdown;
    use crate::format::format_writing_packet_markdown;
    use spindle_core::context_bundle::estimate_text_tokens;

    let public_cost = |samples: &[_]| {
        let block = format_writing_packet_markdown(None, samples, &[]);
        estimate_text_tokens(&format!("\n\n{block}"))
    };
    let full_public_cost = public_cost(samples);
    if approved_exemplars.is_empty() {
        return full_public_cost;
    }

    let mut native_chars = 0;
    let mut public_only = Vec::new();
    for sample in samples {
        if let Some(exemplar) = approved_exemplars
            .iter()
            .find(|exemplar| exemplar.item.source.source_id == sample.source)
        {
            native_chars += render_approved_exemplar_markdown(
                &exemplar.item.text,
                exemplar.speaker_id.as_deref(),
            )
            .chars()
            .count();
        } else {
            public_only.push(sample.clone());
        }
    }
    // Round up the native block so the surrounding prompt's token remainder
    // cannot understate the cost of appending it. Public-only guidance still
    // occupies context when the approved excerpts use their native formatting.
    full_public_cost.max(native_chars.div_ceil(4) + public_cost(&public_only))
}
