//! Pure formatting helpers reinstated after the SurrealDB removal in Phase 6.
//!
//! These functions render `spindle_core::models::*` values into the Markdown
//! representations consumed by the MCP tools layer (`get_writer_state` and
//! `get_scene_context`, plus chapter-briefing and scene-impact summaries).
//! A small number of helpers operate over SQLite-side record types
//! (`crate::sqlite::records::*` / `crate::sqlite::json_records::*`) because
//! the original block used the equivalent SurrealDB records — IDs on those
//! records are already plain `String`s so the translation is mechanical.
//!
//! Nothing in this module touches the database; everything is pure.

use crate::sqlite::records::promise_status_is_closed;
use std::collections::{BTreeMap, BTreeSet};

use spindle_core::context_bundle::{estimate_json_tokens, estimate_text_tokens};
use spindle_core::models::{
    ActiveThreadSummary, AgencyCheckSummary, BookOutline, BranchSummary, CanonicalFactEntry,
    CanonicalFactReadModel, CanonicalFactScope, ChapterBriefingSceneSeed, ChapterOutline,
    ChapterPlanBriefing, ChapterProseExcerpt, ChapterSummaryBriefing, CharacterStateSummary,
    ConsistencyScope, ContextFormat, EconomySummary, FutureKnowledgeSummary,
    GetSceneDeleteImpactOutput, GetSceneMoveImpactOutput, HardConstraint, KnowledgeBriefingItem,
    LocationSummary, NarrativePromiseDueSummary, PacingDirectiveSummary, PreviousSceneTail,
    ReaderContract, RecentSceneSummary, RelationshipSummary, SceneContextNovelLayer,
    SceneContextOutput, SceneContextSceneLayer, SceneDeleteImpactGroup, SceneMoveImpactGroup,
    SearchBibleResultItem, StoryPlacement, SystemOverlaySummary, TimelineEventSummary,
    WorldStateSummary, WriterIntent, WriterState, WriterStateOmission,
};
use spindle_core::style::antislop::VoiceSample;
use spindle_core::subject_snapshot::{RenderDepth, SubjectSnapshot as SnapshotSubject};

use crate::sqlite::json_records::StoredStoryPlacement;
use crate::sqlite::records::{
    BibleBranch, CanonicalFact, ChapterPlan, ChapterSummary, CharacterArc, Conflict, Economy,
    FutureKnowledge, KnowledgeFact, Location, NarrativePromise, PacingTracker, PlotLine, Scene,
    SceneBeatAnnotation, SystemOverlay, TimelineEvent, WorldRule,
};
use crate::sqlite::repository::CreateCanonicalFactParams;

// =============================================================================
// Constants shared with the service layer.
// =============================================================================

/// Default markdown-render token budget for `get_writer_state`.
pub const DEFAULT_WRITER_STATE_BUDGET_TOKENS: usize = 8000;

/// Default cap on the recent_session_activity slice surfaced by `get_writer_state`.
pub const DEFAULT_WRITER_STATE_RECENT_ACTIVITY_LIMIT: usize = 20;

/// Default cap on the recent-scenes slice surfaced by `get_writer_state`.
pub const DEFAULT_WRITER_STATE_RECENT_SCENE_LIMIT: usize = 3;

/// Default cap on `next.suggested_subjects` produced by `get_writer_state`.
pub const DEFAULT_WRITER_STATE_SUGGESTED_SUBJECT_LIMIT: usize = 5;

/// Cap on `sample_record_ids` exposed in scene-delete/move impact groups.
pub const MAX_SCENE_DELETE_IMPACT_SAMPLE_IDS: usize = 5;

/// Order in which optional `WriterState` sections are dropped when the
/// caller-supplied `budget_tokens` is exceeded. Earlier entries are trimmed
/// first; sections listed in `writer_state_included_sections` but absent from
/// this slice are considered mandatory and never trimmed.
pub const WRITER_STATE_TRIMMING_ORDER: &[&str] = &[
    "book_outline",
    "chapter_outline",
    "recent_session_activity",
    "unsynced_local_files",
    "drift_warnings",
    "active_overlays",
    "subjects",
    "open_promises_due_now",
    "recent_scenes",
];

// =============================================================================
// Writer state markdown
// =============================================================================

pub fn format_writer_state_markdown(state: &WriterState) -> String {
    let mut lines = vec!["# Writer state".to_string()];

    if writer_state_includes_section(state, "current") {
        lines.push("\n## Current".to_string());
        lines.push(format!("- Project: {}", state.current.project.name));
        lines.push(format!("- Branch: {}", state.current.branch.name));
        lines.push(format!("- Intent: {:?}", state.current.intent));
        if let Some(book) = state.current.book.as_ref() {
            lines.push(format!(
                "- Book {}: {}",
                book.book_number,
                book.title.clone().unwrap_or_else(|| "Untitled".to_string())
            ));
        }
        if let Some(chapter) = state.current.chapter.as_ref() {
            lines.push(format!(
                "- Chapter {}: {}",
                chapter.chapter_number,
                chapter
                    .title
                    .clone()
                    .unwrap_or_else(|| "Untitled".to_string())
            ));
        }
        if let Some(scene) = state.current.scene.as_ref() {
            lines.push(format!("- Scene {}: {}", scene.scene_order, scene.summary));
        }
        if let Some(summary) = state.current.last_completed_scene_summary.as_deref() {
            lines.push(format!("- Last completed scene: {summary}"));
        }
    }

    if writer_state_includes_section(state, "next") {
        lines.push("\n## Next".to_string());
        lines.push(format!(
            "- Intended focus: {}",
            state
                .next
                .intended_focus
                .clone()
                .unwrap_or_else(|| "None".to_string())
        ));
        if !state.next.suggested_subjects.is_empty() {
            lines.push("- Suggested subjects:".to_string());
            for subject in &state.next.suggested_subjects {
                lines.push(format!("- {} ({})", subject.name, subject.kind));
            }
        }
    }

    if writer_state_includes_section(state, "hard_constraints") {
        lines.push("\n## Hard constraints".to_string());
        if state.hard_constraints.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for constraint in &state.hard_constraints {
                lines.push(format!("- **{}**: {}", constraint.id, constraint.statement));
            }
        }
    }

    if writer_state_includes_section(state, "subjects") {
        lines.push("\n## Subjects".to_string());
        if state.subjects.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for subject in &state.subjects {
                lines.push(format!("- {}: {}", subject.subject.name, subject.summary));
            }
        }
    }

    if writer_state_includes_section(state, "recent_scenes") {
        lines.push("\n## Recent scenes".to_string());
        if state.recent_scenes.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for scene in &state.recent_scenes {
                lines.push(format!(
                    "- Book {} Chapter {} Scene {}: {}",
                    scene.book_number, scene.chapter_number, scene.scene_order, scene.summary
                ));
            }
        }
    }

    if writer_state_includes_section(state, "open_promises_due_now") {
        lines.push("\n## Open promises due now".to_string());
        if state.open_promises_due_now.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for promise in &state.open_promises_due_now {
                lines.push(format!(
                    "- [{}] {}",
                    promise.promise_type, promise.description
                ));
            }
        }
    }

    if writer_state_includes_section(state, "active_overlays") {
        lines.push("\n## Active overlays".to_string());
        if state.active_overlays.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for overlay in &state.active_overlays {
                lines.push(format!("- {}", overlay.name));
            }
        }
    }

    if writer_state_includes_section(state, "drift_warnings") {
        lines.push("\n## Drift warnings".to_string());
        if state.drift_warnings.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for warning in &state.drift_warnings {
                lines.push(format!("- [{}] {}", warning.code, warning.message));
            }
        }
    }

    if writer_state_includes_section(state, "unsynced_local_files") {
        lines.push("\n## Unsynced local files".to_string());
        if state.unsynced_local_files.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for entry in &state.unsynced_local_files {
                lines.push(format!("- {} ({:?})", entry.source_path, entry.kind));
            }
        }
    }

    if writer_state_includes_section(state, "recent_session_activity") {
        lines.push("\n## Recent session activity".to_string());
        if state.recent_session_activity.is_empty() {
            lines.push("- None.".to_string());
        } else {
            for activity in &state.recent_session_activity {
                lines.push(format!("- [{}] {}", activity.kind, activity.summary));
            }
        }
    }

    if writer_state_includes_section(state, "chapter_outline")
        && let Some(chapter_outline) = state.chapter_outline.as_ref()
    {
        lines.push(format_chapter_outline_markdown(chapter_outline));
    }
    if writer_state_includes_section(state, "book_outline")
        && let Some(book_outline) = state.book_outline.as_ref()
    {
        lines.push(format_book_outline_markdown(book_outline));
    }

    if !state.omissions.is_empty() {
        lines.push("\n## Omitted for budget".to_string());
        for omission in &state.omissions {
            lines.push(format!(
                "- {} ({} omitted, {}). {}: {}",
                omission.section,
                omission.omitted,
                omission.reason,
                omission.fetch_with,
                omission.hint
            ));
        }
    }

    lines.join("\n")
}

pub fn writer_state_includes_section(state: &WriterState, section_id: &str) -> bool {
    state
        .bundle_summary
        .included_sections
        .iter()
        .any(|candidate| candidate == section_id)
}

// =============================================================================
// Chapter briefing markdown
// =============================================================================

#[allow(clippy::too_many_arguments)]
pub fn format_chapter_briefing_markdown(
    book_number: i32,
    chapter_number: i32,
    scene_order: Option<i32>,
    hard_constraints: &[HardConstraint],
    continuity_sheets: &[SnapshotSubject],
    recent_chapter_summaries: &[ChapterSummaryBriefing],
    chapter_outline: Option<&ChapterOutline>,
    book_outline: Option<&BookOutline>,
    chapter_plan: Option<&ChapterPlanBriefing>,
    active_threads: &[ActiveThreadSummary],
    scene_context: Option<&SceneContextOutput>,
    scene_seed: &ChapterBriefingSceneSeed,
) -> String {
    let heading = match scene_order {
        Some(scene_order) => {
            format!(
                "Target scene: Book {book_number}, Chapter {chapter_number}, Scene {scene_order}"
            )
        }
        None => format!("Target chapter: Book {book_number}, Chapter {chapter_number}"),
    };
    let mut lines = vec![format!("# Chapter Briefing\n\n{heading}")];

    lines.push(format_chapter_briefing_hard_constraints_markdown(
        hard_constraints,
    ));
    lines.push(format_chapter_briefing_continuity_sheets_markdown(
        continuity_sheets,
    ));

    lines.push(format_recent_chapter_summaries_markdown(
        recent_chapter_summaries,
    ));
    if let Some(chapter_outline) = chapter_outline {
        lines.push(format_chapter_outline_markdown(chapter_outline));
    }
    if let Some(book_outline) = book_outline {
        lines.push(format_book_outline_markdown(book_outline));
    }
    if let Some(chapter_plan) = chapter_plan {
        lines.push(format_current_chapter_plan_markdown(chapter_plan));
    }
    let active_threads_markdown = format_chapter_briefing_active_threads_markdown(active_threads);
    if !active_threads_markdown.is_empty() {
        lines.push(active_threads_markdown);
    }
    lines.push(format_chapter_briefing_scene_context_markdown(
        scene_context,
        scene_seed,
    ));

    lines.join("\n")
}

pub fn format_chapter_briefing_hard_constraints_markdown(
    hard_constraints: &[HardConstraint],
) -> String {
    let mut lines = vec!["\n## Hard constraints".to_string()];
    if hard_constraints.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for constraint in hard_constraints {
            lines.push(format_chapter_briefing_hard_constraint_line(constraint));
        }
    }
    lines.join("\n")
}

pub fn format_chapter_briefing_hard_constraint_line(constraint: &HardConstraint) -> String {
    let statement = constraint.statement.trim();
    if statement.is_empty() {
        format!("- **{}**", constraint.id)
    } else {
        format!("- **{}**: {}", constraint.id, statement)
    }
}

pub fn format_chapter_briefing_canonical_facts_markdown(
    canonical_facts: &[CanonicalFactReadModel],
) -> String {
    if canonical_facts.is_empty() {
        return String::new();
    }

    let mut lines = vec!["\n## Canonical facts".to_string()];
    for fact in canonical_facts {
        lines.push(format!(
            "- **{}** [{}]: {}",
            fact.predicate,
            fact.value_kind,
            canonical_fact_read_model_value_display(fact)
        ));
    }
    lines.join("\n")
}

pub fn format_chapter_briefing_continuity_sheets_markdown(
    continuity_sheets: &[SnapshotSubject],
) -> String {
    if continuity_sheets.is_empty() {
        return String::new();
    }

    let mut lines = vec!["\n## Continuity sheets".to_string()];
    lines.push(
        "- Treat physical details, habits, voice profile, current state, relationships, and recent appearances here as authoritative for drafting.".to_string(),
    );
    for snapshot in continuity_sheets {
        lines.push(snapshot.render_markdown(RenderDepth::Standard));
    }
    lines.join("\n\n")
}

pub fn format_recent_chapter_summaries_markdown(
    recent_chapter_summaries: &[ChapterSummaryBriefing],
) -> String {
    let mut lines = Vec::new();
    if recent_chapter_summaries.is_empty() {
        lines.push("\n## Recent chapter summaries".to_string());
        lines.push("- None recorded before this chapter.".to_string());
    } else {
        lines.push("\n## Recent chapter summaries".to_string());
        for summary in recent_chapter_summaries {
            lines.push(format!(
                "- Book {} Chapter {}: {}",
                summary.book_number, summary.chapter_number, summary.summary
            ));
            push_briefing_list(&mut lines, "  key events", &summary.key_events);
            push_briefing_list(
                &mut lines,
                "  character changes",
                &summary.character_changes,
            );
            push_briefing_list(
                &mut lines,
                "  relationship shifts",
                &summary.relationship_shifts,
            );
            push_briefing_list(&mut lines, "  arc advances", &summary.arc_advances);
            push_briefing_list(&mut lines, "  promise events", &summary.promise_events);
        }
    }
    lines.join("\n")
}

pub fn format_chapter_outline_markdown(chapter_outline: &ChapterOutline) -> String {
    let mut lines = vec!["\n## Chapter outline".to_string()];
    lines.push(format!("- Format: {}", chapter_outline.format));
    if !chapter_outline.content.trim().is_empty() {
        lines.push(chapter_outline.content.clone());
    }
    if !chapter_outline.beats.is_empty() {
        lines.push("- Beats:".to_string());
        for beat in &chapter_outline.beats {
            lines.push(format!(
                "- {} [{}]: {}",
                beat.order, beat.status, beat.summary
            ));
            if let Some(scene_id) = beat.scene_id.as_deref() {
                lines.push(format!("  scene id: {scene_id}"));
            }
        }
    }
    lines.join("\n")
}

pub fn format_book_outline_markdown(book_outline: &BookOutline) -> String {
    let mut lines = vec!["\n## Book outline".to_string()];
    lines.push(format!("- Format: {}", book_outline.format));
    lines.push(book_outline.content.clone());
    lines.join("\n")
}

pub fn format_current_chapter_plan_markdown(chapter_plan: &ChapterPlanBriefing) -> String {
    let mut lines = vec!["\n## Current chapter plan".to_string()];
    lines.push(format!("- Synopsis: {}", chapter_plan.synopsis));
    if let Some(pov_character_id) = chapter_plan.pov_character_id.as_deref() {
        lines.push(format!("- POV character: {pov_character_id}"));
    }
    for scene in &chapter_plan.scenes {
        lines.push(format!(
            "- Planned scene {}: {}",
            scene.scene_order, scene.summary
        ));
        lines.push(format!("  purpose: {}", scene.purpose));
        push_briefing_list(&mut lines, "  beat structure", &scene.beat_structure);
    }
    lines.join("\n")
}

pub fn format_chapter_briefing_scene_context_markdown(
    scene_context: Option<&SceneContextOutput>,
    scene_seed: &ChapterBriefingSceneSeed,
) -> String {
    let mut lines = Vec::new();
    if let Some(scene_context) = scene_context {
        lines.push("\n## Scene context highlights".to_string());
        lines.push(format!(
            "- Reader contract: {}",
            scene_context.novel.reader_contract.promise
        ));
        lines.push(format!(
            "- Location: {} ({})",
            scene_context.scene.location.name, scene_context.scene.location.kind
        ));
        if let Some(status) = scene_context.scene.world_state.status.as_deref() {
            lines.push(format!("- World state: {status}"));
        }
        if !scene_context.scene.characters.is_empty() {
            lines.push("- Characters:".to_string());
            for character in &scene_context.scene.characters {
                let goals = if character.goals.is_empty() {
                    "no explicit goals".to_string()
                } else {
                    character.goals.join("; ")
                };
                let status = if character.status.is_empty() {
                    "no explicit status".to_string()
                } else {
                    character.status.join("; ")
                };
                lines.push(format!("- {} ({})", character.name, character.role));
                lines.push(format!("  goals: {goals}"));
                lines.push(format!("  status: {status}"));
            }
        }
        if let Some(digest) = scene_context.compact_shelf_digest.as_ref() {
            lines.push(format!(
                "- compact_shelf_digest: {} shelves ({})",
                digest.shelves.len(),
                digest.catalog_uri
            ));
        }
        if !scene_context.voice_samples.is_empty() {
            lines.push(format!(
                "- voice_samples: {} on-voice hook(s)",
                scene_context.voice_samples.len()
            ));
        }
        if !scene_context.scene_negatives.is_empty() {
            lines.push(format!(
                "- scene_negatives: {} do-not-repeat hook(s)",
                scene_context.scene_negatives.len()
            ));
        }
        if let Some(warning) = scene_context.scene.agency_check.warning.as_deref() {
            lines.push(format!("- Optional agency check: {warning}"));
        }
        push_briefing_list(
            &mut lines,
            "- Due promises",
            &scene_context
                .novel
                .narrative_promises_due
                .iter()
                .map(|promise| promise.description.clone())
                .collect::<Vec<_>>(),
        );
        push_briefing_list(
            &mut lines,
            "- Pacing warnings",
            &scene_context
                .novel
                .pacing_directives
                .iter()
                .flat_map(|directive| directive.warnings.clone())
                .collect::<Vec<_>>(),
        );
        push_briefing_list(
            &mut lines,
            "- Knowledge briefing",
            &scene_context
                .novel
                .knowledge_briefing
                .iter()
                .map(|item| item.fact.clone())
                .collect::<Vec<_>>(),
        );
        push_briefing_list(
            &mut lines,
            "- Semantic references",
            &scene_context
                .novel
                .semantic_references
                .iter()
                .map(|item| format!("{} ({})", item.title, item.entity_type))
                .collect::<Vec<_>>(),
        );
    } else {
        lines.push("\n## Scene context unavailable".to_string());
        if let Some(scene_order) = scene_seed.scene_order {
            lines.push(format!("- Resolved scene order: {scene_order}"));
        }
        push_briefing_list(
            &mut lines,
            "- Resolved character ids",
            &scene_seed.character_ids,
        );
        if let Some(location_id) = scene_seed.location_id.as_deref() {
            lines.push(format!("- Resolved location id: {location_id}"));
        }
        push_briefing_list(
            &mut lines,
            "- Missing fields for scene context",
            &scene_seed.missing_fields,
        );
    }
    lines.join("\n")
}

pub fn push_briefing_list(lines: &mut Vec<String>, label: &str, values: &[String]) {
    if values.is_empty() {
        return;
    }
    lines.push(format!("{label}: {}", values.join("; ")));
}

// =============================================================================
// Scene delete / move impact helpers.
// =============================================================================

pub fn scene_delete_placement_matches(placement: &StoredStoryPlacement, scene: &Scene) -> bool {
    placement.book_number == scene.book_number
        && placement.chapter_number == scene.chapter_number
        && placement.scene_order == Some(scene.scene_order)
}

pub fn push_scene_delete_impact_group(
    groups: &mut Vec<SceneDeleteImpactGroup>,
    dependency_type: &str,
    record_ids: Vec<String>,
    reason: &str,
) {
    if record_ids.is_empty() {
        return;
    }

    groups.push(SceneDeleteImpactGroup {
        dependency_type: dependency_type.to_string(),
        count: record_ids.len(),
        sample_record_ids: record_ids
            .into_iter()
            .take(MAX_SCENE_DELETE_IMPACT_SAMPLE_IDS)
            .collect(),
        reason: reason.to_string(),
    });
}

pub fn push_scene_move_impact_group(
    groups: &mut Vec<SceneMoveImpactGroup>,
    dependency_type: &str,
    record_ids: Vec<String>,
    reason: &str,
) {
    if record_ids.is_empty() {
        return;
    }

    groups.push(SceneMoveImpactGroup {
        dependency_type: dependency_type.to_string(),
        count: record_ids.len(),
        sample_record_ids: record_ids
            .into_iter()
            .take(MAX_SCENE_DELETE_IMPACT_SAMPLE_IDS)
            .collect(),
        reason: reason.to_string(),
    });
}

pub fn scene_move_hard_blocker_from_delete_group(
    group: SceneDeleteImpactGroup,
) -> SceneMoveImpactGroup {
    let reason = match group.dependency_type.as_str() {
        "character_state" => {
            "Character states are committed against the scene id and current story position; a move would need coordinated remapping."
        }
        "revision_marker" => {
            "Revision markers point directly at this scene and would need to stay attached across the move."
        }
        "dual_persona_review" => {
            "Dual-persona reviews are keyed to the exact scene id and would need explicit move-time handling."
        }
        "scene_version" => {
            "Scene history snapshots remain attached to the scene id and need an explicit policy before moving positions."
        }
        "scene_beat_annotation" => {
            "Beat annotations point directly at this scene and would need validation after a move."
        }
        "canonical_fact" => {
            "Canonical facts cite this scene as their source, so a move needs explicit source-position handling."
        }
        "scene_source_link" => {
            "Source links point directly at this scene id and would need validation after a move."
        }
        "relationship_last_scene" => {
            "Relationship recency is anchored to this scene id and current story position; moving it requires repair."
        }
        _ => group.reason.as_str(),
    };

    SceneMoveImpactGroup {
        dependency_type: group.dependency_type,
        count: group.count,
        sample_record_ids: group.sample_record_ids,
        reason: reason.to_string(),
    }
}

pub fn scene_move_semantic_risk_from_delete_group(
    group: SceneDeleteImpactGroup,
) -> SceneMoveImpactGroup {
    let reason = match group.dependency_type.as_str() {
        "narrative_promise_planted_at" => {
            "Narrative promises planted at the source position would become stale after a move."
        }
        "narrative_promise_planned_payoff" => {
            "Planned promise payoffs scheduled at the source position would need manual repositioning after a move."
        }
        "future_knowledge_learned_at" => {
            "Future-knowledge acquisition tied to the source position would become stale after a move."
        }
        "future_knowledge_expires_at" => {
            "Future-knowledge expiry anchored to the source position would need manual repositioning after a move."
        }
        "timeline_event_placement" => {
            "Timeline events placed at the source position would become semantically wrong after a move."
        }
        "character_arc_milestone" => {
            "Character-arc milestones scheduled at the source position would need manual repositioning after a move."
        }
        "plot_line_convergence_point" => {
            "Plot-line convergence points anchored to the source position would become stale after a move."
        }
        "theme_introduction_point" => {
            "Theme introductions placed at the source position would need manual repositioning after a move."
        }
        "theme_resolution_point" => {
            "Theme resolutions placed at the source position would need manual repositioning after a move."
        }
        "conflict_stated_consequence" => {
            "Conflict consequences first stated at the source position would become semantically stale after a move."
        }
        _ => group.reason.as_str(),
    };

    SceneMoveImpactGroup {
        dependency_type: group.dependency_type,
        count: group.count,
        sample_record_ids: group.sample_record_ids,
        reason: reason.to_string(),
    }
}

pub fn summarize_scene_delete_impact(impact: &GetSceneDeleteImpactOutput) -> String {
    let mut parts = Vec::new();
    append_scene_delete_group_summary(&mut parts, "blockers", &impact.hard_blockers);
    append_scene_delete_group_summary(&mut parts, "semantic risks", &impact.semantic_risks);
    append_scene_delete_group_summary(&mut parts, "chapter artifacts", &impact.chapter_artifacts);
    if parts.is_empty() {
        return format!(
            "scene {} on branch {} is not clear for deletion",
            impact.scene.scene_id, impact.active_branch_name
        );
    }
    format!(
        "scene {} on branch {} has {}",
        impact.scene.scene_id,
        impact.active_branch_name,
        parts.join("; ")
    )
}

pub fn summarize_operator_delete_scene_blockers(
    unsupported_hard_blockers: &[SceneDeleteImpactGroup],
    semantic_risks: &[SceneDeleteImpactGroup],
    unsupported_chapter_artifacts: &[SceneDeleteImpactGroup],
    inherited_chapter_artifacts: bool,
) -> String {
    let mut parts = Vec::new();
    append_scene_delete_group_summary(
        &mut parts,
        "unsupported blockers",
        unsupported_hard_blockers,
    );
    append_scene_delete_group_summary(&mut parts, "semantic risks", semantic_risks);
    append_scene_delete_group_summary(
        &mut parts,
        "unsupported chapter artifacts",
        unsupported_chapter_artifacts,
    );
    if inherited_chapter_artifacts {
        parts.push(
            "chapter artifacts are inherited from main on the active branch and cannot be invalidated safely"
                .to_string(),
        );
    }

    let base = "operator_delete_scene only supports cleanup of scene_source_link blockers and invalidation of chapter_plan_scene/chapter_summary artifacts";
    if parts.is_empty() {
        base.to_string()
    } else {
        format!("{base}; {}", parts.join("; "))
    }
}

pub fn summarize_scene_move_impact(impact: &GetSceneMoveImpactOutput) -> String {
    let mut parts = Vec::new();
    append_scene_move_group_summary(&mut parts, "blockers", &impact.hard_blockers);
    append_scene_move_group_summary(&mut parts, "semantic risks", &impact.semantic_risks);
    append_scene_move_group_summary(&mut parts, "chapter artifacts", &impact.chapter_artifacts);
    if parts.is_empty() {
        return format!(
            "scene {} on branch {} is not clear for movement",
            impact.scene.scene_id, impact.active_branch_name
        );
    }
    format!(
        "scene {} on branch {} has {}",
        impact.scene.scene_id,
        impact.active_branch_name,
        parts.join("; ")
    )
}

pub fn append_scene_delete_group_summary(
    parts: &mut Vec<String>,
    label: &str,
    groups: &[SceneDeleteImpactGroup],
) {
    if groups.is_empty() {
        return;
    }
    let detail = groups
        .iter()
        .map(|group| format!("{} ({})", group.dependency_type, group.count))
        .collect::<Vec<_>>()
        .join(", ");
    parts.push(format!("{label}: {detail}"));
}

pub fn append_scene_move_group_summary(
    parts: &mut Vec<String>,
    label: &str,
    groups: &[SceneMoveImpactGroup],
) {
    if groups.is_empty() {
        return;
    }
    let detail = groups
        .iter()
        .map(|group| format!("{} ({})", group.dependency_type, group.count))
        .collect::<Vec<_>>()
        .join(", ");
    parts.push(format!("{label}: {detail}"));
}

// =============================================================================
// Consistency-scope helpers (operate on SQLite records).
// =============================================================================

pub fn scoped_chapter_plans(plans: Vec<ChapterPlan>, scope: &ConsistencyScope) -> Vec<ChapterPlan> {
    plans
        .into_iter()
        .filter(|plan| scope_contains_chapter(scope, plan.book_number, plan.chapter_number))
        .collect()
}

/// Filter scenes by a `ConsistencyScope`. Mirrors `scoped_scenes` from
/// `services/mod.rs:18864` in 705b835^.
pub fn scoped_scenes(scenes: Vec<Scene>, scope: &ConsistencyScope) -> Vec<Scene> {
    scenes
        .into_iter()
        .filter(|scene| {
            scope_contains_position(
                scope,
                scene.book_number,
                scene.chapter_number,
                scene.scene_order,
            )
        })
        .collect()
}

/// Filter chapter summaries by a `ConsistencyScope`. Mirrors
/// `scoped_chapter_summaries` from `services/mod.rs:18878` in 705b835^.
pub fn scoped_chapter_summaries(
    summaries: Vec<ChapterSummary>,
    scope: &ConsistencyScope,
) -> Vec<ChapterSummary> {
    summaries
        .into_iter()
        .filter(|summary| {
            scope_contains_chapter(scope, summary.book_number, summary.chapter_number)
        })
        .collect()
}

pub fn scoped_narrative_promises(
    promises: Vec<NarrativePromise>,
    scope: &ConsistencyScope,
) -> Vec<NarrativePromise> {
    promises
        .into_iter()
        .filter(|promise| {
            scope_contains_position(
                scope,
                promise.planted_at.book_number,
                promise.planted_at.chapter_number,
                promise.planted_at.scene_order.unwrap_or(0),
            )
        })
        .collect()
}

pub fn scope_contains_chapter(
    scope: &ConsistencyScope,
    book_number: i32,
    chapter_number: i32,
) -> bool {
    match scope {
        ConsistencyScope::Full => true,
        ConsistencyScope::Book {
            book_number: scoped_book,
        } => book_number == *scoped_book,
        ConsistencyScope::ChapterRange {
            start_book_number,
            start_chapter_number,
            end_book_number,
            end_chapter_number,
        } => {
            let chapter_key = (book_number, chapter_number);
            chapter_key >= (*start_book_number, *start_chapter_number)
                && chapter_key <= (*end_book_number, *end_chapter_number)
        }
        // A scene scope is chapter-level for chapter-keyed data (rules,
        // summaries, plans): the containing chapter is in scope.
        ConsistencyScope::Scene {
            book_number: scoped_book,
            chapter_number: scoped_chapter,
            ..
        } => book_number == *scoped_book && chapter_number == *scoped_chapter,
    }
}

pub fn scope_contains_position(
    scope: &ConsistencyScope,
    book_number: i32,
    chapter_number: i32,
    scene_order: i32,
) -> bool {
    match scope {
        ConsistencyScope::Full => true,
        ConsistencyScope::Book {
            book_number: scoped_book,
        } => book_number == *scoped_book,
        ConsistencyScope::ChapterRange {
            start_book_number,
            start_chapter_number,
            end_book_number,
            end_chapter_number,
        } => {
            let position = (book_number, chapter_number, scene_order);
            position >= (*start_book_number, *start_chapter_number, i32::MIN)
                && position <= (*end_book_number, *end_chapter_number, i32::MAX)
        }
        // Scene scope: exactly one (book, chapter, scene_order). This is what
        // collapses `scoped_scenes` (and every per-scene check that iterates
        // it) to a single scene.
        ConsistencyScope::Scene {
            book_number: scoped_book,
            chapter_number: scoped_chapter,
            scene_order: scoped_scene_order,
        } => {
            (book_number, chapter_number, scene_order)
                == (*scoped_book, *scoped_chapter, *scoped_scene_order)
        }
    }
}

pub fn chapter_keys_from_scenes(scenes: &[Scene]) -> BTreeSet<(i32, i32)> {
    scenes
        .iter()
        .map(|scene| (scene.book_number, scene.chapter_number))
        .collect()
}

pub fn scene_mentions_rule(scene: &Scene, rule: &WorldRule) -> bool {
    let haystack = format!(
        "{} {} {}",
        scene.summary.to_lowercase(),
        scene.full_text.to_lowercase(),
        scene.tone.clone().unwrap_or_default().to_lowercase()
    );
    let keywords = keyword_tokens(&format!(
        "{} {} {}",
        rule.rule_name, rule.rule_type, rule.description
    ));

    if keywords.is_empty() {
        return true;
    }

    keywords.iter().any(|keyword| haystack.contains(keyword))
}

pub fn world_rule_established_before_scene(rule: &WorldRule, scene: &Scene) -> bool {
    let scene_index = story_index_from_scene(scene);
    rule.established_in
        .as_ref()
        .map(|placement| chapter_story_index(placement.book_number, placement.chapter_number))
        .is_none_or(|rule_index| rule_index <= scene_index)
}

pub fn keyword_tokens(input: &str) -> BTreeSet<String> {
    input
        .split(|ch: char| !ch.is_ascii_alphanumeric())
        .filter_map(|token| {
            let token = token.trim().to_lowercase();
            if token.len() >= 4 { Some(token) } else { None }
        })
        .collect()
}

/// Radix for packing a `(book, chapter, scene)` placement into a single, stable,
/// totally-ordered `i64` index. Each chapter gets `SCENE_RADIX` scene slots and
/// each book gets `CHAPTER_RADIX` chapter slots. Placement components are
/// validated at write time (`create_chapter` and scene persistence) to stay
/// strictly below these radixes, so the packing stays collision-free even for
/// books with hundreds of chapters or chapters with hundreds of scenes.
pub const SCENE_RADIX: i64 = 1_000;
pub const CHAPTER_RADIX: i64 = 1_000;
pub const BOOK_RADIX: i64 = CHAPTER_RADIX * SCENE_RADIX;

#[inline]
fn pack_story_index(book_number: i32, chapter_number: i32, scene_order: i32) -> i64 {
    book_number as i64 * BOOK_RADIX + chapter_number as i64 * SCENE_RADIX + scene_order as i64
}

pub fn story_index_from_placement(placement: &StoredStoryPlacement) -> i64 {
    pack_story_index(
        placement.book_number,
        placement.chapter_number,
        placement.scene_order.unwrap_or(0),
    )
}

pub fn end_scope_index(scope: &ConsistencyScope, scenes: &[Scene]) -> Option<i64> {
    scenes
        .last()
        .map(story_index_from_scene)
        .or_else(|| match scope {
            ConsistencyScope::Full => None,
            ConsistencyScope::Book { book_number } => Some((*book_number as i64) * BOOK_RADIX),
            ConsistencyScope::ChapterRange {
                end_book_number,
                end_chapter_number,
                ..
            } => Some(pack_story_index(*end_book_number, *end_chapter_number, 0)),
            ConsistencyScope::Scene {
                book_number,
                chapter_number,
                scene_order,
            } => Some(pack_story_index(
                *book_number,
                *chapter_number,
                *scene_order,
            )),
        })
}

pub fn story_index_from_scene(scene: &Scene) -> i64 {
    pack_story_index(scene.book_number, scene.chapter_number, scene.scene_order)
}

// =============================================================================
// Search bible markdown
// =============================================================================

pub fn format_search_bible_markdown(query: &str, results: &[SearchBibleResultItem]) -> String {
    let mut lines = vec![format!("# Search results\n\nQuery: {query}")];
    if results.is_empty() {
        lines.push("\n- No results.".to_string());
        return lines.join("\n");
    }
    lines.push("\n## Matches".to_string());
    for result in results {
        lines.push(format!(
            "- {} (`{}`): {}",
            result.title, result.entity_type, result.excerpt
        ));
    }
    lines.join("\n")
}

// =============================================================================
// Scene context markdown
// =============================================================================

pub fn format_writing_packet_markdown(
    digest: Option<&spindle_core::style::antislop::CompactShelfDigest>,
    voice_samples: &[spindle_core::style::antislop::VoiceSample],
    scene_negatives: &[spindle_core::style::antislop::SceneNegative],
) -> String {
    use spindle_core::style::antislop::{
        WritingPacketHooks, render_compact_shelf_digest_markdown,
        render_writing_packet_hooks_markdown,
    };
    let mut parts = Vec::new();
    if let Some(digest) = digest {
        parts.push(render_compact_shelf_digest_markdown(digest));
    }
    let hooks = WritingPacketHooks {
        voice_samples: voice_samples.to_vec(),
        scene_negatives: scene_negatives.to_vec(),
    };
    let hooks_markdown = render_writing_packet_hooks_markdown(&hooks);
    if !hooks_markdown.is_empty() {
        parts.push(hooks_markdown);
    }
    parts.join("\n\n")
}

pub fn format_scene_context_markdown(
    standards: Option<&str>,
    hard_constraints: &[HardConstraint],
    novel: &SceneContextNovelLayer,
    scene: &SceneContextSceneLayer,
) -> String {
    format_scene_context_markdown_with_packet(
        standards,
        hard_constraints,
        novel,
        scene,
        None,
        &[],
        &[],
    )
}

pub fn format_scene_context_markdown_with_packet(
    standards: Option<&str>,
    hard_constraints: &[HardConstraint],
    novel: &SceneContextNovelLayer,
    scene: &SceneContextSceneLayer,
    compact_shelf_digest: Option<&spindle_core::style::antislop::CompactShelfDigest>,
    voice_samples: &[spindle_core::style::antislop::VoiceSample],
    scene_negatives: &[spindle_core::style::antislop::SceneNegative],
) -> String {
    let packet_markdown =
        format_writing_packet_markdown(compact_shelf_digest, voice_samples, scene_negatives);
    format_scene_context_markdown_with_rendered_packet(
        standards,
        hard_constraints,
        novel,
        scene,
        &packet_markdown,
    )
}

pub(crate) fn format_scene_context_markdown_with_rendered_packet(
    standards: Option<&str>,
    hard_constraints: &[HardConstraint],
    novel: &SceneContextNovelLayer,
    scene: &SceneContextSceneLayer,
    packet_markdown: &str,
) -> String {
    let mut lines = vec!["# Scene context".to_string()];

    lines.push(format_scene_context_hard_constraints_markdown(
        hard_constraints,
    ));

    // Forceful, consolidated style contract — rendered before the raw reader
    // contract so the genre-voice requirements are the first thing read after
    // the hard constraints. Never trimmed.
    if let Some(directive) = novel
        .style_directive
        .as_ref()
        .and_then(|directive| directive.render_markdown())
    {
        lines.push(directive);
    }

    if !packet_markdown.is_empty() {
        lines.push(format!("\n{packet_markdown}"));
    }

    lines.push(format_scene_context_reader_contract_markdown(
        &novel.reader_contract,
    ));

    if let Some(standards) = standards.map(str::trim).filter(|value| !value.is_empty()) {
        lines.push("\n## Standards".to_string());
        lines.push(standards.to_string());
    }

    lines.push(format_scene_context_location_markdown(&scene.location));
    lines.push(format_scene_context_agency_warning_markdown(
        &scene.agency_check,
    ));
    lines.push(format_scene_context_agency_check_markdown(
        &scene.agency_check,
    ));
    lines.push(format_scene_context_relationships_markdown(
        &scene.relationships,
    ));
    lines.push(format_scene_context_knowledge_markdown(
        &novel.knowledge_briefing,
    ));
    lines.push(format_scene_context_timeline_markdown(
        &novel.timeline_briefing,
    ));
    lines.push(format_scene_context_future_knowledge_markdown(
        &novel.future_knowledge_briefing,
    ));
    lines.push(format_scene_context_world_state_markdown(
        &scene.world_state,
    ));
    lines.push(format_scene_context_system_overlays_markdown(
        &novel.system_overlays,
    ));
    lines.push(format_scene_context_pacing_markdown(
        &novel.pacing_directives,
        novel.realized_intensity_trend.as_deref(),
    ));
    lines.push(format_scene_context_promises_markdown(
        &novel.narrative_promises_due,
    ));
    let active_threads_markdown =
        format_scene_context_active_threads_markdown(&novel.active_threads);
    if !active_threads_markdown.is_empty() {
        lines.push(active_threads_markdown);
    }
    let previous_scene_tail_markdown =
        format_scene_context_previous_scene_tail_markdown(novel.previous_scene_tail.as_ref());
    if !previous_scene_tail_markdown.is_empty() {
        lines.push(previous_scene_tail_markdown);
    }
    let recent_chapter_prose_markdown =
        format_scene_context_recent_chapter_prose_markdown(&novel.recent_chapter_prose);
    if !recent_chapter_prose_markdown.is_empty() {
        lines.push(recent_chapter_prose_markdown);
    }
    lines.push(format_scene_context_characters_markdown(&scene.characters));
    lines.push(scene_context_subjects_markdown(&novel.subjects));
    lines.push(format_scene_context_semantic_references_markdown(
        &novel.semantic_references,
    ));

    lines.join("\n")
}

pub fn format_scene_context_hard_constraints_markdown(
    hard_constraints: &[HardConstraint],
) -> String {
    let mut lines = vec!["\n## Hard constraints".to_string()];
    if hard_constraints.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for constraint in hard_constraints {
            lines.push(format!("- **{}**: {}", constraint.id, constraint.statement));
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_reader_contract_markdown(reader_contract: &ReaderContract) -> String {
    let mut lines = vec!["\n## Reader contract".to_string()];
    lines.push(format!("- Promise: {}", reader_contract.promise));
    push_briefing_list(&mut lines, "- Style notes", &reader_contract.style_notes);
    push_briefing_list(&mut lines, "- Boundaries", &reader_contract.boundaries);
    lines.join("\n")
}

pub fn format_scene_context_location_markdown(location: &LocationSummary) -> String {
    let mut lines = vec!["\n## Location".to_string()];
    lines.push(format!("- Name: {}", location.name));
    lines.push(format!("- Kind: {}", location.kind));
    if let Some(realm) = location.realm.as_deref() {
        lines.push(format!("- Realm: {realm}"));
    }
    lines.push(format!("- Summary: {}", location.summary));
    lines.push(format!("- Location id: {}", location.location_id));
    lines.join("\n")
}

pub fn format_scene_context_agency_warning_markdown(agency_check: &AgencyCheckSummary) -> String {
    let mut lines = vec!["\n## Optional agency check".to_string()];
    if let Some(warning) = agency_check.warning.as_deref() {
        lines.push(format!("- {warning}"));
    } else {
        lines.push("- No craft question raised.".to_string());
    }
    lines.join("\n")
}

pub fn format_scene_context_agency_check_markdown(agency_check: &AgencyCheckSummary) -> String {
    let mut lines = vec!["\n## Scene context".to_string()];
    lines.push(format!(
        "- Protagonist character id: {}",
        agency_check
            .protagonist_character_id
            .as_deref()
            .unwrap_or("unknown")
    ));
    lines.push(format!(
        "- Recent scenes without a choice keyword match: {}",
        agency_check.scenes_since_active_choice
    ));
    lines.push(format!(
        "- Optional agency question raised: {}",
        agency_check.needs_active_choice
    ));
    lines.join("\n")
}

pub fn format_scene_context_relationships_markdown(
    relationships: &[RelationshipSummary],
) -> String {
    let mut lines = vec!["\n## Chapter arc".to_string()];
    if relationships.is_empty() {
        lines.push("- No relationship context resolved.".to_string());
    } else {
        for relationship in relationships {
            lines.push(format!(
                "- {} -> {} [{}], trust={}, tension={}",
                relationship.source_character_id,
                relationship.target_character_id,
                relationship.relationship_type,
                relationship.trust,
                relationship.tension
            ));
            push_briefing_list(&mut lines, "  dynamics", &relationship.dynamics);
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_knowledge_markdown(items: &[KnowledgeBriefingItem]) -> String {
    let mut lines = vec!["\n## Knowledge".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for item in items {
            lines.push(format!(
                "- {} [{}]: {}",
                item.character_id, item.scope, item.fact
            ));
            lines.push(format!("  source: {}", item.source));
            if let Some(learned_at) = item.learned_at.as_ref() {
                lines.push(format!(
                    "  learned at: {}:{}:{}",
                    learned_at.book_number,
                    learned_at.chapter_number,
                    learned_at.scene_order.unwrap_or_default()
                ));
            }
            if let Some(confidence) = item.confidence {
                lines.push(format!("  confidence: {confidence:.2}"));
            }
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_timeline_markdown(items: &[TimelineEventSummary]) -> String {
    let mut lines = vec!["\n## Timeline".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for event in items {
            lines.push(format!(
                "- {} ({}) @ {}:{}:{}",
                event.title,
                event.event_type,
                event.placement.book_number,
                event.placement.chapter_number,
                event.placement.scene_order.unwrap_or_default()
            ));
            lines.push(format!("  {}", event.summary));
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_economy_markdown(items: &[EconomySummary]) -> String {
    let mut lines = vec!["\n## Economies in play".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for economy in items {
            lines.push(format!(
                "- {} (currency: {})",
                economy.name,
                economy.currency.as_deref().unwrap_or("unspecified")
            ));
            lines.push(format!("  {}", economy.summary));
            if !economy.scarce_resources.is_empty() {
                lines.push(format!("  Scarce: {}", economy.scarce_resources.join(", ")));
            }
            if !economy.trade_goods.is_empty() {
                lines.push(format!("  Trade goods: {}", economy.trade_goods.join(", ")));
            }
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_future_knowledge_markdown(items: &[FutureKnowledgeSummary]) -> String {
    let mut lines = vec!["\n## Future knowledge".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for item in items {
            lines.push(format!(
                "- {}: {}",
                item.character_id, item.knowledge_summary
            ));
            lines.push(format!("  source: {}", item.source));
            lines.push(format!(
                "  learned at: {}:{}:{}",
                item.learned_at.book_number,
                item.learned_at.chapter_number,
                item.learned_at.scene_order.unwrap_or_default()
            ));
            if let Some(expires_at) = item.expires_at.as_ref() {
                lines.push(format!(
                    "  expires at: {}:{}:{}",
                    expires_at.book_number,
                    expires_at.chapter_number,
                    expires_at.scene_order.unwrap_or_default()
                ));
            }
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_world_state_markdown(world_state: &WorldStateSummary) -> String {
    let mut lines = vec!["\n## World state".to_string()];
    lines.push(format!(
        "- Controlling faction: {}",
        world_state
            .controlling_faction
            .as_deref()
            .unwrap_or("unknown")
    ));
    lines.push(format!(
        "- Status: {}",
        world_state.status.as_deref().unwrap_or("unknown")
    ));
    lines.push(format!(
        "- Prosperity: {}",
        world_state.prosperity.as_deref().unwrap_or("unknown")
    ));
    lines.push(format!(
        "- Stability: {}",
        world_state.stability.as_deref().unwrap_or("unknown")
    ));
    lines.push(format!(
        "- Threat level: {}",
        world_state.threat_level.as_deref().unwrap_or("unknown")
    ));
    push_briefing_list(
        &mut lines,
        "- Sensory details",
        &world_state.sensory_details,
    );
    lines.join("\n")
}

pub fn format_scene_context_system_overlays_markdown(items: &[SystemOverlaySummary]) -> String {
    let mut lines = vec!["\n## System overlays".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for overlay in items {
            lines.push(format!(
                "- {} [{}], visibility: {}",
                overlay.system_name, overlay.system_type, overlay.visibility
            ));
            lines.push(format!("  rules: {}", overlay.rules));
            push_briefing_list(&mut lines, "  stats", &overlay.stats);
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_pacing_markdown(
    items: &[PacingDirectiveSummary],
    realized_intensity_trend: Option<&str>,
) -> String {
    let mut lines = vec!["\n## Pacing".to_string()];
    if let Some(trend) = realized_intensity_trend {
        lines.push(format!("- {trend}"));
    }
    if items.is_empty() {
        if realized_intensity_trend.is_none() {
            lines.push("- None.".to_string());
        }
    } else {
        for directive in items {
            lines.push(format!(
                "- Arc {} for character {}",
                directive.character_arc_id, directive.character_id
            ));
            lines.push(format!("  tracker: {}", directive.tracker_id));
            lines.push(format!("  status: {}", directive.status));
            lines.push(format!("  velocity: {}", directive.velocity));
            lines.push(format!(
                "  current progress: {:.2}",
                directive.current_progress
            ));
            push_briefing_list(&mut lines, "  warnings", &directive.warnings);
            if let Some(next_milestone) = directive.next_milestone.as_deref() {
                lines.push(format!("  next milestone: {next_milestone}"));
            }
            lines.push(format!(
                "  budget remaining: {:.2}",
                directive.budget_remaining
            ));
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_promises_markdown(items: &[NarrativePromiseDueSummary]) -> String {
    let mut lines = vec!["\n## Promises".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for promise in items {
            lines.push(format!(
                "- {} [{}] ({}) planted at {}:{}:{}",
                promise.description,
                promise.promise_type,
                promise.status,
                promise.planted_at.book_number,
                promise.planted_at.chapter_number,
                promise.planted_at.scene_order.unwrap_or_default()
            ));
            lines.push(format!("  urgency: {}", promise.urgency));
            lines.push(format!(
                "  chapters since plant: {}",
                promise.chapters_since_plant
            ));
            if let Some(payoff) = promise.planned_payoff.as_ref() {
                lines.push(format!(
                    "  planned payoff: {}:{}:{}",
                    payoff.book_number,
                    payoff.chapter_number,
                    payoff.scene_order.unwrap_or_default()
                ));
            }
            push_briefing_list(&mut lines, "  notes", &promise.notes);
        }
    }
    lines.join("\n")
}

/// Maximum length, in characters, of an [`ActiveThreadSummary`] statement.
/// Statements longer than this are truncated on a char boundary.
pub const ACTIVE_THREAD_STATEMENT_CHARS: usize = 240;

/// Char-boundary-safe truncation of a targeted-thread statement so the result
/// is at most [`ACTIVE_THREAD_STATEMENT_CHARS`] characters *including* the
/// trailing ellipsis. The cut always lands on a char boundary, so multibyte
/// text near the budget is never split.
pub fn truncate_active_thread_statement(text: &str) -> String {
    const ELLIPSIS: &str = "...";
    if text.chars().count() <= ACTIVE_THREAD_STATEMENT_CHARS {
        return text.trim().to_string();
    }
    // Reserve room for the ellipsis so the total stays within budget.
    let keep = ACTIVE_THREAD_STATEMENT_CHARS.saturating_sub(ELLIPSIS.chars().count());
    let end_byte = text
        .char_indices()
        .nth(keep)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len());
    format!("{}{ELLIPSIS}", text[..end_byte].trim_end())
}

/// Render one active-thread line: `- [kind] name — statement (status)`, with an
/// appended ` | next: <expectation>` when present.
fn format_active_thread_line(thread: &ActiveThreadSummary) -> String {
    let mut line = format!("- [{}] {} — {}", thread.kind, thread.name, thread.statement);
    if !thread.status.is_empty() {
        line.push_str(&format!(" ({})", thread.status));
    }
    if let Some(next) = thread.next_expectation.as_deref() {
        line.push_str(&format!(" | next: {next}"));
    }
    line
}

/// Render the ACTIVE THREADS block for scene-context markdown. Returns an empty
/// string when there are no threads so the block is omitted entirely.
pub fn format_scene_context_active_threads_markdown(items: &[ActiveThreadSummary]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut lines = vec!["\n## ACTIVE THREADS".to_string()];
    for thread in items {
        lines.push(format_active_thread_line(thread));
    }
    lines.join("\n")
}

/// Maximum length, in characters, of a previous-scene closing excerpt.
pub const PREVIOUS_SCENE_TAIL_CHARS: usize = 1200;
/// Total character budget for earlier prose from the current chapter.
pub const CHAPTER_PROSE_SO_FAR_CHARS: usize = 8_000;
/// Maximum character budget for the closing scene of the previous chapter at scene 1.
pub const PRIOR_CHAPTER_HANDOFF_CHARS: usize = 2_400;

/// Take up to `max_chars` from the end of `full_text` on a valid UTF-8 char boundary.
/// When truncated, prefers starting cleanly at a paragraph break inside the leading
/// 25% of the window so the excerpt reads cleanly.
pub fn scene_tail_paragraph_safe(full_text: &str, max_chars: usize) -> Option<(String, bool)> {
    if full_text.trim().is_empty() || max_chars == 0 {
        return None;
    }
    let char_count = full_text.chars().count();
    if char_count <= max_chars {
        return Some((full_text.to_string(), false));
    }
    let skip = char_count - max_chars;
    let start_byte = full_text
        .char_indices()
        .nth(skip)
        .map(|(idx, _)| idx)
        .unwrap_or(full_text.len());
    let tail = &full_text[start_byte..];
    let mut paragraph_scan_limit = tail.len() / 4;
    while paragraph_scan_limit > 0 && !tail.is_char_boundary(paragraph_scan_limit) {
        paragraph_scan_limit -= 1;
    }
    if let Some(break_offset) = tail[..paragraph_scan_limit].find("\n\n") {
        let candidate = tail[break_offset + 2..].trim_start_matches('\n');
        if !candidate.trim().is_empty() {
            return Some((candidate.to_string(), true));
        }
    }
    Some((tail.to_string(), true))
}

/// Char-boundary-safe closing excerpt: the final at most
/// [`PREVIOUS_SCENE_TAIL_CHARS`] characters of `full_text`, taken from the END.
/// Returns `None` when the prose is empty or whitespace-only, so an empty
/// excerpt is never surfaced. The cut always lands on a char boundary, so
/// multibyte text near the budget is never split.
pub fn scene_closing_excerpt(full_text: &str) -> Option<String> {
    scene_tail_paragraph_safe(full_text, PREVIOUS_SCENE_TAIL_CHARS).map(|(text, _)| text)
}

/// Render the CHAPTER PROSE SO FAR block for scene-context markdown.
/// Returns an empty string when there are no earlier excerpts.
pub fn format_scene_context_recent_chapter_prose_markdown(items: &[ChapterProseExcerpt]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut blocks = vec!["\n## CHAPTER PROSE SO FAR".to_string()];
    for item in items {
        if let Some(reason) = item.elided_reason.as_deref() {
            blocks.push(format!(
                "\n### Ch {}.{}\n[prose withheld — {}]\nSummary: {}",
                item.chapter_number, item.scene_order, reason, item.prose
            ));
        } else if item.truncated {
            blocks.push(format!(
                "\n### Ch {}.{} (continued)\n…{}",
                item.chapter_number, item.scene_order, item.prose
            ));
        } else {
            blocks.push(format!(
                "\n### Ch {}.{}\n{}",
                item.chapter_number, item.scene_order, item.prose
            ));
        }
    }
    blocks.join("\n")
}

/// Render the PREVIOUS SCENE (closing) block for scene-context markdown.
/// Returns an empty string when there is no preceding-scene tail so the block
/// is omitted entirely.
pub fn format_scene_context_previous_scene_tail_markdown(
    tail: Option<&PreviousSceneTail>,
) -> String {
    let Some(tail) = tail else {
        return String::new();
    };
    // A rating-elided tail carries the neighbour's SUMMARY, not its prose. The
    // "…" prefix used for a real tail would present that summary as the scene's
    // closing lines and invite the agent to continue from it verbatim, so the
    // elided form is labelled instead.
    if let Some(reason) = tail.elided_reason.as_deref() {
        return format!(
            "\n## PREVIOUS SCENE (closing)\nCh {}.{} [prose withheld — {}]\nSummary: {}",
            tail.chapter_number, tail.scene_order, reason, tail.excerpt
        );
    }
    format!(
        "\n## PREVIOUS SCENE (closing)\nCh {}.{}: …{}",
        tail.chapter_number, tail.scene_order, tail.excerpt
    )
}

/// Render the ACTIVE THREADS block for chapter-briefing markdown. Returns an
/// empty string when there are no threads so the block is omitted entirely.
pub fn format_chapter_briefing_active_threads_markdown(items: &[ActiveThreadSummary]) -> String {
    if items.is_empty() {
        return String::new();
    }
    let mut lines = vec!["\n## ACTIVE THREADS".to_string()];
    for thread in items {
        lines.push(format_active_thread_line(thread));
    }
    lines.join("\n")
}

pub fn format_scene_context_characters_markdown(items: &[CharacterStateSummary]) -> String {
    let mut lines = vec!["\n## Characters".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for character in items {
            lines.push(format!(
                "- {} ({}) [{}]",
                character.name, character.role, character.character_id
            ));
            lines.push(format!("  summary: {}", character.summary));
            lines.push(format!(
                "  emotional state: {:?}",
                character.emotional_state
            ));
            push_briefing_list(&mut lines, "  goals", &character.goals);
            push_briefing_list(&mut lines, "  status", &character.status);
            push_briefing_list(&mut lines, "  notes", &character.notes);
            if let Some(profile) = &character.emotional_profile {
                if !profile.base_emotions.is_empty() {
                    lines.push(format!("  typical emotions: {:?}", profile.base_emotions));
                }
                push_briefing_list(&mut lines, "  suppressed emotions", &profile.suppressed);
                push_briefing_list(&mut lines, "  emotional triggers", &profile.triggers);
                push_briefing_list(
                    &mut lines,
                    "  defense mechanisms",
                    &profile.defense_mechanisms,
                );
                if let Some(range) = &profile.flex_range {
                    if let Some(low) = &range.low {
                        lines.push(format!("  lower emotional range: {low}"));
                    }
                    if let Some(high) = &range.high {
                        lines.push(format!("  upper emotional range: {high}"));
                    }
                }
            }
            if let Some(profile) = &character.voice_profile {
                if let Some(tone) = &profile.tone {
                    lines.push(format!("  voice tone: {tone}"));
                }
                push_briefing_list(&mut lines, "  vocabulary", &profile.vocabulary);
                push_briefing_list(
                    &mut lines,
                    "  sentence patterns",
                    &profile.sentence_structure,
                );
                push_briefing_list(&mut lines, "  speech habits", &profile.tics);
                push_briefing_list(
                    &mut lines,
                    "  disallowed phrasing",
                    &profile.forbidden_words,
                );
                push_briefing_list(
                    &mut lines,
                    "  illustrative voice examples",
                    &profile.example_lines,
                );
            }
        }
    }
    lines.join("\n")
}

pub fn format_scene_context_semantic_references_markdown(
    items: &[SearchBibleResultItem],
) -> String {
    let mut lines = vec!["\n## Semantic references".to_string()];
    if items.is_empty() {
        lines.push("- None.".to_string());
    } else {
        for item in items {
            lines.push(format!(
                "- {} ({}) score={:.3}: {}",
                item.title, item.entity_type, item.score, item.excerpt
            ));
        }
    }
    lines.join("\n")
}

pub fn scene_context_subjects_markdown(subjects: &[SnapshotSubject]) -> String {
    if subjects.is_empty() {
        return String::new();
    }

    let mut lines = vec!["\n## Subjects".to_string()];
    for snapshot in subjects {
        lines.push(snapshot.render_markdown(RenderDepth::Standard));
    }
    lines.join("\n\n")
}

// =============================================================================
// Canonical fact rendering helpers (used by chapter-briefing facts section).
// =============================================================================

pub fn canonical_fact_read_model_value_display(fact: &CanonicalFactReadModel) -> String {
    if let Some(value_text) = fact.value_text.as_ref().filter(|value| !value.is_empty()) {
        return value_text.clone();
    }
    if let Some(value_number) = fact.value_number {
        let rendered_number = canonical_fact_float_string(value_number);
        if let Some(unit) = fact.value_unit.as_ref().filter(|unit| !unit.is_empty()) {
            return format!("{rendered_number} {unit}");
        }
        return rendered_number;
    }
    if let Some(value_json) = fact.value_json.as_ref() {
        return value_json.to_string();
    }
    String::new()
}

pub fn canonical_fact_float_string(value: f64) -> String {
    let mut rendered = value.to_string();
    if rendered.contains('.') {
        while rendered.ends_with('0') {
            rendered.pop();
        }
        if rendered.ends_with('.') {
            rendered.pop();
        }
    }
    rendered
}

// =============================================================================
// Writer-state shared helpers
//
// These were the writer-state-specific helpers in the SurrealDB-era
// `services/mod.rs` (lines 18917-19053 in 705b835^). They build the
// `WriterState` payload alongside `get_writer_state` and the
// `format_writer_state_markdown` renderer above. Kept here so the service
// layer stays a thin orchestrator over `Repository` calls plus these pure
// helpers.
// =============================================================================

/// Stable, totally-ordered key for "place X within the book/chapter/scene grid".
/// Used to compare arbitrary placements (e.g., promise `planted_at` vs cursor
/// position). See [`SCENE_RADIX`]/[`CHAPTER_RADIX`]: placement components are
/// validated below their radixes at write time, so the packing is collision-free.
pub fn story_index(book_number: i32, chapter_number: i32, scene_order: i32) -> i64 {
    pack_story_index(book_number, chapter_number, scene_order)
}

/// Same as [`story_index`] but for chapter-level placements (scene order 0), so
/// it stays directly comparable with scene-level indices.
pub fn chapter_story_index(book_number: i32, chapter_number: i32) -> i64 {
    pack_story_index(book_number, chapter_number, 0)
}

/// Map the persisted intent string to a typed [`WriterIntent`]. Unknown
/// values fall back to `Drafting` because that's the value writers see most
/// often and the cheapest mismap.
pub fn parse_writer_intent(value: &str) -> WriterIntent {
    match value.trim().to_ascii_lowercase().as_str() {
        "planning" => WriterIntent::Planning,
        "revising" => WriterIntent::Revising,
        "idle" => WriterIntent::Idle,
        _ => WriterIntent::Drafting,
    }
}

/// Projection of a SQLite [`Scene`] record into the
/// [`RecentSceneSummary`] surfaced by `get_writer_state.recent_scenes`.
pub fn writer_state_recent_scene_summary(scene: Scene) -> RecentSceneSummary {
    RecentSceneSummary {
        scene_id: scene.id,
        book_number: scene.book_number,
        chapter_number: scene.chapter_number,
        scene_order: scene.scene_order,
        summary: scene.summary,
        updated_at: scene.updated_at.to_rfc3339(),
    }
}

/// List of section identifiers that the assembled writer state contains.
/// Drives both [`writer_state_includes_section`] and the inclusion metadata
/// exposed via `bundle_summary.included_sections`. Mandatory sections always
/// appear; optional ones are gated on caller flags or actual content.
pub fn writer_state_included_sections(
    include_subjects: bool,
    include_recent_activity: bool,
    include_chapter_outline: bool,
    include_book_outline: bool,
) -> Vec<String> {
    let mut sections = vec![
        "current".to_string(),
        "next".to_string(),
        "hard_constraints".to_string(),
        "recent_scenes".to_string(),
        "open_promises_due_now".to_string(),
        "active_overlays".to_string(),
        "drift_warnings".to_string(),
        "unsynced_local_files".to_string(),
    ];
    if include_subjects {
        sections.push("subjects".to_string());
    }
    if include_recent_activity {
        sections.push("recent_session_activity".to_string());
    }
    if include_chapter_outline {
        sections.push("chapter_outline".to_string());
    }
    if include_book_outline {
        sections.push("book_outline".to_string());
    }
    sections
}

/// Drop a writer-state section in place. Used by
/// [`enforce_writer_state_budget`] to shrink the payload to fit
/// `budget_tokens`. Mirrors the original SurrealDB service helper exactly so
/// JSON-mode trims and Markdown-mode trims agree on what survives.
pub fn trim_writer_state_section(state: &mut WriterState, section_id: &str) {
    match section_id {
        "subjects" => state.subjects.clear(),
        "recent_scenes" => state.recent_scenes.clear(),
        "open_promises_due_now" => state.open_promises_due_now.clear(),
        "active_overlays" => state.active_overlays.clear(),
        "drift_warnings" => state.drift_warnings.clear(),
        "unsynced_local_files" => state.unsynced_local_files.clear(),
        "recent_session_activity" => state.recent_session_activity.clear(),
        "chapter_outline" => state.chapter_outline = None,
        "book_outline" => state.book_outline = None,
        _ => {}
    }
    state
        .bundle_summary
        .included_sections
        .retain(|candidate| candidate != section_id);
}

/// Estimate the token count for a writer-state payload in the requested
/// format. Markdown uses the rendered string; JSON uses the serialized value.
pub fn estimate_writer_state_tokens(format: ContextFormat, state: &WriterState) -> usize {
    match format {
        ContextFormat::Markdown => estimate_text_tokens(&format_writer_state_markdown(state)),
        ContextFormat::Json => {
            estimate_json_tokens(&serde_json::to_value(state).expect("writer state to json"))
        }
    }
}

const WRITER_STATE_REQUIRED_TEXT_CAP: usize = 600;
const WRITER_STATE_HARD_CONSTRAINT_TEXT_CAP: usize = 240;

fn writer_state_section_item_count(state: &WriterState, section_id: &str) -> usize {
    match section_id {
        "subjects" => state.subjects.len(),
        "recent_scenes" => state.recent_scenes.len(),
        "open_promises_due_now" => state.open_promises_due_now.len(),
        "active_overlays" => state.active_overlays.len(),
        "drift_warnings" => state.drift_warnings.len(),
        "unsynced_local_files" => state.unsynced_local_files.len(),
        "recent_session_activity" => state.recent_session_activity.len(),
        "chapter_outline" => usize::from(state.chapter_outline.is_some()),
        "book_outline" => usize::from(state.book_outline.is_some()),
        _ => 0,
    }
}

fn writer_state_omission_hint(section_id: &str) -> (&'static str, &'static str) {
    match section_id {
        "recent_scenes" => (
            "get_scene_context",
            "read one scene directly, or re-run get_writer_state with a larger budget_tokens",
        ),
        "subjects" => (
            "get_character_snapshot",
            "read one character directly, or re-run get_writer_state with a larger budget_tokens",
        ),
        "chapter_outline" | "book_outline" => (
            "get_chapter_briefing",
            "request the target chapter briefing, or re-run get_writer_state with a larger budget_tokens",
        ),
        "recent_session_activity" => (
            "list_changes",
            "page recent operations, or re-run get_writer_state with a larger budget_tokens",
        ),
        _ => (
            "get_writer_state",
            "re-run with a larger budget_tokens to include the full section",
        ),
    }
}

fn record_writer_state_omission(
    state: &mut WriterState,
    section: &str,
    reason: &str,
    omitted: usize,
) {
    if omitted == 0 {
        return;
    }
    if let Some(existing) = state
        .omissions
        .iter_mut()
        .find(|entry| entry.section == section && entry.reason == reason)
    {
        existing.omitted = existing.omitted.saturating_add(omitted);
        return;
    }
    let (fetch_with, hint) = writer_state_omission_hint(section);
    state.omissions.push(WriterStateOmission {
        section: section.to_string(),
        reason: reason.to_string(),
        omitted,
        fetch_with: fetch_with.to_string(),
        hint: hint.to_string(),
    });
}

fn truncate_writer_state_text(value: &mut String, max_chars: usize) -> bool {
    if value.chars().count() <= max_chars {
        return false;
    }
    *value = value
        .chars()
        .take(max_chars.saturating_sub(1))
        .collect::<String>();
    value.push('…');
    true
}

/// Apply one required-section compaction step. Returns false when no
/// further safe compaction is available.
fn compact_writer_state_required_once(state: &mut WriterState) -> bool {
    let mut truncated_constraints = 0;
    for constraint in &mut state.hard_constraints {
        if truncate_writer_state_text(
            &mut constraint.statement,
            WRITER_STATE_HARD_CONSTRAINT_TEXT_CAP,
        ) {
            truncated_constraints += 1;
        }
    }
    if truncated_constraints > 0 {
        record_writer_state_omission(state, "hard_constraints", "text_cap", truncated_constraints);
        return true;
    }

    for limit in [8, 4, 2, 1] {
        if state.hard_constraints.len() > limit {
            let omitted = state.hard_constraints.len() - limit;
            state.hard_constraints.truncate(limit);
            record_writer_state_omission(state, "hard_constraints", "section_cap", omitted);
            return true;
        }
    }

    if let Some(summary) = state.current.last_completed_scene_summary.as_mut()
        && truncate_writer_state_text(summary, WRITER_STATE_REQUIRED_TEXT_CAP)
    {
        record_writer_state_omission(state, "current.last_completed_scene_summary", "text_cap", 1);
        return true;
    }
    if let Some(scene) = state.current.scene.as_mut()
        && truncate_writer_state_text(&mut scene.summary, WRITER_STATE_REQUIRED_TEXT_CAP)
    {
        record_writer_state_omission(state, "current.scene.summary", "text_cap", 1);
        return true;
    }
    if let Some(focus) = state.next.intended_focus.as_mut()
        && truncate_writer_state_text(focus, WRITER_STATE_REQUIRED_TEXT_CAP)
    {
        record_writer_state_omission(state, "next.intended_focus", "text_cap", 1);
        return true;
    }
    if state.next.suggested_subjects.len() > 2 {
        let omitted = state.next.suggested_subjects.len() - 2;
        state.next.suggested_subjects.truncate(2);
        record_writer_state_omission(state, "next.suggested_subjects", "section_cap", omitted);
        return true;
    }
    false
}

/// Shrink a writer-state payload until `measure` reports it fits
/// `token_budget`. Optional sections are dropped first (in
/// [`WRITER_STATE_TRIMMING_ORDER`]); required sections are then compacted and
/// every reduction is recorded in `omissions`. `measure` is supplied by the
/// caller so direct state reads and the public envelope (which also carries
/// rendered markdown) enforce the budget against their actual output.
pub fn fit_writer_state_to_budget<F>(
    token_budget: usize,
    state: &mut WriterState,
    mut measure: F,
) -> anyhow::Result<()>
where
    F: FnMut(&WriterState) -> usize,
{
    state.bundle_summary.token_budget = Some(token_budget);
    state.bundle_summary.estimated_tokens = 0;
    let initial_tokens = measure(state);
    if initial_tokens <= token_budget {
        state.bundle_summary.estimated_tokens = initial_tokens;
        return Ok(());
    }

    for section_id in WRITER_STATE_TRIMMING_ORDER {
        if measure(state) <= token_budget {
            break;
        }
        if !writer_state_includes_section(state, section_id) {
            continue;
        }
        let omitted = writer_state_section_item_count(state, section_id);
        record_writer_state_omission(state, section_id, "budget", omitted);
        trim_writer_state_section(state, section_id);
    }

    while measure(state) > token_budget {
        if !compact_writer_state_required_once(state) {
            break;
        }
    }

    let final_tokens = measure(state);
    if final_tokens > token_budget {
        anyhow::bail!(
            "budget_tokens ({token_budget}) too small to fit mandatory writer-state sections \
             after compaction (estimated {final_tokens} tokens). Increase budget_tokens."
        );
    }
    state.bundle_summary.estimated_tokens = final_tokens;
    state.bundle_summary.truncated = true;
    Ok(())
}

/// Backwards-compatible wrapper that measures the state in its requested
/// format. The public envelope uses [`fit_writer_state_to_budget`] directly so
/// its rendered markdown is included in the measurement.
pub fn enforce_writer_state_budget(
    format: ContextFormat,
    token_budget: usize,
    state: &mut WriterState,
) -> anyhow::Result<()> {
    fit_writer_state_to_budget(token_budget, state, |state| {
        estimate_writer_state_tokens(format, state)
    })
}

// =============================================================================
// Scene-context / chapter-briefing constants + helpers (ported from
// services/mod.rs in 705b835^).
//
// These are the pure helpers the Tier 1.2 aggregators (`get_scene_context`
// and `get_chapter_briefing`) rely on. They were defined alongside the
// SurrealDB service in the reference; the SQLite stack keeps them here so
// the service stays a thin orchestrator over `Repository` calls plus pure
// projections.
// =============================================================================

pub const DEFAULT_SCENE_CONTEXT_BUDGET_TOKENS: usize = 24_000;
/// Extra room added when mandatory scene hard constraints alone exceed the
/// caller's preferred budget. Hard constraints are canon, not optional prompt
/// filler, so the service expands instead of dropping or rejecting them.
pub const SCENE_CONTEXT_HARD_CONSTRAINT_HEADROOM_TOKENS: usize = 4_000;
/// Default markdown-render token budget for `check_consistency`. Mirrors the
/// SurrealDB-era `DEFAULT_CHECK_CONSISTENCY_BUDGET_TOKENS = 4000`.
pub const DEFAULT_CHECK_CONSISTENCY_BUDGET_TOKENS: usize = 4000;
pub const DEFAULT_CHAPTER_BRIEFING_BUDGET_TOKENS: usize = 8000;
pub const DEFAULT_CHAPTER_BRIEFING_RECENT_LIMIT: usize = 3;
pub const MAX_CHAPTER_BRIEFING_RECENT_LIMIT: usize = 5;

/// Scene-context section ids embedded inside a chapter briefing. Mirrors the
/// reference constant; passed through to `get_scene_context` so the bundled
/// slice keeps a stable shape independent of caller flags.
pub const CHAPTER_BRIEFING_SCENE_CONTEXT_SECTIONS: &[&str] = &[
    "novel",
    "reader_contract",
    "world_rules",
    "system_overlays",
    "timeline_briefing",
    "future_knowledge_briefing",
    "pacing_directives",
    "narrative_promises_due",
    "knowledge_briefing",
    "semantic_references",
    "subjects",
    "scene",
    "location",
    "world_state",
    "characters",
    "relationships",
    "agency_check",
];

/// Empty `ReaderContract` used when the caller opts out of the
/// `reader_contract` section (or when the bundle trimmer drops it).
pub fn empty_reader_contract() -> ReaderContract {
    ReaderContract {
        promise: String::new(),
        style_notes: Vec::new(),
        boundaries: Vec::new(),
    }
}

pub fn empty_location_summary() -> LocationSummary {
    LocationSummary {
        location_id: String::new(),
        name: String::new(),
        kind: String::new(),
        realm: None,
        summary: String::new(),
    }
}

pub fn empty_world_state_summary() -> WorldStateSummary {
    WorldStateSummary {
        controlling_faction: None,
        status: None,
        prosperity: None,
        stability: None,
        threat_level: None,
        sensory_details: Vec::new(),
    }
}

pub fn empty_agency_check_summary() -> AgencyCheckSummary {
    AgencyCheckSummary {
        protagonist_character_id: None,
        scenes_since_active_choice: 0,
        needs_active_choice: false,
        warning: None,
    }
}

// -----------------------------------------------------------------------------
// World-rule relevance filtering. Identical algorithm to the reference: rules
// without `relevance_tags` are always included; tagged rules are kept only if
// at least one tag matches the rendered haystack (location + characters).
// When *every* tagged rule misses, the full set is returned (best-effort).
// -----------------------------------------------------------------------------

/// Lightweight projection of the character data used by the relevance filter.
/// Carries only the fields the haystack-builder reads so callers don't have
/// to plumb full Character records through to a pure helper.
#[derive(Debug, Clone)]
pub struct WorldRuleContextCharacter {
    pub name: String,
    pub role: String,
    pub summary: String,
}

pub fn filter_relevant_world_rules(
    rules: &[WorldRule],
    location: &Location,
    characters: &[WorldRuleContextCharacter],
) -> Vec<WorldRule> {
    if rules.is_empty() {
        return Vec::new();
    }

    let context_terms = world_rule_context_terms(location, characters);
    let context_haystack = context_terms.join(" ");
    let mut filtered = Vec::new();
    let mut saw_tagged_rule = false;
    let mut matched_tagged_rule = false;

    for rule in rules {
        if rule.relevance_tags_or_empty().is_empty() {
            filtered.push(rule.clone());
            continue;
        }

        saw_tagged_rule = true;
        if rule
            .relevance_tags_or_empty()
            .iter()
            .any(|tag| world_rule_tag_matches_context(tag, &context_haystack))
        {
            matched_tagged_rule = true;
            filtered.push(rule.clone());
        }
    }

    if saw_tagged_rule && !matched_tagged_rule {
        return rules.to_vec();
    }

    filtered
}

fn world_rule_context_terms(
    location: &Location,
    characters: &[WorldRuleContextCharacter],
) -> Vec<String> {
    let mut terms = BTreeSet::new();
    collect_relevance_terms(&mut terms, &location.name);
    collect_relevance_terms(&mut terms, &location.kind);
    if let Some(realm) = location.realm.as_deref() {
        collect_relevance_terms(&mut terms, realm);
    }
    collect_relevance_terms(&mut terms, &location.summary);

    for character in characters {
        collect_relevance_terms(&mut terms, &character.name);
        collect_relevance_terms(&mut terms, &character.role);
        collect_relevance_terms(&mut terms, &character.summary);
    }

    terms.into_iter().collect()
}

fn collect_relevance_terms(terms: &mut BTreeSet<String>, text: &str) {
    let normalized = normalize_relevance_text(text);
    if normalized.is_empty() {
        return;
    }

    terms.insert(normalized.clone());
    for token in normalized.split_whitespace() {
        if token.len() >= 4 {
            terms.insert(token.to_string());
        }
    }
}

fn world_rule_tag_matches_context(tag: &str, context_haystack: &str) -> bool {
    let normalized = normalize_relevance_text(tag);
    if normalized.is_empty() {
        return false;
    }
    if normalized == "always" || normalized == "core" {
        return true;
    }
    context_haystack.contains(&normalized)
}

fn normalize_relevance_text(text: &str) -> String {
    text.chars()
        .map(|ch| {
            if ch.is_ascii_alphanumeric() {
                ch.to_ascii_lowercase()
            } else {
                ' '
            }
        })
        .collect::<String>()
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ")
}

// -----------------------------------------------------------------------------
// Pacing / promise / agency helpers.
// -----------------------------------------------------------------------------

/// Mean realized intensity per `(book_number, chapter_number)`, computed from
/// scene-beat annotations. Only measurements for the current prose contribute.
/// A chapter without a current measurement produces no entry. Shared by
/// the `pacing_drift` consistency check and the `get_scene_context` realized-
/// intensity feed-forward so the two surfaces never disagree about the same
/// per-chapter means. Deterministic (BTreeMap keys iterate in sorted order).
pub(crate) fn chapter_mean_intensities(
    scenes: &[Scene],
    annotations: &[SceneBeatAnnotation],
) -> std::collections::BTreeMap<(i32, i32), f64> {
    use std::collections::BTreeMap;

    let annotation_by_scene: BTreeMap<&str, &SceneBeatAnnotation> = annotations
        .iter()
        .map(|annotation| (annotation.scene_id.as_str(), annotation))
        .collect();

    let mut chapter_intensities: BTreeMap<(i32, i32), Vec<f64>> = BTreeMap::new();
    for scene in scenes {
        if let Some(intensity) = annotation_by_scene
            .get(scene.id.as_str())
            .and_then(|annotation| annotation.current_intensity(scene))
        {
            chapter_intensities
                .entry((scene.book_number, scene.chapter_number))
                .or_default()
                .push(intensity);
        }
    }

    chapter_intensities
        .into_iter()
        .map(|(key, values)| {
            let mean = values.iter().sum::<f64>() / values.len() as f64;
            (key, mean)
        })
        .collect()
}

/// Whether the trend across `values` (chronological chapter means) reads as
/// rising, falling, or flat. Flat when the max-min spread is within
/// `REALIZED_INTENSITY_FLAT_EPSILON`; otherwise the sign of last-minus-first
/// decides. Only meaningful for two or more values.
pub(crate) const REALIZED_INTENSITY_FLAT_EPSILON: f64 = 0.05;

/// Number of prior annotated chapters the realized-intensity feed-forward
/// summarizes. Fixed by T-109; not a configurable knob.
pub(crate) const REALIZED_INTENSITY_TREND_WINDOW: usize = 3;

fn realized_intensity_direction(values: &[f64]) -> &'static str {
    let min = values.iter().cloned().fold(f64::INFINITY, f64::min);
    let max = values.iter().cloned().fold(f64::NEG_INFINITY, f64::max);
    if max - min <= REALIZED_INTENSITY_FLAT_EPSILON {
        "flat"
    } else if values.last() >= values.first() {
        "rising"
    } else {
        "falling"
    }
}

/// Linearly interpolate the expected intensity at `position` (a 0..1 book
/// fraction) from a curve's sampled `intensity_points`. Returns `None` when
/// fewer than two points are present. Points are sorted by position; a position
/// outside the sampled range clamps to the nearest endpoint. Deterministic.
pub(crate) fn interpolate_expected_intensity(
    intensity_points: &[super::sqlite::json_records::StoredIntensityPoint],
    position: f64,
) -> Option<f64> {
    if intensity_points.len() < 2 {
        return None;
    }
    let mut points: Vec<(f64, f64)> = intensity_points
        .iter()
        .map(|point| (point.position, point.intensity))
        .collect();
    points.sort_by(|a, b| a.0.partial_cmp(&b.0).unwrap_or(std::cmp::Ordering::Equal));

    // Clamp outside the sampled range to the nearest endpoint.
    if position <= points[0].0 {
        return Some(points[0].1);
    }
    let last = points[points.len() - 1];
    if position >= last.0 {
        return Some(last.1);
    }
    // Find the surrounding pair and interpolate.
    for window in points.windows(2) {
        let (lo_pos, lo_int) = window[0];
        let (hi_pos, hi_int) = window[1];
        if position >= lo_pos && position <= hi_pos {
            let span = hi_pos - lo_pos;
            if span <= f64::EPSILON {
                return Some(lo_int);
            }
            let t = (position - lo_pos) / span;
            return Some(lo_int + t * (hi_int - lo_int));
        }
    }
    // Unreachable given the clamps above, but stay total.
    Some(last.1)
}

/// Build the realized-intensity feed-forward directive for a scene about to be
/// drafted in `(book_number, chapter_number)`. Summarizes the last up-to-3
/// annotated chapters strictly before `chapter_number` in the same book (a
/// chapter with no non-NULL intensity annotation is excluded). Returns `None`
/// when no prior chapter is annotated; a single-chapter window states the mean
/// with no direction claim; two or three chapters state the sequence and its
/// direction. Values are rounded to two decimals and the directive is capped at
/// 300 chars. Deterministic.
///
/// When the book's pacing curve carries ≥2 `intensity_points` AND the chapter
/// denominator (`max_chapter`) is derivable, the directive is extended with a
/// `; curve expects {e:.2} here` clause where `e` is the linearly interpolated
/// expected intensity at `chapter_number / max_chapter` (clamped to 0..1). With
/// fewer than two points or an underivable denominator, the without-expectation
/// form is emitted verbatim.
pub(crate) fn realized_intensity_trend_directive(
    chapter_means: &std::collections::BTreeMap<(i32, i32), f64>,
    book_number: i32,
    chapter_number: i32,
    intensity_points: &[super::sqlite::json_records::StoredIntensityPoint],
    max_chapter: Option<i32>,
) -> Option<String> {
    let mut prior: Vec<f64> = chapter_means
        .iter()
        .filter(|((book, chapter), _)| *book == book_number && *chapter < chapter_number)
        .map(|(_, mean)| (*mean * 100.0).round() / 100.0)
        .collect();
    if prior.is_empty() {
        return None;
    }
    // `chapter_means` iterates in ascending (book, chapter) order, so `prior` is
    // already chronological; keep only the last `WINDOW` chapters.
    if prior.len() > REALIZED_INTENSITY_TREND_WINDOW {
        prior.drain(0..prior.len() - REALIZED_INTENSITY_TREND_WINDOW);
    }

    let sequence = prior
        .iter()
        .map(|value| format!("{value:.2}"))
        .collect::<Vec<_>>()
        .join(" → ");
    let n = prior.len();

    let mut directive = if n == 1 {
        format!("Realized intensity over the latest measured chapter: {sequence}")
    } else {
        let direction = realized_intensity_direction(&prior);
        format!(
            "Realized intensity over the latest {n} measured chapters: {sequence} ({direction})"
        )
    };

    // Expectation clause: only when a curve with ≥2 points and a derivable
    // chapter denominator lets us interpolate an expected intensity here.
    if let Some(denominator) = max_chapter.filter(|max| *max > 0) {
        let position = (chapter_number as f64 / denominator as f64).clamp(0.0, 1.0);
        if let Some(expected) = interpolate_expected_intensity(intensity_points, position) {
            directive.push_str(&format!("; curve expects {expected:.2} here"));
        }
    }

    Some(truncate_at_chars(&directive, 300))
}

/// A summary contributes only when its dedicated arc_advances field contains
/// the exact stored arc record ID. The chapter key preserves the book boundary.
pub(crate) type ChapterArcAdvances = BTreeMap<String, BTreeSet<(i32, i32)>>;

pub(crate) fn evidenced_arc_chapters(
    arc: &CharacterArc,
    advances: &ChapterArcAdvances,
    summary_in_scope: impl Fn(i32, i32) -> bool,
    milestone_in_scope: impl Fn(&StoredStoryPlacement) -> bool,
) -> BTreeSet<(i32, i32)> {
    let mut chapters = advances
        .get(&arc.id)
        .into_iter()
        .flatten()
        .copied()
        .filter(|&(book, chapter)| summary_in_scope(book, chapter))
        .collect::<BTreeSet<_>>();
    chapters.extend(
        arc.milestones
            .iter()
            .filter_map(|milestone| milestone.reached_at.as_ref())
            .filter(|placement| valid_reached_placement(placement) && milestone_in_scope(placement))
            .map(|placement| (placement.book_number, placement.chapter_number)),
    );
    chapters
}

fn valid_reached_placement(placement: &StoredStoryPlacement) -> bool {
    placement.book_number > 0
        && placement.chapter_number > 0
        && placement
            .scene_order
            .is_none_or(|scene_order| scene_order > 0)
}

pub(crate) fn next_pending_arc_milestone(
    arc: &CharacterArc,
    reached_in_scope: impl Fn(&StoredStoryPlacement) -> bool,
) -> Option<String> {
    arc.milestones
        .iter()
        .find(|milestone| {
            !milestone.reached_at.as_ref().is_some_and(|placement| {
                valid_reached_placement(placement) && reached_in_scope(placement)
            })
        })
        .map(|milestone| milestone.label.clone())
}

pub(crate) fn evidenced_pacing_tracker(
    tracker: &PacingTracker,
    book_number: i32,
    evidenced_chapters: usize,
) -> PacingTracker {
    let mut projected = tracker.clone();
    let realized = evidenced_chapters as f64 * tracker.max_progress_per_chapter.unwrap_or(0.1);
    projected.current_progress = realized.min(1.5);
    projected.budget_remaining = tracker
        .per_book_budget
        .get(&book_number.to_string())
        .map_or(1.0, |budget| {
            let remaining = budget - realized;
            if remaining.abs() <= f64::EPSILON * budget.abs().max(realized.abs()) {
                0.0
            } else {
                remaining
            }
        });
    projected.status = if projected.budget_remaining < 0.0 {
        "ahead"
    } else {
        "on_track"
    }
    .into();
    projected
}

/// Format the saved tracker projection for callers without a story cursor.
pub fn pacing_directives_for_characters(
    arcs: &[CharacterArc],
    trackers: &[PacingTracker],
    character_ids: &[String],
) -> Vec<PacingDirectiveSummary> {
    collect_pacing_directives(arcs, trackers, character_ids, |arc, tracker| {
        pacing_directive_summary(arc, tracker, next_pending_arc_milestone(arc, |_| true))
    })
}

pub(crate) fn pacing_directives_for_scene_characters(
    arcs: &[CharacterArc],
    trackers: &[PacingTracker],
    advances: &ChapterArcAdvances,
    character_ids: &[String],
    cursor: (i32, i32, i32),
) -> Vec<PacingDirectiveSummary> {
    // A chapter-only milestone is available after its whole chapter. A
    // scene-level milestone is available to scenes that follow it.
    let reached_before_cursor = |placement: &StoredStoryPlacement| {
        (
            placement.book_number,
            placement.chapter_number,
            placement.scene_order.unwrap_or(i32::MAX),
        ) < cursor
    };
    collect_pacing_directives(arcs, trackers, character_ids, |arc, tracker| {
        let chapters = evidenced_arc_chapters(
            arc,
            advances,
            |book, chapter| book == cursor.0 && chapter < cursor.1,
            |placement| placement.book_number == cursor.0 && reached_before_cursor(placement),
        );
        let tracker = evidenced_pacing_tracker(tracker, cursor.0, chapters.len());
        pacing_directive_summary(
            arc,
            &tracker,
            next_pending_arc_milestone(arc, reached_before_cursor),
        )
    })
}

fn collect_pacing_directives(
    arcs: &[CharacterArc],
    trackers: &[PacingTracker],
    character_ids: &[String],
    directive: impl Fn(&CharacterArc, &PacingTracker) -> PacingDirectiveSummary,
) -> Vec<PacingDirectiveSummary> {
    let tracker_by_arc = trackers
        .iter()
        .map(|tracker| (tracker.character_arc_id.as_str(), tracker))
        .collect::<BTreeMap<_, _>>();
    arcs.iter()
        .filter(|arc| arc.archived_at.is_none() && character_ids.contains(&arc.character_id))
        .filter_map(|arc| {
            let tracker = tracker_by_arc.get(arc.id.as_str())?;
            Some(directive(arc, tracker))
        })
        .collect()
}

fn pacing_directive_summary(
    arc: &CharacterArc,
    tracker: &PacingTracker,
    next_milestone: Option<String>,
) -> PacingDirectiveSummary {
    PacingDirectiveSummary {
        character_arc_id: arc.id.clone(),
        tracker_id: tracker.id.clone(),
        character_id: arc.character_id.clone(),
        status: tracker.status.clone(),
        current_progress: tracker.current_progress,
        budget_remaining: tracker.budget_remaining,
        velocity: tracker.velocity.clone(),
        next_milestone,
        warnings: tracker.warnings.clone(),
    }
}

/// How urgently an open narrative promise needs attention at a given story
/// position. Ordered least-to-most pressing. `Resolved` is returned for
/// promises that are already paid off or abandoned and must never be flagged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PromiseUrgency {
    Resolved,
    Watch,
    Soon,
    Due,
    Overdue,
}

impl PromiseUrgency {
    pub fn as_str(self) -> &'static str {
        match self {
            PromiseUrgency::Resolved => "resolved",
            PromiseUrgency::Watch => "watch",
            PromiseUrgency::Soon => "soon",
            PromiseUrgency::Due => "due",
            PromiseUrgency::Overdue => "overdue",
        }
    }

    /// Least-to-most-pressing ordinal. Used to sort open threads so the most
    /// pressing promises surface first in the persisted digest.
    pub fn rank(self) -> u8 {
        match self {
            PromiseUrgency::Resolved => 0,
            PromiseUrgency::Watch => 1,
            PromiseUrgency::Soon => 2,
            PromiseUrgency::Due => 3,
            PromiseUrgency::Overdue => 4,
        }
    }
}

/// Verdict produced by [`promise_timing_verdict`]: the single source of truth
/// for promise timing, shared by the scene-context "promises due" summary and
/// the `narrative_promise_tracking` consistency check so the two surfaces never
/// disagree about the same promise.
#[derive(Debug, Clone, Copy)]
pub struct PromiseTimingVerdict {
    pub urgency: PromiseUrgency,
    /// Whole in-world chapters elapsed since the promise was planted.
    pub chapters_since_plant: i64,
    /// Whole chapters past the declared `planned_payoff` (0 unless overdue).
    pub overdue_by_chapters: i64,
}

/// Chapters of look-ahead within which an unpaid promise whose `planned_payoff`
/// is approaching is flagged "soon".
pub const PROMISE_DUE_SOON_CHAPTERS: i64 = 3;
/// Chapters past a declared payoff before "due" escalates to "overdue".
pub const PROMISE_OVERDUE_ESCALATE_CHAPTERS: i64 = 2;
/// Fallback aging thresholds (whole chapters) for promises with NO declared
/// `planned_payoff`. Chapter-scaled so deliberately long arcs are not flagged
/// after a handful of scenes; `reinforced` promises get more slack than freshly
/// `planted` ones, preserving the previous intent without the unit bug.
pub const PROMISE_PLANTED_SOON_CHAPTERS: i64 = 8;
pub const PROMISE_PLANTED_OVERDUE_CHAPTERS: i64 = 14;
pub const PROMISE_REINFORCED_SOON_CHAPTERS: i64 = 12;
pub const PROMISE_REINFORCED_OVERDUE_CHAPTERS: i64 = 20;

/// Compute the timing verdict for `promise` at `current_index` (a [`story_index`]
/// value). Honors the author's declared `planned_payoff` when present and falls
/// back to chapter-scaled aging otherwise. Resolved/abandoned promises always
/// return [`PromiseUrgency::Resolved`].
pub fn promise_timing_verdict(
    promise: &NarrativePromise,
    current_index: i64,
) -> PromiseTimingVerdict {
    let planted_index = story_index_from_placement(&promise.planted_at);
    let chapters_since_plant = (current_index - planted_index).max(0) / SCENE_RADIX;

    if promise_status_is_closed(&promise.status) {
        return PromiseTimingVerdict {
            urgency: PromiseUrgency::Resolved,
            chapters_since_plant,
            overdue_by_chapters: 0,
        };
    }

    if let Some(payoff) = promise.planned_payoff.as_ref() {
        let payoff_index = story_index_from_placement(payoff);
        if current_index >= payoff_index {
            let overdue_by_chapters = (current_index - payoff_index) / SCENE_RADIX;
            let urgency = if overdue_by_chapters >= PROMISE_OVERDUE_ESCALATE_CHAPTERS {
                PromiseUrgency::Overdue
            } else {
                PromiseUrgency::Due
            };
            return PromiseTimingVerdict {
                urgency,
                chapters_since_plant,
                overdue_by_chapters,
            };
        }
        let chapters_until_payoff = (payoff_index - current_index) / SCENE_RADIX;
        let urgency = if chapters_until_payoff <= PROMISE_DUE_SOON_CHAPTERS {
            PromiseUrgency::Soon
        } else {
            PromiseUrgency::Watch
        };
        return PromiseTimingVerdict {
            urgency,
            chapters_since_plant,
            overdue_by_chapters: 0,
        };
    }

    let (soon, overdue) = if promise.status == "reinforced" {
        (
            PROMISE_REINFORCED_SOON_CHAPTERS,
            PROMISE_REINFORCED_OVERDUE_CHAPTERS,
        )
    } else {
        (
            PROMISE_PLANTED_SOON_CHAPTERS,
            PROMISE_PLANTED_OVERDUE_CHAPTERS,
        )
    };
    let urgency = if chapters_since_plant >= overdue {
        PromiseUrgency::Overdue
    } else if chapters_since_plant >= soon {
        PromiseUrgency::Soon
    } else {
        PromiseUrgency::Watch
    };
    PromiseTimingVerdict {
        urgency,
        chapters_since_plant,
        overdue_by_chapters: 0,
    }
}

pub fn narrative_promise_due_summary(
    promise: &NarrativePromise,
    book_number: i32,
    chapter_number: i32,
    scene_order: i32,
) -> NarrativePromiseDueSummary {
    let current_index = story_index(book_number, chapter_number, scene_order);
    let verdict = promise_timing_verdict(promise, current_index);

    let mut notes = promise.notes.clone();
    match verdict.urgency {
        PromiseUrgency::Overdue => notes.push(format!(
            "Promise is {} chapter(s) past its planned payoff and risks narrative drag.",
            verdict.overdue_by_chapters
        )),
        PromiseUrgency::Due => {
            notes.push("Planned payoff point has arrived or passed.".to_string())
        }
        _ => {}
    }

    NarrativePromiseDueSummary {
        narrative_promise_id: promise.id.clone(),
        promise_type: promise.promise_type.clone(),
        description: promise.description.clone(),
        status: promise.status.clone(),
        planted_at: promise.planted_at.clone().into_core(),
        planned_payoff: promise
            .planned_payoff
            .clone()
            .map(|placement| placement.into_core()),
        urgency: verdict.urgency.as_str().to_string(),
        chapters_since_plant: verdict.chapters_since_plant as i32,
        notes,
    }
}

pub fn agency_check_from_scene_history(
    scenes: &[Scene],
    characters: &[CharacterStateSummary],
    book_number: i32,
    chapter_number: i32,
    scene_order: i32,
) -> AgencyCheckSummary {
    let protagonist = characters
        .iter()
        .find(|character| character.role.to_ascii_lowercase().contains("protagonist"))
        .or_else(|| characters.first());

    let Some(protagonist) = protagonist else {
        return empty_agency_check_summary();
    };

    let protagonist_name = normalize_relevance_text(&protagonist.name);
    let current_position = (book_number, chapter_number, scene_order);
    let mut scenes_since_active_choice = 0usize;

    for scene in scenes.iter().rev() {
        if (scene.book_number, scene.chapter_number, scene.scene_order) >= current_position {
            continue;
        }

        if scene_shows_active_choice(scene, &protagonist_name) {
            break;
        }

        scenes_since_active_choice += 1;
    }

    let needs_active_choice = scenes_since_active_choice >= 3;
    let warning = needs_active_choice.then(|| {
        format!(
            "A keyword scan of the last {scenes_since_active_choice} scenes found no overt choice \
             cues for {}. It can miss quiet or unspoken choices. If it fits the planned turn, \
             would clarifying a choice, refusal, or consequence help the reader? Let a planned \
             pause stand.",
            protagonist.name
        )
    });

    AgencyCheckSummary {
        protagonist_character_id: Some(protagonist.character_id.clone()),
        scenes_since_active_choice,
        needs_active_choice,
        warning,
    }
}

fn scene_shows_active_choice(scene: &Scene, protagonist_name: &str) -> bool {
    let summary = normalize_relevance_text(&scene.summary);
    let prose = normalize_relevance_text(&scene.full_text);
    let mentions_protagonist = protagonist_name.is_empty()
        || summary.contains(protagonist_name)
        || prose.contains(protagonist_name);

    if !mentions_protagonist {
        return false;
    }

    let active_verbs = [
        "decides",
        "decided",
        "chooses",
        "chose",
        "commits",
        "committed",
        "resolves",
        "resolved",
        "determines",
        "determined",
        "elects",
        "elected",
        "refuses",
        "refused",
        "rejects",
        "rejected",
        "declines",
        "declined",
        "denies",
        "denied",
        "demands",
        "demanded",
        "insists",
        "insisted",
        "orders",
        "ordered",
        "commands",
        "commanded",
        "declares",
        "declared",
        "announces",
        "announced",
        "confronts",
        "confronted",
        "challenges",
        "challenged",
        "attacks",
        "attacked",
        "defies",
        "defied",
        "resists",
        "resisted",
        "volunteers",
        "volunteered",
        "initiates",
        "initiated",
        "proposes",
        "proposed",
        "offers",
        "offered",
        "sacrifices",
        "sacrificed",
        "risks",
        "risked",
        "gambles",
        "gambled",
        "surrenders",
        "surrendered",
        "abandons",
        "abandoned",
        "leaves",
        "left",
        "departs",
        "departed",
        "retreats",
        "retreated",
        "flees",
        "fled",
        "pursues",
        "pursued",
        "charges",
        "charged",
        "admits",
        "admitted",
        "confesses",
        "confessed",
        "reveals",
        "revealed",
        "takes",
        "took",
        "seizes",
        "seized",
        "claims",
        "claimed",
        "grabs",
        "grabbed",
        "accepts",
        "accepted",
        "asks",
        "asked",
        "persuades",
        "persuaded",
        "convinces",
        "convinced",
        "bargains",
        "bargained",
        "negotiates",
        "negotiated",
        "vows",
        "vowed",
        "swears",
        "swore",
        "promises",
        "promised",
        "bets",
        "bet",
        "dares",
        "dared",
        "pleads",
        "pleaded",
        "forgives",
        "forgave",
        "betrays",
        "betrayed",
        "lies",
        "lied",
        "steals",
        "stole",
        "destroys",
        "destroyed",
        "breaks",
        "broke",
        "fights",
        "fought",
        "kills",
        "killed",
        "saves",
        "saved",
    ];
    let active_phrases = [
        "turns down",
        "turned down",
        "gives up",
        "gave up",
        "gives in",
        "gave in",
        "lets go",
        "let go",
        "passes on",
        "passed on",
        "passes over",
        "passed over",
        "backs down",
        "backed down",
        "stands firm",
        "stood firm",
        "stands up",
        "stood up",
        "steps forward",
        "stepped forward",
        "steps in",
        "stepped in",
        "walks away",
        "walked away",
        "holds back",
        "held back",
        "puts down",
        "put down",
        "takes charge",
        "took charge",
        "makes a choice",
        "made a choice",
        "makes a decision",
        "made a decision",
        "makes up",
        "made up",
        "cuts off",
        "cut off",
        "calls out",
        "called out",
        "owns up",
        "owned up",
        "draws a line",
        "drew a line",
        "takes a stand",
        "took a stand",
        "throws away",
        "threw away",
        "signs away",
        "signed away",
        "hands over",
        "handed over",
        "lays down",
        "laid down",
    ];
    let passive_markers = [
        "is dragged",
        "is forced",
        "is carried",
        "is compelled",
        "is pushed",
        "is pulled",
    ];

    let has_active_verb = active_verbs
        .iter()
        .any(|marker| summary.contains(marker) || prose.contains(marker));
    let has_active_phrase = active_phrases
        .iter()
        .any(|phrase| summary.contains(phrase) || prose.contains(phrase));
    let has_passive = passive_markers
        .iter()
        .any(|marker| summary.contains(marker) || prose.contains(marker));

    (has_active_verb || has_active_phrase) && !has_passive
}

// -----------------------------------------------------------------------------
// Semantic-search query builder + canonical-fact projections.
// -----------------------------------------------------------------------------

pub fn build_context_search_query(
    characters: &[CharacterStateSummary],
    location: &Location,
    world_rules: &[WorldRule],
    book_number: i32,
    chapter_number: i32,
) -> String {
    let character_terms = characters
        .iter()
        .flat_map(|character| {
            character
                .goals
                .iter()
                .chain(character.status.iter())
                .chain(std::iter::once(&character.role))
                .cloned()
        })
        .collect::<Vec<_>>()
        .join(" ");

    let rule_terms = world_rules
        .iter()
        .take(3)
        .map(|rule| format!("{} {}", rule.rule_name, rule.rule_type))
        .collect::<Vec<_>>()
        .join(" ");

    format!(
        "book {} chapter {} {} {} {} {}",
        book_number,
        chapter_number,
        location.name,
        location.kind,
        location.summary,
        [character_terms, rule_terms].join(" ")
    )
}

/// Project a SQLite [`CanonicalFact`] into the `HardConstraint` row consumed
/// by the scene-context / chapter-briefing bundles.
pub fn canonical_fact_hard_constraint(fact: &CanonicalFact) -> HardConstraint {
    HardConstraint {
        id: fact.predicate.clone(),
        statement: canonical_fact_value_display(fact),
    }
}

/// Project a SQLite [`CanonicalFact`] into the public [`CanonicalFactReadModel`].
/// The SQLite record stores `value_number` as `Option<f64>` (the SurrealDB
/// version stored a `serde_json::Number`), so the mapping is mechanical.
pub fn canonical_fact_read_model(fact: &CanonicalFact) -> CanonicalFactReadModel {
    CanonicalFactReadModel {
        canonical_fact_id: fact.id.clone(),
        subject_table: fact.subject_table.clone(),
        subject_id: fact.subject_id.clone(),
        predicate: fact.predicate.clone(),
        value_kind: fact.value_kind.clone(),
        value_text: fact.value_text.clone(),
        value_number: fact.value_number,
        value_unit: fact.unit.clone(),
        value_json: fact.value_json.clone(),
        aliases: fact.aliases.clone(),
        scope: fact.scope.clone(),
        valid_from: fact.valid_from.as_ref().map(|sp| sp.clone().into_core()),
        valid_until: fact.valid_until.as_ref().map(|sp| sp.clone().into_core()),
    }
}

pub fn canonical_fact_value_display(fact: &CanonicalFact) -> String {
    if let Some(value_text) = fact.value_text.as_ref().filter(|value| !value.is_empty()) {
        return value_text.clone();
    }
    if let Some(value_number) = fact.value_number {
        let rendered_number = canonical_fact_float_string(value_number);
        if let Some(unit) = fact.unit.as_ref().filter(|unit| !unit.is_empty()) {
            return format!("{rendered_number} {unit}");
        }
        return rendered_number;
    }
    if let Some(value_json) = fact.value_json.as_ref() {
        return value_json.to_string();
    }
    String::new()
}

pub fn is_hard_constraint_budget_error(error: &anyhow::Error) -> bool {
    let message = error.to_string();
    message.contains("budget_tokens") && message.contains("hard constraints")
}

// -----------------------------------------------------------------------------
// Chapter-briefing recent summary slice.
// -----------------------------------------------------------------------------

pub fn recent_chapter_summaries_for_briefing(
    summaries: Vec<ChapterSummary>,
    book_number: i32,
    chapter_number: i32,
    limit: usize,
) -> Vec<ChapterSummary> {
    if limit == 0 {
        return Vec::new();
    }

    let target_index = chapter_story_index(book_number, chapter_number);
    let mut summaries = summaries
        .into_iter()
        .filter(|summary| {
            chapter_story_index(summary.book_number, summary.chapter_number) < target_index
        })
        .collect::<Vec<_>>();
    summaries.sort_by_key(|summary| {
        std::cmp::Reverse(chapter_story_index(
            summary.book_number,
            summary.chapter_number,
        ))
    });
    summaries.truncate(limit);
    summaries
}

// -----------------------------------------------------------------------------
// ContextBundle integration: a generic `Section` impl plus the per-aggregator
// build/apply helpers. Ported from services/mod.rs:19266..20570 in 705b835^.
// -----------------------------------------------------------------------------

use serde_json::{Value as JsonValue, json};
use spindle_core::context_bundle::{ContextBundle, Section, SectionKind};

pub struct SceneContextBundleSection {
    id: &'static str,
    kind: SectionKind,
    markdown: String,
    json: JsonValue,
}

impl SceneContextBundleSection {
    pub fn new(id: &'static str, kind: SectionKind, markdown: String, json: JsonValue) -> Self {
        Self {
            id,
            kind,
            markdown,
            json,
        }
    }
}

impl Section for SceneContextBundleSection {
    fn kind(&self) -> SectionKind {
        self.kind
    }

    fn id(&self) -> &str {
        self.id
    }

    fn is_empty(&self) -> bool {
        self.markdown.is_empty()
            && match &self.json {
                JsonValue::Null => true,
                JsonValue::Array(items) => items.is_empty(),
                JsonValue::Object(map) => map.is_empty(),
                _ => false,
            }
    }

    fn token_estimate(&self, format: ContextFormat) -> usize {
        match format {
            ContextFormat::Markdown => self.markdown.chars().count() / 4,
            ContextFormat::Json => self.json.to_string().chars().count() / 4,
        }
    }

    fn to_markdown(&self) -> String {
        self.markdown.clone()
    }

    fn to_json_value(&self) -> JsonValue {
        self.json.clone()
    }

    fn clear_content(&mut self) {
        self.markdown.clear();
        self.json = match self.json {
            JsonValue::Array(_) => JsonValue::Array(Vec::new()),
            JsonValue::Object(_) => JsonValue::Object(serde_json::Map::new()),
            _ => JsonValue::Null,
        };
    }
}

// -----------------------------------------------------------------------------
// Scene-context bundle assembly + budget enforcement.
// -----------------------------------------------------------------------------

pub fn build_scene_context_bundle(
    format: ContextFormat,
    budget_tokens: usize,
    hard_constraints: &[HardConstraint],
    subjects: &[SnapshotSubject],
    novel: &SceneContextNovelLayer,
    scene: &SceneContextSceneLayer,
) -> ContextBundle {
    let mut bundle = ContextBundle::new(format).with_budget(budget_tokens);
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "hard_constraints",
        SectionKind::HardConstraint,
        format_scene_context_hard_constraints_markdown(hard_constraints)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "hard_constraints": hard_constraints }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "subjects",
        SectionKind::Supplementary(120),
        scene_context_subjects_markdown(subjects)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "subjects": subjects } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "reader_contract",
        SectionKind::Supplementary(200),
        format_scene_context_reader_contract_markdown(&novel.reader_contract)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "reader_contract": novel.reader_contract } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "location",
        SectionKind::Supplementary(180),
        format_scene_context_location_markdown(&scene.location)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "scene": { "location": scene.location } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "world_state",
        SectionKind::Supplementary(170),
        format_scene_context_world_state_markdown(&scene.world_state)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "scene": { "world_state": scene.world_state } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "characters",
        SectionKind::Supplementary(160),
        format_scene_context_characters_markdown(&scene.characters)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "scene": { "characters": scene.characters } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "relationships",
        SectionKind::Supplementary(150),
        format_scene_context_relationships_markdown(&scene.relationships)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "scene": { "relationships": scene.relationships } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "agency_check",
        SectionKind::Supplementary(140),
        [
            format_scene_context_agency_warning_markdown(&scene.agency_check),
            format_scene_context_agency_check_markdown(&scene.agency_check),
        ]
        .join("\n")
        .trim_start_matches('\n')
        .to_string(),
        json!({ "scene": { "agency_check": scene.agency_check } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "system_overlays",
        SectionKind::Supplementary(6),
        format_scene_context_system_overlays_markdown(&novel.system_overlays)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "system_overlays": novel.system_overlays } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "narrative_promises_due",
        SectionKind::Supplementary(5),
        format_scene_context_promises_markdown(&novel.narrative_promises_due)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "narrative_promises_due": novel.narrative_promises_due } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "active_threads",
        SectionKind::Supplementary(7),
        format_scene_context_active_threads_markdown(&novel.active_threads)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "active_threads": novel.active_threads } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "previous_scene_tail",
        SectionKind::Supplementary(8),
        format_scene_context_previous_scene_tail_markdown(novel.previous_scene_tail.as_ref())
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "previous_scene_tail": novel.previous_scene_tail } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "recent_chapter_prose",
        SectionKind::Supplementary(8),
        format_scene_context_recent_chapter_prose_markdown(&novel.recent_chapter_prose)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "recent_chapter_prose": novel.recent_chapter_prose } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "pacing_directives",
        SectionKind::Supplementary(4),
        format_scene_context_pacing_markdown(
            &novel.pacing_directives,
            novel.realized_intensity_trend.as_deref(),
        )
        .trim_start_matches('\n')
        .to_string(),
        json!({
            "novel": {
                "pacing_directives": novel.pacing_directives,
                "realized_intensity_trend": novel.realized_intensity_trend,
            }
        }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "future_knowledge_briefing",
        SectionKind::Supplementary(3),
        format_scene_context_future_knowledge_markdown(&novel.future_knowledge_briefing)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "future_knowledge_briefing": novel.future_knowledge_briefing } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "economy_briefing",
        SectionKind::Supplementary(2),
        format_scene_context_economy_markdown(&novel.economy_briefing)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "economy_briefing": novel.economy_briefing } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "timeline_briefing",
        SectionKind::Supplementary(2),
        format_scene_context_timeline_markdown(&novel.timeline_briefing)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "timeline_briefing": novel.timeline_briefing } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "knowledge_briefing",
        SectionKind::Supplementary(1),
        format_scene_context_knowledge_markdown(&novel.knowledge_briefing)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "knowledge_briefing": novel.knowledge_briefing } }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "semantic_references",
        SectionKind::Supplementary(0),
        format_scene_context_semantic_references_markdown(&novel.semantic_references)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "novel": { "semantic_references": novel.semantic_references } }),
    )));
    bundle
}

pub fn apply_scene_context_bundle_trims(
    truncated_section_ids: &[String],
    novel: &mut SceneContextNovelLayer,
    scene: &mut SceneContextSceneLayer,
) {
    for section_id in truncated_section_ids {
        match section_id.as_str() {
            "subjects" => novel.subjects.clear(),
            "reader_contract" => novel.reader_contract = empty_reader_contract(),
            "system_overlays" => novel.system_overlays.clear(),
            "timeline_briefing" => novel.timeline_briefing.clear(),
            "economy_briefing" => novel.economy_briefing.clear(),
            "future_knowledge_briefing" => novel.future_knowledge_briefing.clear(),
            "pacing_directives" => {
                novel.pacing_directives.clear();
                novel.realized_intensity_trend = None;
            }
            "narrative_promises_due" => novel.narrative_promises_due.clear(),
            "active_threads" => novel.active_threads.clear(),
            "previous_scene_tail" => novel.previous_scene_tail = None,
            "recent_chapter_prose" => novel.recent_chapter_prose.clear(),
            "knowledge_briefing" => novel.knowledge_briefing.clear(),
            "semantic_references" => novel.semantic_references.clear(),
            "location" => scene.location = empty_location_summary(),
            "world_state" => scene.world_state = empty_world_state_summary(),
            "characters" => scene.characters.clear(),
            "relationships" => scene.relationships.clear(),
            "agency_check" => scene.agency_check = empty_agency_check_summary(),
            _ => {}
        }
    }
}

pub fn truncate_markdown_at_line_boundary(markdown: &str, budget_tokens: usize) -> String {
    let max_chars = budget_tokens.saturating_mul(4);
    if markdown.chars().count() <= max_chars {
        return markdown.to_string();
    }

    let mut truncated = String::new();
    for line in markdown.lines() {
        let additional = if truncated.is_empty() {
            line.chars().count()
        } else {
            line.chars().count() + 1
        };
        if truncated.chars().count() + additional > max_chars {
            break;
        }
        if !truncated.is_empty() {
            truncated.push('\n');
        }
        truncated.push_str(line);
    }

    if truncated.is_empty() {
        markdown.chars().take(max_chars).collect()
    } else {
        truncated
    }
}

pub fn estimate_scene_context_tokens(
    format: ContextFormat,
    hard_constraints: &[HardConstraint],
    novel: &SceneContextNovelLayer,
    scene: &SceneContextSceneLayer,
) -> usize {
    estimate_scene_context_tokens_with_packet(format, hard_constraints, novel, scene, "")
}

pub(crate) fn estimate_scene_context_tokens_with_packet(
    format: ContextFormat,
    hard_constraints: &[HardConstraint],
    novel: &SceneContextNovelLayer,
    scene: &SceneContextSceneLayer,
    packet_markdown: &str,
) -> usize {
    match format {
        ContextFormat::Json => estimate_json_tokens(&json!({
            "hard_constraints": hard_constraints,
            "novel": novel,
            "scene": scene,
        }))
        .saturating_add(estimate_text_tokens(packet_markdown)),
        ContextFormat::Markdown => {
            estimate_text_tokens(&format_scene_context_markdown_with_rendered_packet(
                None,
                hard_constraints,
                novel,
                scene,
                packet_markdown,
            ))
        }
    }
}

pub(crate) struct VoiceSampleFit {
    pub kept: Vec<VoiceSample>,
    pub estimated_tokens: usize,
    pub omitted: usize,
}

/// Keep the highest-priority complete excerpts and charge their rendered cost.
/// `measure` can include an existing narrative context in the estimate.
pub(crate) fn fit_voice_samples(
    mut samples: Vec<VoiceSample>,
    budget: usize,
    measure: impl Fn(&[VoiceSample]) -> usize,
) -> VoiceSampleFit {
    let total = samples.len();
    loop {
        let estimated_tokens = measure(&samples);
        if estimated_tokens <= budget || samples.is_empty() {
            return VoiceSampleFit {
                omitted: total - samples.len(),
                kept: samples,
                estimated_tokens,
            };
        }
        samples.pop();
    }
}

pub fn non_truncatable_prefix_tokens_scene_context(
    format: ContextFormat,
    hard_constraints: &[HardConstraint],
) -> usize {
    match format {
        ContextFormat::Json => {
            estimate_json_tokens(&serde_json::to_value(hard_constraints).unwrap_or_default())
        }
        ContextFormat::Markdown => {
            let mut prefix = "# Scene context\n\n## Hard constraints\n".to_string();
            if hard_constraints.is_empty() {
                prefix.push_str("- None.\n");
            } else {
                for constraint in hard_constraints {
                    prefix.push_str(&format!(
                        "- **{}**: {}\n",
                        constraint.id, constraint.statement
                    ));
                }
            }
            estimate_text_tokens(&prefix)
        }
    }
}

// -----------------------------------------------------------------------------
// Chapter-briefing bundle assembly + budget enforcement.
// -----------------------------------------------------------------------------

#[allow(clippy::too_many_arguments)]
pub fn build_chapter_briefing_bundle(
    format: ContextFormat,
    budget_tokens: usize,
    book_number: i32,
    chapter_number: i32,
    scene_order: Option<i32>,
    hard_constraints: &[HardConstraint],
    canonical_facts: &[CanonicalFactReadModel],
    continuity_sheets: &[SnapshotSubject],
    recent_chapter_summaries: &[ChapterSummaryBriefing],
    chapter_outline: Option<&ChapterOutline>,
    book_outline: Option<&BookOutline>,
    chapter_plan: Option<&ChapterPlanBriefing>,
    active_threads: &[ActiveThreadSummary],
    scene_context: Option<&SceneContextOutput>,
    scene_seed: &ChapterBriefingSceneSeed,
) -> ContextBundle {
    let mut bundle = ContextBundle::new(format).with_budget(budget_tokens);
    let heading = match scene_order {
        Some(scene_order) => {
            format!(
                "Target scene: Book {book_number}, Chapter {chapter_number}, Scene {scene_order}"
            )
        }
        None => format!("Target chapter: Book {book_number}, Chapter {chapter_number}"),
    };
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "heading",
        SectionKind::HardConstraint,
        format!("# Chapter Briefing\n\n{heading}"),
        json!({ "briefing_markdown": format!("# Chapter Briefing\n\n{heading}") }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "hard_constraints",
        SectionKind::HardConstraint,
        format_chapter_briefing_hard_constraints_markdown(hard_constraints)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "hard_constraints": hard_constraints }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "canonical_facts",
        SectionKind::Supplementary(40),
        format_chapter_briefing_canonical_facts_markdown(canonical_facts)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "canonical_facts": canonical_facts }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "continuity_sheets",
        SectionKind::Supplementary(210),
        format_chapter_briefing_continuity_sheets_markdown(continuity_sheets)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "continuity_sheets": continuity_sheets }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "chapter_outline",
        SectionKind::Supplementary(200),
        chapter_outline
            .map(format_chapter_outline_markdown)
            .unwrap_or_default()
            .trim_start_matches('\n')
            .to_string(),
        json!({ "chapter_outline": chapter_outline }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "chapter_plan",
        SectionKind::Supplementary(175),
        chapter_plan
            .map(format_current_chapter_plan_markdown)
            .unwrap_or_default()
            .trim_start_matches('\n')
            .to_string(),
        json!({ "chapter_plan": chapter_plan }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "active_threads",
        SectionKind::Supplementary(170),
        format_chapter_briefing_active_threads_markdown(active_threads)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "active_threads": active_threads }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "book_outline",
        SectionKind::Supplementary(100),
        book_outline
            .map(format_book_outline_markdown)
            .unwrap_or_default()
            .trim_start_matches('\n')
            .to_string(),
        json!({ "book_outline": book_outline }),
    )));
    // Priority 190 (defect item 9): the story-so-far is core drafting
    // continuity — it must outlive the whole-book outline, active threads, and
    // the chapter plan under budget pressure. At its old priority (50) it was
    // trimmed nearly first and the re-rendered briefing then claimed no
    // summaries were recorded.
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "recent_chapter_summaries",
        SectionKind::Supplementary(190),
        format_recent_chapter_summaries_markdown(recent_chapter_summaries)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "recent_chapter_summaries": recent_chapter_summaries }),
    )));
    bundle.push_section(Box::new(SceneContextBundleSection::new(
        "scene_context",
        SectionKind::Supplementary(25),
        format_chapter_briefing_scene_context_markdown(scene_context, scene_seed)
            .trim_start_matches('\n')
            .to_string(),
        json!({ "scene_context": scene_context, "scene_seed": scene_seed }),
    )));
    bundle
}

#[allow(clippy::too_many_arguments)]
pub fn apply_chapter_briefing_bundle_trims(
    truncated_section_ids: &[String],
    canonical_facts: &mut Vec<CanonicalFactReadModel>,
    continuity_sheets: &mut Vec<SnapshotSubject>,
    recent_chapter_summaries: &mut Vec<ChapterSummaryBriefing>,
    chapter_outline: &mut Option<ChapterOutline>,
    book_outline: &mut Option<BookOutline>,
    chapter_plan: &mut Option<ChapterPlanBriefing>,
    active_threads: &mut Vec<ActiveThreadSummary>,
    scene_context: &mut Option<SceneContextOutput>,
) {
    for section_id in truncated_section_ids {
        match section_id.as_str() {
            "canonical_facts" => canonical_facts.clear(),
            "continuity_sheets" => continuity_sheets.clear(),
            // Keep the single most recent summary (the list arrives newest
            // first): clearing everything made the briefing claim "None
            // recorded before this chapter" while summaries existed but were
            // trimmed for budget (defect item 9). The final line-boundary
            // truncation still bounds the total.
            "recent_chapter_summaries" => recent_chapter_summaries.truncate(1),
            "chapter_outline" => *chapter_outline = None,
            "book_outline" => *book_outline = None,
            "chapter_plan" => *chapter_plan = None,
            "active_threads" => active_threads.clear(),
            "scene_context" => *scene_context = None,
            _ => {}
        }
    }
}

fn compact_chapter_briefing_constraint_statement(statement: &str, max_chars: usize) -> String {
    if max_chars == 0 {
        return String::new();
    }

    let normalized = statement.split_whitespace().collect::<Vec<_>>().join(" ");
    if normalized.chars().count() <= max_chars {
        return normalized;
    }

    truncate_at_chars(&normalized, max_chars)
}

/// Char-boundary-safe truncation to at most `max_chars` characters, appending
/// an ellipsis when the input is longer. The cut always lands on a char
/// boundary so multibyte text is never split. Shared by scene-context
/// compaction and the consistency-check message builders.
pub fn truncate_at_chars(text: &str, max_chars: usize) -> String {
    let total = text.chars().count();
    if total <= max_chars {
        return text.trim().to_string();
    }
    let end_byte = text
        .char_indices()
        .nth(max_chars)
        .map(|(idx, _)| idx)
        .unwrap_or(text.len());
    format!("{}...", text[..end_byte].trim())
}

pub fn fit_chapter_briefing_hard_constraints(
    format: ContextFormat,
    budget_tokens: usize,
    book_number: i32,
    chapter_number: i32,
    scene_order: Option<i32>,
    hard_constraints: &[HardConstraint],
) -> anyhow::Result<(Vec<HardConstraint>, bool)> {
    let compaction_note = |statement: &str| HardConstraint {
        id: "briefing_constraints_compacted".to_string(),
        statement: statement.to_string(),
    };
    let estimated = non_truncatable_prefix_tokens_chapter_briefing(
        format,
        hard_constraints,
        book_number,
        chapter_number,
        scene_order,
    );
    if estimated <= budget_tokens {
        return Ok((hard_constraints.to_vec(), false));
    }

    for max_chars in [160, 72, 0] {
        let compacted = hard_constraints
            .iter()
            .map(|constraint| HardConstraint {
                id: constraint.id.clone(),
                statement: compact_chapter_briefing_constraint_statement(
                    &constraint.statement,
                    max_chars,
                ),
            })
            .collect::<Vec<_>>();
        let compacted_fits = non_truncatable_prefix_tokens_chapter_briefing(
            format,
            &compacted,
            book_number,
            chapter_number,
            scene_order,
        ) <= budget_tokens;
        if !compacted_fits {
            continue;
        }

        let note_statement = if max_chars == 0 {
            "Constraint statements omitted; increase budget_tokens for full details."
        } else {
            "Constraint statements compacted; increase budget_tokens for full details."
        };
        let mut compacted_with_note = compacted.clone();
        compacted_with_note.push(compaction_note(note_statement));
        if non_truncatable_prefix_tokens_chapter_briefing(
            format,
            &compacted_with_note,
            book_number,
            chapter_number,
            scene_order,
        ) <= budget_tokens
        {
            return Ok((compacted_with_note, true));
        }
        return Ok((compacted, true));
    }

    let overflow_note = |omitted: usize| {
        compaction_note(&format!(
            "{omitted} more constraints omitted; increase budget_tokens for the full list."
        ))
    };
    let note_only = vec![overflow_note(hard_constraints.len())];
    if non_truncatable_prefix_tokens_chapter_briefing(
        format,
        &note_only,
        book_number,
        chapter_number,
        scene_order,
    ) > budget_tokens
    {
        anyhow::bail!(
            "budget_tokens ({budget_tokens}) too small to fit even a compact chapter briefing. Increase budget_tokens."
        );
    }

    let mut kept = Vec::new();
    for constraint in hard_constraints {
        let omitted_after = hard_constraints
            .len()
            .saturating_sub(kept.len().saturating_add(1));
        let mut candidate = kept.clone();
        candidate.push(HardConstraint {
            id: constraint.id.clone(),
            statement: String::new(),
        });
        if omitted_after > 0 {
            candidate.push(overflow_note(omitted_after));
        }
        if non_truncatable_prefix_tokens_chapter_briefing(
            format,
            &candidate,
            book_number,
            chapter_number,
            scene_order,
        ) <= budget_tokens
        {
            kept.push(HardConstraint {
                id: constraint.id.clone(),
                statement: String::new(),
            });
        } else {
            break;
        }
    }

    let omitted = hard_constraints.len().saturating_sub(kept.len());
    if omitted > 0 {
        kept.push(overflow_note(omitted));
    }
    Ok((kept, true))
}

fn non_truncatable_prefix_tokens_chapter_briefing(
    format: ContextFormat,
    hard_constraints: &[HardConstraint],
    book_number: i32,
    chapter_number: i32,
    scene_order: Option<i32>,
) -> usize {
    match format {
        ContextFormat::Json => {
            estimate_json_tokens(&serde_json::to_value(hard_constraints).unwrap_or_default())
        }
        ContextFormat::Markdown => {
            let heading = match scene_order {
                Some(so) => format!(
                    "Target scene: Book {book_number}, Chapter {chapter_number}, Scene {so}"
                ),
                None => format!("Target chapter: Book {book_number}, Chapter {chapter_number}"),
            };
            let mut prefix = format!("# Chapter Briefing\n\n{heading}\n\n## Hard constraints\n");
            if hard_constraints.is_empty() {
                prefix.push_str("- None.\n");
            } else {
                for constraint in hard_constraints {
                    prefix.push_str(&format!(
                        "{}\n",
                        format_chapter_briefing_hard_constraint_line(constraint)
                    ));
                }
            }
            estimate_text_tokens(&prefix)
        }
    }
}

// -----------------------------------------------------------------------------
// Projection helpers for the various per-section lists.
// -----------------------------------------------------------------------------

pub fn timeline_event_summary_at_or_before(
    event: TimelineEvent,
    book_number: i32,
    chapter_number: i32,
    scene_order: i32,
) -> Option<TimelineEventSummary> {
    let cursor = story_index(book_number, chapter_number, scene_order);
    if story_index_from_placement(&event.placement) > cursor {
        return None;
    }
    Some(TimelineEventSummary {
        title: event.title,
        event_type: event.event_type,
        placement: event.placement.into_core(),
        summary: event.summary,
    })
}

pub fn system_overlay_summary(overlay: SystemOverlay) -> SystemOverlaySummary {
    SystemOverlaySummary {
        system_name: overlay.system_name,
        system_type: overlay.system_type,
        visibility: overlay.visibility,
        rules: overlay.rules,
        stats: overlay.stats,
    }
}

/// Project a SQLite [`Economy`] record into the public [`EconomySummary`].
pub fn economy_summary(economy: Economy) -> EconomySummary {
    EconomySummary {
        name: economy.name,
        realm: economy.realm,
        currency: economy.currency,
        summary: economy.summary,
        scarce_resources: economy.scarce_resources,
        trade_goods: economy.trade_goods,
    }
}

pub fn future_knowledge_summary(knowledge: &FutureKnowledge) -> FutureKnowledgeSummary {
    FutureKnowledgeSummary {
        character_id: knowledge.character_id.clone(),
        knowledge_summary: knowledge.knowledge_summary.clone(),
        source: knowledge.source.clone(),
        learned_at: knowledge.learned_at.clone().into_core(),
        expires_at: knowledge
            .expires_at
            .clone()
            .map(|placement| placement.into_core()),
    }
}

pub fn future_knowledge_briefing_item(knowledge: &FutureKnowledge) -> KnowledgeBriefingItem {
    KnowledgeBriefingItem {
        character_id: knowledge.character_id.clone(),
        scope: "future_knowledge".to_string(),
        fact: knowledge.knowledge_summary.clone(),
        source: knowledge.source.clone(),
        learned_at: Some(knowledge.learned_at.clone().into_core()),
        confidence: Some(if knowledge.expires_at.is_some() {
            0.6
        } else {
            0.8
        }),
    }
}

pub fn knowledge_fact_briefing_item(fact: KnowledgeFact) -> KnowledgeBriefingItem {
    KnowledgeBriefingItem {
        character_id: fact.character_id,
        scope: "knowledge_fact".to_string(),
        fact: fact.fact,
        source: fact.source_summary,
        learned_at: fact.learned_at.map(|placement| placement.into_core()),
        confidence: fact.confidence,
    }
}

/// Project a SQLite [`BibleBranch`] record into the [`BranchSummary`]
/// surfaced by `get_writer_state.current.branch` (and several other service
/// orchestrations). `active_branch_id`, when supplied, drives the
/// `is_active` flag — pass the project's active branch id to populate it.
pub fn branch_summary(branch: &BibleBranch, active_branch_id: Option<&str>) -> BranchSummary {
    BranchSummary {
        branch_id: branch.id.clone(),
        name: branch.name.clone(),
        status: branch.status.clone(),
        branch_type: branch.branch_type.clone(),
        description: branch.description.clone(),
        parent_branch_id: branch.parent_branch_id.clone(),
        is_active: active_branch_id == Some(branch.id.as_str()),
    }
}

/// A canonical-fact assertion reduced to exactly what contradiction detection
/// needs: its `subject_table:subject_id:predicate` key, its canonicalized value,
/// its half-open validity window `[from, until)` as story indices (None =
/// unbounded), and the id of a fact it explicitly supersedes (if any).
#[derive(Debug, Clone)]
pub struct ContradictionCandidate {
    pub id: String,
    pub key: String,
    pub value: String,
    pub from_index: Option<i64>,
    pub until_index: Option<i64>,
    pub supersedes: Option<String>,
}

/// A detected contradiction: two or more candidates sharing a key that carry
/// different values over overlapping validity windows.
#[derive(Debug, Clone)]
pub struct FactContradiction {
    pub composite_key: String,
    pub conflicting_ids: Vec<String>,
    pub values: Vec<String>,
}

/// Format the supplied subject key for display and literal-key comparison.
/// An omitted ID uses the project sentinel.
pub fn contradiction_subject_key(
    subject_table: &str,
    subject_id: Option<&str>,
    predicate: &str,
) -> String {
    format!(
        "{}:{}:{}",
        subject_table,
        subject_id.unwrap_or("project"),
        predicate
    )
}

/// Resolve the project-wide shorthand and an explicit id of the owning project
/// to one key while preserving the original subject id on the stored record.
pub(crate) fn canonical_fact_subject_id<'a>(
    subject_table: &str,
    subject_id: Option<&'a str>,
    project_id: Option<&str>,
) -> Option<&'a str> {
    subject_id.map(str::trim).filter(|id| {
        !(id.is_empty() || (subject_table.trim() == "project" && Some(*id) == project_id))
    })
}

type CanonicalFactIdentity<'a> = (&'a str, Option<&'a str>, &'a str);

pub(crate) fn canonical_fact_identity<'a>(
    table: &'a str,
    id: Option<&'a str>,
    predicate: &'a str,
    project_id: Option<&str>,
) -> CanonicalFactIdentity<'a> {
    (
        table.trim(),
        canonical_fact_subject_id(table, id, project_id),
        predicate.trim(),
    )
}

struct FactParticipant<'a, V: ?Sized> {
    id: &'a str,
    from_index: Option<i64>,
    until_index: Option<i64>,
    supersedes: Option<&'a str>,
    value: &'a V,
    history_only: bool,
    global_invariant: bool,
}

/// Half-open `[from, until)` overlap test, treating `None` as unbounded. Adjacent
/// windows (`a.until == b.from`) do NOT overlap, so consecutive evolving states
/// are not flagged.
fn validity_windows_overlap<V: ?Sized>(
    a: &FactParticipant<'_, V>,
    b: &FactParticipant<'_, V>,
) -> bool {
    let a_starts_before_b_ends = match (a.from_index, b.until_index) {
        (Some(a_from), Some(b_until)) => a_from < b_until,
        _ => true,
    };
    let b_starts_before_a_ends = match (b.from_index, a.until_index) {
        (Some(b_from), Some(a_until)) => b_from < a_until,
        _ => true,
    };
    a_starts_before_b_ends && b_starts_before_a_ends
}

/// Scope-aware canonical-fact contradiction detection. Two facts conflict only
/// when they share a key, carry different values, have OVERLAPPING (or unbounded)
/// validity windows, and neither explicitly supersedes the other. Facts whose
/// windows are disjoint (legitimate evolving state across story time) are not
/// reported — this replaces the previous behavior that treated any two differing
/// active facts as a contradiction regardless of their validity windows.
pub fn detect_fact_contradictions(candidates: &[ContradictionCandidate]) -> Vec<FactContradiction> {
    detect_fact_contradictions_by(
        candidates.iter().map(|candidate| {
            (
                candidate.key.as_str(),
                FactParticipant {
                    id: &candidate.id,
                    from_index: candidate.from_index,
                    until_index: candidate.until_index,
                    supersedes: candidate.supersedes.as_deref(),
                    value: candidate.value.as_str(),
                    history_only: false,
                    global_invariant: false,
                },
            )
        }),
        str::to_owned,
        str::eq,
        str::to_owned,
    )
}

pub(crate) fn detect_continuity_fact_contradictions(
    candidates: &[ContinuityFactCandidate<'_>],
) -> Vec<FactContradiction> {
    detect_fact_contradictions_by(
        candidates.iter().map(|candidate| {
            (
                candidate.identity,
                FactParticipant {
                    id: &candidate.id,
                    from_index: candidate.from_index,
                    until_index: candidate.until_index,
                    supersedes: candidate.supersedes,
                    value: &candidate.value,
                    history_only: candidate.history_only,
                    global_invariant: candidate.global_invariant,
                },
            )
        }),
        |(table, id, predicate)| contradiction_subject_key(table, id, predicate),
        ContinuityFactValue::matches,
        ContinuityFactValue::diagnostic,
    )
}

fn detect_fact_contradictions_by<'a, K: Ord, V: ?Sized + 'a>(
    candidates: impl Iterator<Item = (K, FactParticipant<'a, V>)>,
    render_key: impl Fn(K) -> String,
    values_match: impl Fn(&V, &V) -> bool,
    render_value: impl Fn(&V) -> String,
) -> Vec<FactContradiction> {
    let mut by_key = std::collections::BTreeMap::<_, Vec<_>>::new();
    for (key, candidate) in candidates {
        by_key.entry(key).or_default().push(candidate);
    }

    let mut contradictions = Vec::new();
    for (key, group) in by_key {
        let mut conflicting_ids = BTreeSet::new();
        let mut values = BTreeSet::new();
        for (index, a) in group.iter().enumerate() {
            for b in &group[index + 1..] {
                if (a.history_only && !b.global_invariant)
                    || (b.history_only && !a.global_invariant)
                    || values_match(a.value, b.value)
                {
                    continue;
                }
                if a.supersedes == Some(b.id) || b.supersedes == Some(a.id) {
                    continue;
                }
                if validity_windows_overlap(a, b) {
                    conflicting_ids.insert(a.id.to_owned());
                    conflicting_ids.insert(b.id.to_owned());
                    values.insert(render_value(a.value));
                    values.insert(render_value(b.value));
                }
            }
        }
        if !conflicting_ids.is_empty() {
            contradictions.push(FactContradiction {
                composite_key: render_key(key),
                conflicting_ids: conflicting_ids.into_iter().collect(),
                values: values.into_iter().collect(),
            });
        }
    }
    contradictions
}

/// Canonicalize a stored fact's legacy value display.
pub fn canonical_fact_value(fact: &CanonicalFact) -> String {
    legacy_fact_value(
        fact.value_text.as_deref(),
        fact.value_number,
        fact.value_json.as_ref(),
    )
}

fn legacy_fact_value(text: Option<&str>, number: Option<f64>, json: Option<&JsonValue>) -> String {
    text.filter(|value| !value.is_empty())
        .map(str::to_owned)
        .or_else(|| number.map(|value| value.to_string()))
        .or_else(|| json.map(JsonValue::to_string))
        .unwrap_or_else(|| "<unset>".to_string())
}

#[derive(PartialEq)]
enum ContinuityFactValue<'a> {
    Text(&'a str),
    Number {
        amount: f64,
        unit: Option<&'a str>,
    },
    Json(&'a JsonValue),
    Legacy {
        display: String,
        unit: Option<&'a str>,
    },
}

impl<'a> ContinuityFactValue<'a> {
    fn from_columns(
        kind: &str,
        text: Option<&'a str>,
        number: Option<f64>,
        unit: Option<&'a str>,
        json: Option<&'a JsonValue>,
    ) -> Self {
        let kind = kind.trim();
        let unit = unit.map(str::trim).filter(|unit| !unit.is_empty());
        let typed = match kind {
            "string" | "text" => text.map(Self::Text),
            "number" => number
                .filter(|value| value.is_finite())
                .map(|amount| Self::Number { amount, unit }),
            "json" => json.map(Self::Json),
            _ => None,
        };
        typed.unwrap_or_else(|| Self::Legacy {
            display: legacy_fact_value(text, number, json),
            unit: if kind == "number" { unit } else { None },
        })
    }

    fn matches(&self, other: &Self) -> bool {
        match (self, other) {
            (
                Self::Legacy {
                    display: left,
                    unit: left_unit,
                },
                Self::Legacy {
                    display: right,
                    unit: right_unit,
                },
            ) => {
                let units_match =
                    left_unit.is_none() || right_unit.is_none() || left_unit == right_unit;
                left == right && units_match
            }
            (Self::Legacy { display, unit }, typed) | (typed, Self::Legacy { display, unit }) => {
                // A legacy text amount can still carry a known numeric unit.
                let unit_matches = unit.is_none_or(|known| match typed {
                    Self::Number { unit, .. } => *unit == Some(known),
                    _ => false,
                });
                unit_matches && *display == typed.compatibility_display()
            }
            _ => self == other,
        }
    }

    fn compatibility_display(&self) -> String {
        match self {
            Self::Text(text) => (*text).to_owned(),
            Self::Number { amount, .. } if *amount == 0.0 => "0".into(),
            Self::Number { amount, .. } => amount.to_string(),
            Self::Json(value) => value.to_string(),
            Self::Legacy { display, .. } => display.clone(),
        }
    }

    fn diagnostic(&self) -> String {
        match self {
            Self::Text(value) => format!("{value:?}"),
            Self::Number {
                unit: Some(unit), ..
            } => format!("{} {unit}", self.compatibility_display()),
            // Legacy amounts and units can both contain spaces. Delimit
            // and escape each value so different pairs stay distinct.
            Self::Legacy {
                display,
                unit: Some(unit),
            } => format!("{display:?} {unit:?}"),
            Self::Legacy {
                display,
                unit: None,
            } => format!("{display:?}"),
            Self::Json(value) => format!("JSON {value}"),
            _ => self.compatibility_display(),
        }
    }
}

pub(crate) struct ContinuityFactCandidate<'a> {
    identity: CanonicalFactIdentity<'a>,
    id: String,
    from_index: Option<i64>,
    until_index: Option<i64>,
    supersedes: Option<&'a str>,
    value: ContinuityFactValue<'a>,
    history_only: bool,
    global_invariant: bool,
}

impl<'a> From<&'a CanonicalFact> for ContinuityFactValue<'a> {
    fn from(fact: &'a CanonicalFact) -> Self {
        Self::from_columns(
            &fact.value_kind,
            fact.value_text.as_deref(),
            fact.value_number,
            fact.unit.as_deref(),
            fact.value_json.as_ref(),
        )
    }
}

/// Reduce a stored fact to a display candidate using the supplied key fields.
/// This key convention also applies to [`candidate_from_commit_entry`].
pub fn candidate_from_canonical_fact(fact: &CanonicalFact) -> ContradictionCandidate {
    ContradictionCandidate {
        id: fact.id.clone(),
        key: contradiction_subject_key(
            &fact.subject_table,
            fact.subject_id.as_deref(),
            &fact.predicate,
        ),
        value: ContinuityFactValue::from(fact).compatibility_display(),
        from_index: fact.valid_from.as_ref().map(story_index_from_placement),
        until_index: fact.valid_until.as_ref().map(story_index_from_placement),
        supersedes: None,
    }
}

pub(crate) fn continuity_candidate_from_canonical_fact(
    fact: &CanonicalFact,
) -> ContinuityFactCandidate<'_> {
    ContinuityFactCandidate {
        identity: canonical_fact_identity(
            &fact.subject_table,
            fact.subject_id.as_deref(),
            &fact.predicate,
            Some(&fact.project_id),
        ),
        id: fact.id.clone(),
        from_index: fact.valid_from.as_ref().map(story_index_from_placement),
        until_index: fact.valid_until.as_ref().map(story_index_from_placement),
        supersedes: None,
        value: ContinuityFactValue::from(fact),
        history_only: false,
        global_invariant: fact.scope == "invariant"
            && fact.valid_from.is_none()
            && fact.valid_until.is_none(),
    }
}

pub(crate) fn continuity_candidate_from_evolution_history(
    fact: &CanonicalFact,
) -> ContinuityFactCandidate<'_> {
    let mut candidate = continuity_candidate_from_canonical_fact(fact);
    candidate.history_only = true;
    candidate
}

fn commit_fact_story_index(placement: &StoryPlacement) -> i64 {
    story_index(
        placement.book_number,
        placement.chapter_number,
        placement.scene_order.unwrap_or(0),
    )
}

/// A scene fact with its legacy shorthand resolved before validation or storage.
pub(crate) struct NormalizedFact {
    pub(crate) fact_type: String,
    pub(crate) key: String,
    pub(crate) subject_table: String,
    pub(crate) subject_id: Option<String>,
    pub(crate) predicate: String,
    value_kind: String,
    value_text: Option<String>,
    value_number: Option<f64>,
    value_unit: Option<String>,
    value_json: Option<JsonValue>,
    aliases: Vec<String>,
    pub(crate) scope: CanonicalFactScope,
    pub(crate) valid_from: Option<StoryPlacement>,
    pub(crate) valid_until: Option<StoryPlacement>,
    pub(crate) supersedes_fact_id: Option<String>,
}

impl TryFrom<CanonicalFactEntry> for NormalizedFact {
    type Error = anyhow::Error;

    fn try_from(entry: CanonicalFactEntry) -> anyhow::Result<Self> {
        let predicate = entry
            .predicate
            .as_deref()
            .or(entry.key.as_deref())
            .map(str::trim)
            .filter(|predicate| !predicate.is_empty())
            .ok_or_else(|| anyhow::anyhow!("predicate or key is required"))?
            .to_owned();
        let subject_table = entry.subject_table.as_deref().unwrap_or("project").trim();
        anyhow::ensure!(
            !subject_table.is_empty(),
            "canonical fact subject_table cannot be empty"
        );
        let subject_id = entry
            .subject_id
            .as_deref()
            .map(str::trim)
            .filter(|id| !id.is_empty())
            .map(str::to_owned);
        let value_kind = entry
            .value_kind
            .as_deref()
            .map(str::trim)
            .unwrap_or_else(|| {
                if entry.value_number.is_some() {
                    "number"
                } else if entry.value_json.is_some() {
                    "json"
                } else {
                    "string"
                }
            });
        let value_text = entry.value_text.or(entry.value);
        let (value_text, value_number, value_json) = match value_kind {
            "number" => {
                anyhow::ensure!(
                    entry.value_number.is_some_and(f64::is_finite),
                    "number facts require a finite value_number"
                );
                (None, entry.value_number, None)
            }
            "string" | "text" => {
                anyhow::ensure!(
                    value_text.is_some(),
                    "text facts require value_text or value"
                );
                (value_text, None, None)
            }
            "json" => {
                anyhow::ensure!(entry.value_json.is_some(), "JSON facts require value_json");
                (None, None, entry.value_json)
            }
            // Existing kinds such as enum carry both text and structured metadata.
            kind => {
                anyhow::ensure!(
                    !kind.is_empty(),
                    "canonical fact value_kind cannot be empty"
                );
                anyhow::ensure!(
                    entry.value_number.is_none_or(f64::is_finite),
                    "canonical fact value_number must be finite"
                );
                anyhow::ensure!(
                    value_text.is_some()
                        || entry.value_number.is_some()
                        || entry.value_json.is_some(),
                    "canonical fact value is required"
                );
                (value_text, entry.value_number, entry.value_json)
            }
        };
        Ok(Self {
            fact_type: entry
                .fact_type
                .or(entry.predicate)
                .unwrap_or_else(|| "typed_fact".into()),
            key: entry.key.unwrap_or_else(|| predicate.clone()),
            subject_table: subject_table.to_owned(),
            subject_id,
            predicate,
            value_kind: value_kind.to_owned(),
            value_text,
            value_number,
            value_unit: entry.value_unit,
            value_json,
            aliases: entry.aliases,
            scope: entry.scope.unwrap_or(CanonicalFactScope::Invariant),
            valid_from: entry.valid_from,
            valid_until: entry.valid_until,
            supersedes_fact_id: entry.supersedes_fact_id,
        })
    }
}

impl NormalizedFact {
    pub(crate) fn candidate(
        &self,
        project_id: Option<&str>,
        pending_id: String,
    ) -> ContinuityFactCandidate<'_> {
        ContinuityFactCandidate {
            identity: canonical_fact_identity(
                &self.subject_table,
                self.subject_id.as_deref(),
                &self.predicate,
                project_id,
            ),
            id: pending_id,
            from_index: self.valid_from.as_ref().map(commit_fact_story_index),
            until_index: self.valid_until.as_ref().map(commit_fact_story_index),
            supersedes: self.supersedes_fact_id.as_deref(),
            value: self.continuity_value(),
            history_only: false,
            global_invariant: self.scope == CanonicalFactScope::Invariant
                && self.valid_from.is_none()
                && self.valid_until.is_none(),
        }
    }

    fn continuity_value(&self) -> ContinuityFactValue<'_> {
        ContinuityFactValue::from_columns(
            &self.value_kind,
            self.value_text.as_deref(),
            self.value_number,
            self.value_unit.as_deref(),
            self.value_json.as_ref(),
        )
    }

    pub(crate) fn is_auto_superseding_evolving(&self) -> bool {
        self.scope == CanonicalFactScope::Evolving
            && self.supersedes_fact_id.is_none()
            && self.valid_from.is_none()
            && self.valid_until.is_none()
    }

    pub(crate) fn create_params(&self, scene: &Scene) -> CreateCanonicalFactParams {
        let scope = match self.scope {
            CanonicalFactScope::Invariant => "invariant",
            CanonicalFactScope::Evolving => "evolving",
            CanonicalFactScope::Conditional => "conditional",
        };
        CreateCanonicalFactParams {
            project_id: scene.project_id.clone(),
            branch_id: scene.branch_id.clone(),
            scene_id: Some(scene.id.clone()),
            book_number: scene.book_number,
            chapter_number: scene.chapter_number,
            subject_table: self.subject_table.clone(),
            subject_id: self.subject_id.clone(),
            predicate: self.predicate.clone(),
            value_kind: self.value_kind.clone(),
            value_text: self.value_text.clone(),
            value_number: self.value_number,
            unit: self.value_unit.clone(),
            value_json: self.value_json.clone(),
            aliases: self.aliases.clone(),
            scope: scope.into(),
            valid_from: self.valid_from.clone(),
            valid_until: self.valid_until.clone(),
            legacy_untyped: false,
            secret: false,
            concealment_note: None,
        }
    }
}

/// Reduce a prospective commit fact to a [`ContradictionCandidate`] after
/// applying the same defaults and validation as a scene commit.
pub fn candidate_from_commit_entry(
    entry: &CanonicalFactEntry,
    pending_id: String,
) -> Option<ContradictionCandidate> {
    let normalized = NormalizedFact::try_from(entry.clone()).ok()?;
    Some(ContradictionCandidate {
        id: pending_id,
        key: contradiction_subject_key(
            entry.subject_table.as_deref().unwrap_or("project"),
            entry.subject_id.as_deref(),
            entry.predicate.as_deref().or(entry.key.as_deref())?,
        ),
        value: normalized.continuity_value().compatibility_display(),
        from_index: normalized.valid_from.as_ref().map(commit_fact_story_index),
        until_index: normalized.valid_until.as_ref().map(commit_fact_story_index),
        supersedes: normalized.supersedes_fact_id,
    })
}

/// Deterministically build a per-book "story so far" synopsis from its ordered
/// `(chapter_number, summary)` pairs, capped to `char_cap`. Under the cap it
/// joins every chapter; over it, it keeps the most recent chapters that fit
/// behind a condensation marker (a model compaction pass can replace this
/// later). Returns `(synopsis, truncated)`.
pub fn build_book_synopsis(parts: &[(i32, String)], char_cap: usize) -> (String, bool) {
    let rendered: Vec<String> = parts
        .iter()
        .map(|(chapter, summary)| format!("Ch {chapter}: {summary}"))
        .collect();
    let full = rendered.join("\n");
    if full.len() <= char_cap {
        return (full, false);
    }
    const MARKER: &str = "[earlier chapters omitted]";
    let mut kept: Vec<&str> = Vec::new();
    let mut used = MARKER.len();
    for line in rendered.iter().rev() {
        let add = line.len() + 1; // newline
        if used + add > char_cap {
            if kept.is_empty() {
                let head = truncate_to_bytes(line, char_cap.saturating_sub(used + 1));
                if !head.is_empty() {
                    kept.push(head);
                }
            }
            break;
        }
        used += add;
        kept.push(line.as_str());
    }
    kept.reverse();
    let mut out = truncate_to_bytes(MARKER, char_cap).to_string();
    for line in kept {
        out.push('\n');
        out.push_str(line);
    }
    (out, true)
}

/// UTF-8 safe byte budget shared by bounded serial context surfaces.
pub fn truncate_to_bytes(text: &str, max_bytes: usize) -> &str {
    let mut end = text.len().min(max_bytes);
    while !text.is_char_boundary(end) {
        end -= 1;
    }
    &text[..end]
}

/// Recent books and live commitments have independent budgets. The caller
/// supplies only summaries preceding the drafting cursor.
pub fn render_story_so_far(
    books: &std::collections::BTreeMap<i32, Vec<(i32, String)>>,
    threads: &[String],
) -> String {
    if books.is_empty() && threads.is_empty() {
        return String::new();
    }
    const TOTAL_BYTES: usize = 2000;
    let mut out =
        String::from("STORY SO FAR (summaries before this chapter; newest books first):\n");
    let open = render_open_threads_segment(threads, 600);
    if !open.is_empty() {
        out.push_str(&open);
        out.push_str("\n(Thread priorities are current author plans.)\n");
    }
    let mut included = 0;
    for (book, parts) in books.iter().rev() {
        let Some((last_chapter, _)) = parts.last() else {
            continue;
        };
        let header = format!("Book {book} (through ch {last_chapter}): ");
        let remaining = TOTAL_BYTES.saturating_sub(out.len() + 80);
        if remaining < header.len() + 80 {
            break;
        }
        let cap = remaining.min(700).saturating_sub(header.len() + 1);
        let (synopsis, _) = build_book_synopsis(parts, cap);
        out.push_str(&header);
        out.push_str(&synopsis);
        out.push('\n');
        included += 1;
    }
    if included < books.len() {
        out.push_str(&format!(
            "[{} earlier books omitted; retrieve summaries for detail.]",
            books.len() - included
        ));
    }
    out
}

/// Maximum number of open-thread entries persisted into a book digest.
pub const OPEN_THREADS_MAX_ENTRIES: usize = 12;
/// Maximum characters retained from a thread's name/description before the
/// status/urgency suffix. Char-boundary safe (never byte-slices).
const OPEN_THREAD_NAME_CHARS: usize = 80;

/// Deterministically collect the still-open narrative threads for a book's
/// "story so far" digest from its unresolved promises, conflicts, and plot
/// lines. Filtering:
///   * promises whose status is neither `paid_off` nor `abandoned`,
///   * conflicts with at least one `stated_consequences[].delivered == false`,
///   * plot lines whose status is not `complete`.
///
/// Each entry renders as `"<kind>: <name-or-description> (<status|urgency>)"`,
/// where the name/description is truncated to [`OPEN_THREAD_NAME_CHARS`] on a
/// char boundary. Ordering is stable: promises first by urgency rank descending
/// then id ascending, then conflicts by id ascending, then plot lines by id
/// ascending. Capped at [`OPEN_THREADS_MAX_ENTRIES`]. `current_index` is a
/// [`story_index`] value used only to derive each promise's urgency label.
pub fn build_open_threads(
    promises: &[NarrativePromise],
    conflicts: &[Conflict],
    plot_lines: &[PlotLine],
    current_index: i64,
) -> Vec<String> {
    let mut open_promises: Vec<(&NarrativePromise, PromiseUrgency)> = promises
        .iter()
        .filter(|p| !promise_status_is_closed(&p.status))
        .map(|p| (p, promise_timing_verdict(p, current_index).urgency))
        .collect();
    // Most pressing first (urgency rank desc), ties broken by id ascending.
    open_promises
        .sort_by(|(a, ua), (b, ub)| ub.rank().cmp(&ua.rank()).then_with(|| a.id.cmp(&b.id)));

    let mut open_conflicts: Vec<&Conflict> = conflicts
        .iter()
        .filter(|c| c.stated_consequences.iter().any(|sc| !sc.delivered))
        .collect();
    open_conflicts.sort_by(|a, b| a.id.cmp(&b.id));

    let mut open_plots: Vec<&PlotLine> = plot_lines
        .iter()
        .filter(|pl| pl.status != "complete")
        .collect();
    open_plots.sort_by(|a, b| a.id.cmp(&b.id));

    let mut threads: Vec<String> = Vec::new();
    for (promise, urgency) in open_promises {
        threads.push(format!(
            "promise: {} ({})",
            truncate_open_thread_name(&promise.description),
            urgency.as_str()
        ));
        if threads.len() >= OPEN_THREADS_MAX_ENTRIES {
            return threads;
        }
    }
    for conflict in open_conflicts {
        threads.push(format!(
            "conflict: {} ({})",
            truncate_open_thread_name(&conflict.name),
            conflict.conflict_type
        ));
        if threads.len() >= OPEN_THREADS_MAX_ENTRIES {
            return threads;
        }
    }
    for plot in open_plots {
        threads.push(format!(
            "plot: {} ({})",
            truncate_open_thread_name(&plot.name),
            plot.status
        ));
        if threads.len() >= OPEN_THREADS_MAX_ENTRIES {
            return threads;
        }
    }
    threads
}

/// Char-boundary-safe truncation of a thread name/description to
/// [`OPEN_THREAD_NAME_CHARS`] characters.
fn truncate_open_thread_name(text: &str) -> String {
    text.chars().take(OPEN_THREAD_NAME_CHARS).collect()
}

/// Render the `Open threads: …` segment for one book's [STORY SO FAR] entry,
/// joining thread entries with `; ` and staying within `char_cap` BYTES. Threads
/// are dropped whole from the tail until the segment fits; the final surviving
/// entry may itself be truncated on a char boundary if a single entry exceeds
/// the cap. Returns an empty string when there are no threads or none fit.
pub fn render_open_threads_segment(threads: &[String], char_cap: usize) -> String {
    if threads.is_empty() {
        return String::new();
    }
    const LABEL: &str = "Open threads: ";
    if char_cap <= LABEL.len() {
        return String::new();
    }
    let body_cap = char_cap - LABEL.len();
    let mut body = String::new();
    for thread in threads {
        let candidate_extra = if body.is_empty() {
            thread.len()
        } else {
            "; ".len() + thread.len()
        };
        if body.len() + candidate_extra <= body_cap {
            if !body.is_empty() {
                body.push_str("; ");
            }
            body.push_str(thread);
            continue;
        }
        // This whole thread does not fit. If nothing has been kept yet, keep a
        // char-boundary-safe prefix of the first entry so the segment is not
        // empty; otherwise stop (drop remaining threads).
        if body.is_empty() {
            let remaining = body_cap;
            let mut end = 0usize;
            for (idx, ch) in thread.char_indices() {
                let next = idx + ch.len_utf8();
                if next > remaining {
                    break;
                }
                end = next;
            }
            body.push_str(&thread[..end]);
        }
        break;
    }
    if body.is_empty() {
        return String::new();
    }
    format!("{LABEL}{body}")
}

// =============================================================================
// Secret-knowledge gating: the pure `SecretVisibility` resolver.
//
// Part A of the secret-knowledge gating system (see
// `docs/secret-knowledge-gating-design.md` §2.2). This is the ONE place the
// per-scene context gate decides, for a single secret fact, whether the model
// sees the fact at all and — when it does — which characters are inside its
// circle of trust. The context-gate wiring in `get_scene_context` that calls
// this resolver is deliberately Part B; here we only encode the decision table.
//
// The resolver is fully pure: it takes the fact's circle (each member's
// `character_id` plus the story index at which they entered the circle, or
// `None` for always-known), the scene cast, the POV character, and the scene's
// story cursor, and returns a [`SecretDecision`].
// =============================================================================

/// The gating decision for a single secret fact in a single scene. See the
/// §2.2 decision table in the design doc.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum SecretDecision {
    /// No circle member (and no POV insider) is present: strip the fact from
    /// every context carrier. The model cannot leak what it never saw (P-A).
    Withhold,
    /// At least one non-POV circle member is present: ship the fact with an
    /// envelope naming who is and is not in the know (P-B).
    Envelope {
        /// Circle members, known at the cursor, who are present in the scene.
        known_to: Vec<String>,
        /// Present cast members who are NOT in the circle — they must not act
        /// on the secret.
        unaware_present: Vec<String>,
        concealment_note: Option<String>,
    },
    /// The POV character is the only present circle member: the same envelope,
    /// but narration may carry the POV's private awareness while dialogue and
    /// other characters' behavior must not.
    PovEnvelope {
        known_to: Vec<String>,
        concealment_note: Option<String>,
    },
}

/// Resolve how a single secret fact should be gated for one scene.
///
/// `circle` is the fact's derived circle of trust: one entry per holder, the
/// story index at which they learned it (`None` = always known, i.e. known
/// from the start). `scene_cast` is the characters present in the scene;
/// `pov_character_id` is the POV, if any. `scene_cursor` is the scene's packed
/// story index. `concealment_note` is optional drafting guidance carried into
/// the envelope.
///
/// Normalization: the POV character always counts as *present* whether or not
/// its id also appears in `scene_cast` — the resolver treats the present set as
/// `scene_cast ∪ {pov}`. Circle membership is evaluated *at the cursor*: a
/// member with `learned_at = Some(idx)` is only in the circle when
/// `idx <= scene_cursor` (so a ch-12 reveal does not leak into a ch-9 flashback
/// drafted later); `learned_at = None` is always in the circle.
///
/// A secret with an empty circle (zero holders) resolves to [`SecretDecision::Withhold`]
/// everywhere — an orphaned secret can never be drafted around. This is
/// intentional and acceptable per the design: a secret nobody holds is inert.
pub fn resolve_secret_visibility(
    circle: &[(String, Option<i64>)],
    scene_cast: &[String],
    pov_character_id: Option<&str>,
    scene_cursor: i64,
    concealment_note: Option<&str>,
) -> SecretDecision {
    // Circle-at-cursor: members whose learned_at is None (always known) or
    // has been reached by this scene's story position.
    let circle_at_cursor: BTreeSet<&str> = circle
        .iter()
        .filter(|(_, learned_at)| learned_at.is_none_or(|idx| idx <= scene_cursor))
        .map(|(id, _)| id.as_str())
        .collect();

    // Present set = cast ∪ {pov}. The POV counts as present even when the cast
    // list omits its id (POV interiority is on-page regardless).
    let mut present: BTreeSet<&str> = scene_cast.iter().map(String::as_str).collect();
    if let Some(pov) = pov_character_id {
        present.insert(pov);
    }

    let pov_in_circle = pov_character_id.is_some_and(|pov| circle_at_cursor.contains(pov));

    // Circle members (at cursor) actually present in the scene.
    let present_circle: Vec<&str> = present
        .iter()
        .copied()
        .filter(|id| circle_at_cursor.contains(id))
        .collect();

    // Non-POV present circle members drive the plain Envelope variant.
    let has_other_present_circle_member = present_circle
        .iter()
        .any(|id| pov_character_id != Some(*id));

    let concealment_note = concealment_note.map(str::to_string);

    if has_other_present_circle_member {
        // ≥1 circle member present (someone other than the POV): full envelope.
        let known_to: Vec<String> = present_circle.iter().map(|id| id.to_string()).collect();
        let unaware_present: Vec<String> = present
            .iter()
            .filter(|id| !circle_at_cursor.contains(*id))
            .map(|id| id.to_string())
            .collect();
        SecretDecision::Envelope {
            known_to,
            unaware_present,
            concealment_note,
        }
    } else if pov_in_circle {
        // POV is the only present circle member: POV-only envelope.
        let known_to: Vec<String> = present_circle.iter().map(|id| id.to_string()).collect();
        SecretDecision::PovEnvelope {
            known_to,
            concealment_note,
        }
    } else {
        // No circle member present and POV not in circle: withhold entirely.
        SecretDecision::Withhold
    }
}

/// The hard-constraint id under which the secret-knowledge envelope renders.
/// Non-truncatable, same tier as `[STORY SO FAR]` / `[IN-WORLD TIME]`.
pub const SECRETS_IN_PLAY_CONSTRAINT_ID: &str = "[SECRETS IN PLAY]";

/// Render the `[SECRETS IN PLAY]` hard-constraint statement for one secret fact
/// (design §2.2). `fact_statement` is the secret's rendered prose; `known_to`
/// and `unaware_present` are resolved character *names* (not ids). When
/// `pov_only` is set, `pov_display` names the POV insider for the private-
/// awareness narration line. Returns `None` for the `Withhold` decision — a
/// withheld secret has no block at all.
///
/// Wording follows the design doc verbatim, gender-neutralized to the POV
/// character name (or "the POV character" when unnamed).
pub fn secret_in_play_block(
    fact_statement: &str,
    decision: &SecretDecision,
    concealment_note: Option<&str>,
) -> Option<String> {
    let (known_to, unaware_present, is_pov_only) = match decision {
        SecretDecision::Withhold => return None,
        SecretDecision::Envelope {
            known_to,
            unaware_present,
            ..
        } => (known_to.as_slice(), unaware_present.as_slice(), false),
        SecretDecision::PovEnvelope { known_to, .. } => (known_to.as_slice(), [].as_slice(), true),
    };

    let mut lines = vec![format!("Secret: {fact_statement}")];
    lines.push(format!("Known ONLY to: {}", join_names(known_to)));
    if !unaware_present.is_empty() {
        lines.push(format!(
            "Present and NOT in the know: {}",
            join_names(unaware_present)
        ));
    }
    lines.push(
        "These characters must not reference, imply, or react to this — they do not know it."
            .to_string(),
    );
    if let Some(note) = concealment_note
        .map(str::trim)
        .filter(|note| !note.is_empty())
    {
        lines.push(format!("Concealment: {note}"));
    }
    if is_pov_only {
        let pov_name = known_to
            .first()
            .map(String::as_str)
            .filter(|name| !name.is_empty())
            .unwrap_or("the POV character");
        lines.push(format!(
            "Narration may carry {pov_name}'s private awareness; dialogue and other characters' behavior must not."
        ));
    }
    Some(lines.join("\n"))
}

/// Join resolved character names for an envelope roster line. Empty rosters
/// render as `(none)` so the constraint text is never dangling.
fn join_names(names: &[String]) -> String {
    if names.is_empty() {
        "(none)".to_string()
    } else {
        names.join(", ")
    }
}

#[cfg(test)]
mod secret_visibility_tests {
    use super::*;

    fn ids(values: &[&str]) -> Vec<String> {
        values.iter().map(|v| v.to_string()).collect()
    }

    /// §2.2 row 1: no circle member present and POV not in circle → withhold.
    #[test]
    fn no_circle_member_present_withholds() {
        let circle = vec![("mara".to_string(), None)];
        let decision = resolve_secret_visibility(
            &circle,
            &ids(&["bran", "aldric"]),
            Some("bran"),
            1_000,
            None,
        );
        assert_eq!(decision, SecretDecision::Withhold);
    }

    /// §2.2 row 2: a non-POV circle member present → full envelope naming the
    /// insider (known_to) and the out-of-circle cast (unaware_present).
    #[test]
    fn circle_member_present_yields_envelope() {
        let circle = vec![("mara".to_string(), None)];
        let decision = resolve_secret_visibility(
            &circle,
            &ids(&["mara", "bran"]),
            Some("bran"),
            1_000,
            Some("she deflects with dry humor"),
        );
        match decision {
            SecretDecision::Envelope {
                known_to,
                unaware_present,
                concealment_note,
            } => {
                assert_eq!(known_to, ids(&["mara"]));
                assert_eq!(unaware_present, ids(&["bran"]));
                assert_eq!(
                    concealment_note.as_deref(),
                    Some("she deflects with dry humor")
                );
            }
            other => panic!("expected Envelope, got {other:?}"),
        }
    }

    /// §2.2 row 3: POV is in the circle and is the ONLY present circle member →
    /// POV-only envelope (narration may carry her private awareness).
    #[test]
    fn pov_only_circle_member_yields_pov_envelope() {
        let circle = vec![("mara".to_string(), None)];
        let decision =
            resolve_secret_visibility(&circle, &ids(&["mara", "bran"]), Some("mara"), 1_000, None);
        match decision {
            SecretDecision::PovEnvelope { known_to, .. } => {
                assert_eq!(known_to, ids(&["mara"]));
            }
            other => panic!("expected PovEnvelope, got {other:?}"),
        }
    }

    /// POV counts as present via cast∪{pov} normalization even when the cast
    /// list omits the POV id: a POV insider alone still yields PovEnvelope.
    #[test]
    fn pov_present_via_normalization_when_absent_from_cast() {
        let circle = vec![("mara".to_string(), None)];
        // Cast lists only bran; mara is POV but not in the cast slice.
        let decision =
            resolve_secret_visibility(&circle, &ids(&["bran"]), Some("mara"), 1_000, None);
        match decision {
            SecretDecision::PovEnvelope { known_to, .. } => {
                assert_eq!(known_to, ids(&["mara"]));
            }
            other => panic!("expected PovEnvelope via pov normalization, got {other:?}"),
        }
    }

    /// Flashback cursor: a member who learns the secret at index 500 is NOT in
    /// the circle-at-cursor for a scene at cursor 400 → withhold.
    #[test]
    fn future_reveal_not_in_circle_before_cursor() {
        let circle = vec![("mara".to_string(), Some(500))];
        let decision =
            resolve_secret_visibility(&circle, &ids(&["mara", "bran"]), Some("bran"), 400, None);
        assert_eq!(
            decision,
            SecretDecision::Withhold,
            "a reveal at index 500 must not leak into a scene at cursor 400"
        );
    }

    /// The same member at the same cursor is in-circle once the cursor reaches
    /// the reveal index (learned_at <= cursor).
    #[test]
    fn reveal_in_circle_at_or_after_cursor() {
        let circle = vec![("mara".to_string(), Some(500))];
        let decision =
            resolve_secret_visibility(&circle, &ids(&["mara", "bran"]), Some("bran"), 500, None);
        match decision {
            SecretDecision::Envelope { known_to, .. } => assert_eq!(known_to, ids(&["mara"])),
            other => panic!("expected Envelope at cursor 500, got {other:?}"),
        }
    }

    /// Always-known (`learned_at = None`) members are in the circle at any
    /// cursor, including cursor 0.
    #[test]
    fn always_known_member_in_circle_at_cursor_zero() {
        let circle = vec![("mara".to_string(), None)];
        let decision = resolve_secret_visibility(&circle, &ids(&["mara"]), Some("mara"), 0, None);
        match decision {
            SecretDecision::PovEnvelope { known_to, .. } => assert_eq!(known_to, ids(&["mara"])),
            other => panic!("expected PovEnvelope for always-known member, got {other:?}"),
        }
    }

    /// Degenerate: a secret with zero holders withholds everywhere — an
    /// orphaned secret can never be drafted around (design-acceptable).
    #[test]
    fn empty_circle_withholds_everywhere() {
        let circle: Vec<(String, Option<i64>)> = Vec::new();
        let decision =
            resolve_secret_visibility(&circle, &ids(&["mara", "bran"]), Some("mara"), 1_000, None);
        assert_eq!(decision, SecretDecision::Withhold);
    }

    /// Two present insiders plus an outsider: known_to lists both insiders,
    /// unaware_present lists only the outsider.
    #[test]
    fn multiple_insiders_and_one_outsider() {
        let circle = vec![("mara".to_string(), None), ("aldric".to_string(), None)];
        let decision = resolve_secret_visibility(
            &circle,
            &ids(&["mara", "aldric", "bran"]),
            Some("bran"),
            1_000,
            None,
        );
        match decision {
            SecretDecision::Envelope {
                known_to,
                unaware_present,
                ..
            } => {
                assert_eq!(known_to, ids(&["aldric", "mara"]));
                assert_eq!(unaware_present, ids(&["bran"]));
            }
            other => panic!("expected Envelope, got {other:?}"),
        }
    }

    /// Withhold has no block at all.
    #[test]
    fn secret_block_none_for_withhold() {
        assert_eq!(
            secret_in_play_block("is a reincarnated warden", &SecretDecision::Withhold, None),
            None
        );
    }

    /// Envelope block names insiders (Known ONLY to), unaware present, the
    /// must-not-reference sentence, and the concealment note when set.
    #[test]
    fn secret_block_envelope_names_roster_and_note() {
        let decision = SecretDecision::Envelope {
            known_to: ids(&["Mara"]),
            unaware_present: ids(&["Bran"]),
            concealment_note: None,
        };
        let block =
            secret_in_play_block("is a reincarnated warden", &decision, Some("dry humor")).unwrap();
        assert!(block.contains("Secret: is a reincarnated warden"));
        assert!(block.contains("Known ONLY to: Mara"));
        assert!(block.contains("Present and NOT in the know: Bran"));
        assert!(block.contains("must not reference, imply, or react"));
        assert!(block.contains("Concealment: dry humor"));
        assert!(
            !block.contains("Narration may carry"),
            "the non-POV envelope carries no narration line"
        );
    }

    /// PovEnvelope block carries the private-awareness narration line named to
    /// the POV character, with no unaware-present roster.
    #[test]
    fn secret_block_pov_envelope_carries_narration_line() {
        let decision = SecretDecision::PovEnvelope {
            known_to: ids(&["Mara"]),
            concealment_note: None,
        };
        let block = secret_in_play_block("is a reincarnated warden", &decision, None).unwrap();
        assert!(block.contains("Known ONLY to: Mara"));
        assert!(
            block.contains(
                "Narration may carry Mara's private awareness; dialogue and other characters' behavior must not."
            ),
            "POV narration line, named to the POV character: {block}"
        );
        assert!(
            !block.contains("Present and NOT in the know"),
            "the POV-only variant lists no unaware-present roster: {block}"
        );
    }

    /// An unnamed POV falls back to "the POV character".
    #[test]
    fn secret_block_pov_envelope_falls_back_to_generic_pov_name() {
        let decision = SecretDecision::PovEnvelope {
            known_to: Vec::new(),
            concealment_note: None,
        };
        let block = secret_in_play_block("a secret", &decision, None).unwrap();
        assert!(
            block.contains("Narration may carry the POV character's private awareness"),
            "generic fallback wording: {block}"
        );
    }
}

#[cfg(test)]
mod agency_history_tests {
    use super::*;

    fn protagonist() -> CharacterStateSummary {
        CharacterStateSummary {
            character_id: "character:iona".into(),
            name: "Iona".into(),
            summary: String::new(),
            role: "protagonist".into(),
            emotional_state: BTreeMap::new(),
            goals: Vec::new(),
            status: Vec::new(),
            notes: Vec::new(),
            emotional_profile: None,
            voice_profile: None,
        }
    }

    fn scene(scene_order: i32, prose: &str) -> Scene {
        let now = chrono::Utc::now();
        Scene {
            id: format!("scene:{scene_order}"),
            project_id: "project:test".into(),
            branch_id: "branch:test".into(),
            book_id: "book:test".into(),
            chapter_id: "chapter:test".into(),
            book_number: 1,
            chapter_number: 1,
            scene_order,
            full_text: prose.into(),
            summary: String::new(),
            content_rating: "general".into(),
            tone: None,
            draft_origin: None,
            created_at: now,
            updated_at: now,
            location_id: None,
            prose_revision: String::new(),
        }
    }

    #[test]
    fn agency_history_at_threshold_offers_an_optional_craft_question() {
        let scenes = vec![
            scene(1, "Iona warmed both hands on the cup."),
            scene(2, "Iona watched the clock."),
            scene(
                3,
                "Iona kept the letter in her coat. The wastebasket stayed empty.",
            ),
            scene(4, "Iona refused to sign."),
        ];
        let check = agency_check_from_scene_history(&scenes, &[protagonist()], 1, 1, 4);
        let json = serde_json::to_value(&check).unwrap();
        assert_eq!(json["protagonist_character_id"], "character:iona");
        assert_eq!(json["scenes_since_active_choice"], 3);
        assert_eq!(json["needs_active_choice"], true);
        let warning = json["warning"].as_str().expect("optional craft question");
        for cue in [
            "keyword scan",
            "3 scenes",
            "Iona",
            "If it fits",
            "refusal",
            "consequence",
            "planned pause",
            "?",
        ] {
            assert!(warning.contains(cue), "missing {cue:?} from {warning:?}");
        }
        assert!(!warning.contains("costly decision"), "{warning}");
    }

    #[test]
    fn agency_history_markdown_describes_the_signal_as_a_scan() {
        let scenes = vec![
            scene(1, "Iona warmed both hands on the cup."),
            scene(2, "Iona watched the clock."),
            scene(3, "Iona kept the letter in her coat."),
        ];
        let check = agency_check_from_scene_history(&scenes, &[protagonist()], 1, 1, 4);
        let markdown = format!(
            "{}\n{}",
            format_scene_context_agency_warning_markdown(&check),
            format_scene_context_agency_check_markdown(&check)
        );
        assert!(markdown.contains("Optional agency check"), "{markdown}");
        assert!(markdown.contains("keyword match: 3"), "{markdown}");
        assert!(!markdown.contains("Needs active choice"), "{markdown}");
    }

    #[test]
    fn agency_history_stays_quiet_below_threshold_or_after_recent_choice() {
        let characters = [protagonist()];
        let scenes = vec![
            scene(1, "Iona watched the clock."),
            scene(2, "Iona warmed both hands on the cup."),
            scene(3, "Iona refused to sign."),
            scene(4, "Iona kept the letter in her coat."),
        ];
        for (current_order, expected_count) in [(3, 2), (5, 1)] {
            let check = agency_check_from_scene_history(&scenes, &characters, 1, 1, current_order);
            assert_eq!(check.scenes_since_active_choice, expected_count);
            assert!(!check.needs_active_choice);
            assert_eq!(check.warning, None);
        }
    }
}

#[cfg(test)]
mod promise_timing_tests {
    use super::*;

    fn placement(book: i32, chapter: i32, scene: i32) -> StoredStoryPlacement {
        StoredStoryPlacement {
            book_number: book,
            chapter_number: chapter,
            scene_order: Some(scene),
            note: None,
        }
    }

    fn promise(
        status: &str,
        planted: StoredStoryPlacement,
        payoff: Option<StoredStoryPlacement>,
    ) -> NarrativePromise {
        let now = chrono::Utc::now();
        NarrativePromise {
            id: "narrative_promise:test".to_string(),
            project_id: "project:test".to_string(),
            branch_id: "branch:test".to_string(),
            promise_type: "setup".to_string(),
            description: "a test promise".to_string(),
            status: status.to_string(),
            status_history: Vec::new(),
            planted_at: planted,
            planned_payoff: payoff,
            notes: Vec::new(),
            archived_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    #[test]
    fn planted_promise_does_not_flag_after_a_few_scene_steps() {
        // Regression for the ~100x unit bug: planted b1/ch1, cursor b1/ch1/scene5
        // must read as 0 chapters elapsed and stay on "watch".
        let p = promise("planted", placement(1, 1, 0), None);
        let verdict = promise_timing_verdict(&p, story_index(1, 1, 5));
        assert_eq!(verdict.chapters_since_plant, 0);
        assert_eq!(verdict.urgency, PromiseUrgency::Watch);
    }

    #[test]
    fn long_arc_with_distant_payoff_progresses_watch_soon_due() {
        let p = promise("planted", placement(1, 1, 0), Some(placement(1, 50, 0)));
        assert_eq!(
            promise_timing_verdict(&p, story_index(1, 5, 0)).urgency,
            PromiseUrgency::Watch
        );
        assert_eq!(
            promise_timing_verdict(&p, story_index(1, 49, 0)).urgency,
            PromiseUrgency::Soon
        );
        assert_eq!(
            promise_timing_verdict(&p, story_index(1, 50, 0)).urgency,
            PromiseUrgency::Due
        );
    }

    #[test]
    fn promise_well_past_payoff_is_overdue_with_chapter_count() {
        let p = promise("reinforced", placement(1, 1, 0), Some(placement(1, 10, 0)));
        let verdict = promise_timing_verdict(&p, story_index(1, 14, 0));
        assert_eq!(verdict.urgency, PromiseUrgency::Overdue);
        assert_eq!(verdict.overdue_by_chapters, 4);
    }

    #[test]
    fn resolved_promise_never_flags() {
        let p = promise("paid_off", placement(1, 1, 0), Some(placement(1, 10, 0)));
        let verdict = promise_timing_verdict(&p, story_index(5, 0, 0));
        assert_eq!(verdict.urgency, PromiseUrgency::Resolved);
    }

    #[test]
    fn unscheduled_promise_uses_chapter_scaled_fallback() {
        // No declared payoff: stays "watch" through the early chapters and only
        // ages into "soon"/"overdue" on a chapter scale, not a scene-step scale.
        let p = promise("planted", placement(1, 1, 0), None);
        assert_eq!(
            promise_timing_verdict(&p, story_index(1, 4, 0)).urgency,
            PromiseUrgency::Watch
        );
        assert_eq!(
            promise_timing_verdict(
                &p,
                story_index(1, 1 + PROMISE_PLANTED_SOON_CHAPTERS as i32, 0)
            )
            .urgency,
            PromiseUrgency::Soon
        );
        assert_eq!(
            promise_timing_verdict(
                &p,
                story_index(1, 1 + PROMISE_PLANTED_OVERDUE_CHAPTERS as i32, 0)
            )
            .urgency,
            PromiseUrgency::Overdue
        );
    }

    #[test]
    fn story_index_no_longer_collides_across_book_boundary_within_radix() {
        // Old packing collided: story_index(1,100,0) == story_index(2,0,0).
        assert_ne!(story_index(1, 100, 0), story_index(2, 0, 0));
        // The whole in-radix range of book 1 stays strictly below book 2.
        assert!(
            story_index(1, (CHAPTER_RADIX - 1) as i32, (SCENE_RADIX - 1) as i32)
                < story_index(2, 0, 0)
        );
    }
}

#[cfg(test)]
mod contradiction_tests {
    use super::*;

    fn cand(
        id: &str,
        value: &str,
        from: Option<i64>,
        until: Option<i64>,
        supersedes: Option<&str>,
    ) -> ContradictionCandidate {
        ContradictionCandidate {
            id: id.to_string(),
            key: "character:c1:eye_color".to_string(),
            value: value.to_string(),
            from_index: from,
            until_index: until,
            supersedes: supersedes.map(|s| s.to_string()),
        }
    }

    #[test]
    fn unbounded_facts_with_different_values_conflict() {
        let candidates = vec![
            cand("a", "blue", None, None, None),
            cand("b", "brown", None, None, None),
        ];
        let found = detect_fact_contradictions(&candidates);
        assert_eq!(found.len(), 1);
        assert_eq!(
            found[0].values,
            vec!["blue".to_string(), "brown".to_string()]
        );
    }

    #[test]
    fn disjoint_validity_windows_do_not_conflict() {
        // A holds [day1, day10); B holds [day10, day20): adjacent, no overlap —
        // legitimate evolving state, must NOT be flagged.
        let candidates = vec![
            cand("a", "captain", Some(1), Some(10), None),
            cand("b", "major", Some(10), Some(20), None),
        ];
        assert!(detect_fact_contradictions(&candidates).is_empty());
    }

    #[test]
    fn overlapping_validity_windows_conflict() {
        let candidates = vec![
            cand("a", "captain", Some(1), Some(20), None),
            cand("b", "major", Some(10), Some(30), None),
        ];
        assert_eq!(detect_fact_contradictions(&candidates).len(), 1);
    }

    #[test]
    fn superseding_fact_does_not_conflict() {
        let candidates = vec![
            cand("old", "blue", None, None, None),
            cand("new", "brown", None, None, Some("old")),
        ];
        assert!(detect_fact_contradictions(&candidates).is_empty());
    }

    #[test]
    fn identical_values_never_conflict() {
        let candidates = vec![
            cand("a", "blue", None, None, None),
            cand("b", "blue", None, None, None),
        ];
        assert!(detect_fact_contradictions(&candidates).is_empty());
    }

    #[test]
    fn single_fact_does_not_conflict() {
        assert!(detect_fact_contradictions(&[cand("a", "blue", None, None, None)]).is_empty());
    }
}

#[cfg(test)]
mod book_digest_tests {
    use super::*;

    #[test]
    fn synopsis_joins_all_chapters_under_cap() {
        let parts = vec![(1, "setup".to_string()), (2, "rising".to_string())];
        let (synopsis, truncated) = build_book_synopsis(&parts, 1000);
        assert!(!truncated);
        assert!(synopsis.contains("Ch 1: setup"));
        assert!(synopsis.contains("Ch 2: rising"));
    }

    #[test]
    fn synopsis_keeps_recent_chapters_over_cap() {
        let parts: Vec<(i32, String)> = (1..=10)
            .map(|n| (n, format!("event number {n} occurs here")))
            .collect();
        let (synopsis, truncated) = build_book_synopsis(&parts, 90);
        assert!(truncated, "should report truncation");
        assert!(
            synopsis.contains("omitted"),
            "should identify omitted chapters"
        );
        assert!(synopsis.contains("Ch 10:"), "most recent chapter retained");
        assert!(
            !synopsis.contains("Ch 1:"),
            "oldest chapter dropped under cap"
        );
        assert!(synopsis.len() <= 90, "synopsis stays within the char cap");
    }
}

#[cfg(test)]
mod open_threads_tests {
    use super::*;

    fn placement(book: i32, chapter: i32, scene: i32) -> StoredStoryPlacement {
        StoredStoryPlacement {
            book_number: book,
            chapter_number: chapter,
            scene_order: Some(scene),
            note: None,
        }
    }

    fn promise(id: &str, status: &str, description: &str) -> NarrativePromise {
        let now = chrono::Utc::now();
        NarrativePromise {
            id: id.to_string(),
            project_id: "project:test".to_string(),
            branch_id: "branch:test".to_string(),
            promise_type: "setup".to_string(),
            description: description.to_string(),
            status: status.to_string(),
            status_history: Vec::new(),
            planted_at: placement(1, 1, 0),
            planned_payoff: None,
            notes: Vec::new(),
            archived_at: None,
            created_at: now,
            updated_at: now,
        }
    }

    fn conflict(id: &str, name: &str, deliver_done: bool) -> Conflict {
        let now = chrono::Utc::now();
        Conflict {
            id: id.to_string(),
            project_id: "project:test".to_string(),
            branch_id: "branch:test".to_string(),
            name: name.to_string(),
            normalized_name: name.to_ascii_lowercase(),
            conflict_type: "external".to_string(),
            stakes: "everything".to_string(),
            escalation_stages: Vec::new(),
            expected_total_cycles: None,
            try_fail_cycles: Vec::new(),
            stated_consequences: vec![crate::sqlite::json_records::StoredStatedConsequence {
                description: "a stated cost".to_string(),
                stated_at: None,
                must_demonstrate_by: None,
                delivered: deliver_done,
            }],
            resolution_summary: None,
            notes: None,
            archived_at: None,
            created_at: now,
            updated_at: now,
            escalation_demonstrated: Vec::new(),
        }
    }

    fn plot_line(id: &str, name: &str, status: &str) -> PlotLine {
        let now = chrono::Utc::now();
        PlotLine {
            id: id.to_string(),
            project_id: "project:test".to_string(),
            branch_id: "branch:test".to_string(),
            name: name.to_string(),
            normalized_name: name.to_ascii_lowercase(),
            plot_type: "main".to_string(),
            summary: "a plot".to_string(),
            status: status.to_string(),
            convergence_points: Vec::new(),
            notes: None,
            archived_at: None,
            created_at: now,
            updated_at: now,
            connected_conflict_ids: Vec::new(),
            connected_theme_ids: Vec::new(),
        }
    }

    #[test]
    fn collects_unresolved_threads_with_kind_prefixes() {
        let threads = build_open_threads(
            &[promise(
                "narrative_promise:p1",
                "active",
                "the missing heir returns",
            )],
            &[conflict("conflict:c1", "Siege of Ash", false)],
            &[plot_line("plot_line:pl1", "The Rebellion", "developing")],
            story_index(1, 5, 0),
        );
        assert_eq!(threads.len(), 3, "one entry per unresolved thread");
        assert!(
            threads
                .iter()
                .any(|t| t.starts_with("promise:") && t.contains("the missing heir returns")),
            "promise entry present: {threads:?}"
        );
        assert!(
            threads
                .iter()
                .any(|t| t.starts_with("conflict:") && t.contains("Siege of Ash")),
            "conflict entry present: {threads:?}"
        );
        assert!(
            threads
                .iter()
                .any(|t| t.starts_with("plot:") && t.contains("The Rebellion")),
            "plot entry present: {threads:?}"
        );
    }

    #[test]
    fn resolved_threads_are_excluded() {
        // Paid-off/abandoned promise, delivered consequence, complete plot line.
        let threads = build_open_threads(
            &[
                promise("narrative_promise:p1", "paid_off", "resolved promise"),
                promise("narrative_promise:p2", "abandoned", "dropped promise"),
            ],
            &[conflict("conflict:c1", "Done Conflict", true)],
            &[plot_line("plot_line:pl1", "Finished Line", "complete")],
            story_index(1, 5, 0),
        );
        assert!(threads.is_empty(), "no open threads: {threads:?}");
    }

    #[test]
    fn conflict_with_any_undelivered_consequence_is_open() {
        let now = chrono::Utc::now();
        let mut c = conflict("conflict:c1", "Mixed", true);
        c.stated_consequences
            .push(crate::sqlite::json_records::StoredStatedConsequence {
                description: "an undelivered cost".to_string(),
                stated_at: None,
                must_demonstrate_by: None,
                delivered: false,
            });
        c.updated_at = now;
        let threads = build_open_threads(&[], &[c], &[], story_index(1, 5, 0));
        assert_eq!(threads.len(), 1, "still open due to undelivered cost");
    }

    #[test]
    fn deterministic_order_promises_by_urgency_then_id_then_conflicts_then_plots() {
        // Two promises: p_overdue (overdue) should sort ahead of p_watch (watch).
        let mut overdue = promise("narrative_promise:z_overdue", "planted", "overdue one");
        overdue.planted_at = placement(1, 1, 0);
        overdue.planned_payoff = Some(placement(1, 2, 0));
        let mut watch = promise("narrative_promise:a_watch", "planted", "watch one");
        watch.planted_at = placement(1, 1, 0);
        watch.planned_payoff = Some(placement(1, 50, 0));
        let current = story_index(1, 10, 0);

        let a = build_open_threads(
            &[watch.clone(), overdue.clone()],
            &[conflict("conflict:c1", "Cee", false)],
            &[plot_line("plot_line:pl1", "Pee", "developing")],
            current,
        );
        // Reverse input order → identical output (sort is stable/deterministic).
        let b = build_open_threads(
            &[overdue, watch],
            &[conflict("conflict:c1", "Cee", false)],
            &[plot_line("plot_line:pl1", "Pee", "developing")],
            current,
        );
        assert_eq!(a, b, "byte-identical regardless of input order");
        // Overdue promise before watch promise; both before conflict; conflict before plot.
        let idx = |needle: &str| a.iter().position(|t| t.contains(needle)).unwrap();
        assert!(idx("overdue one") < idx("watch one"));
        assert!(idx("watch one") < idx("Cee"));
        assert!(idx("Cee") < idx("Pee"));
    }

    #[test]
    fn caps_at_twelve_entries() {
        let promises: Vec<NarrativePromise> = (0..20)
            .map(|n| promise(&format!("narrative_promise:p{n:02}"), "active", "a promise"))
            .collect();
        let threads = build_open_threads(&promises, &[], &[], story_index(1, 5, 0));
        assert_eq!(threads.len(), 12, "capped at 12 entries");
    }

    #[test]
    fn thread_description_truncated_to_eighty_chars_char_safe() {
        // 100 em-dashes (multibyte) — truncation must land on a char boundary.
        let long = "—".repeat(100);
        let threads = build_open_threads(
            &[promise("narrative_promise:p1", "active", &long)],
            &[],
            &[],
            story_index(1, 5, 0),
        );
        assert_eq!(threads.len(), 1);
        // The rendered name portion holds at most 80 chars of the description.
        let entry = &threads[0];
        assert!(entry.is_char_boundary(0));
        // Whole string is valid UTF-8 by construction; count em-dashes retained.
        let dashes = entry.chars().filter(|c| *c == '—').count();
        assert!(
            dashes <= 80,
            "at most 80 description chars retained: {dashes}"
        );
        assert!(dashes >= 1, "some description retained");
    }

    #[test]
    fn render_segment_stays_within_cap_and_truncates_threads_first() {
        let threads: Vec<String> = (0..15)
            .map(|n| {
                format!("promise: a fairly long open thread description number {n:02} (watch)")
            })
            .collect();
        let segment = render_open_threads_segment(&threads, 120);
        assert!(
            segment.len() <= 120,
            "segment within cap: {}",
            segment.len()
        );
        assert!(segment.starts_with("Open threads:"), "labelled: {segment}");
    }

    #[test]
    fn render_segment_empty_when_no_threads() {
        assert!(render_open_threads_segment(&[], 700).is_empty());
    }

    #[test]
    fn render_segment_char_boundary_safe_with_multibyte() {
        // Force a truncation boundary inside a run of em-dashes.
        let threads = vec![format!("promise: {} (watch)", "—".repeat(200))];
        let segment = render_open_threads_segment(&threads, 40);
        // Must be valid UTF-8 and within the cap.
        assert!(segment.chars().count() <= 40 || segment.len() <= 40 * 4);
        assert!(segment.len() <= 40, "byte cap respected: {}", segment.len());
    }
}

#[cfg(test)]
mod intensity_trend_expectation_tests {
    use super::*;
    use crate::sqlite::json_records::StoredIntensityPoint;

    fn means(entries: &[((i32, i32), f64)]) -> std::collections::BTreeMap<(i32, i32), f64> {
        entries.iter().copied().collect()
    }

    fn point(position: f64, intensity: f64) -> StoredIntensityPoint {
        StoredIntensityPoint {
            position,
            intensity,
        }
    }

    /// Interpolation correctness: points at 0.0→0.2 and 1.0→0.9, drafting
    /// chapter 5 of 10 (position 0.5) → expected 0.55, appended to the trend.
    #[test]
    fn interpolates_expectation_between_two_points() {
        let m = means(&[((1, 1), 0.4), ((1, 2), 0.5), ((1, 3), 0.6)]);
        let points = vec![point(0.0, 0.2), point(1.0, 0.9)];
        let directive =
            realized_intensity_trend_directive(&m, 1, 5, &points, Some(10)).expect("directive");
        assert!(
            directive.contains("curve expects 0.55 here"),
            "expected interpolated 0.55 clause: {directive}"
        );
    }

    /// A single intensity point yields no expectation clause (needs ≥2).
    #[test]
    fn single_point_yields_no_expectation_clause() {
        let m = means(&[((1, 1), 0.4), ((1, 2), 0.5)]);
        let points = vec![point(0.5, 0.5)];
        let directive =
            realized_intensity_trend_directive(&m, 1, 3, &points, Some(10)).expect("directive");
        assert!(
            !directive.contains("curve expects"),
            "single point must not emit an expectation clause: {directive}"
        );
    }

    /// No intensity points → the directive is exactly the without-expectation
    /// form (unchanged from the pre-V0022 behavior).
    #[test]
    fn no_points_leaves_directive_unchanged() {
        let m = means(&[((1, 1), 0.4), ((1, 2), 0.5)]);
        let with_none =
            realized_intensity_trend_directive(&m, 1, 3, &[], Some(10)).expect("directive");
        assert!(
            !with_none.contains("curve expects"),
            "no points must not emit an expectation clause: {with_none}"
        );
        assert!(with_none.starts_with("Realized intensity over the latest 2 measured chapters"));
    }

    /// Denominator underivable (no max chapter) → no expectation clause even
    /// with ≥2 points.
    #[test]
    fn missing_denominator_yields_no_clause() {
        let m = means(&[((1, 1), 0.4), ((1, 2), 0.5)]);
        let points = vec![point(0.0, 0.2), point(1.0, 0.9)];
        let directive =
            realized_intensity_trend_directive(&m, 1, 3, &points, None).expect("directive");
        assert!(
            !directive.contains("curve expects"),
            "no denominator must not emit an expectation clause: {directive}"
        );
    }

    /// Position past the last point clamps to the nearest (last) point.
    #[test]
    fn position_clamps_to_nearest_point_outside_range() {
        let m = means(&[((1, 8), 0.4)]);
        let points = vec![point(0.0, 0.2), point(0.5, 0.6)];
        // chapter 9 of 10 → position 0.9, past the last point (0.5) → clamp 0.6.
        let directive =
            realized_intensity_trend_directive(&m, 1, 9, &points, Some(10)).expect("directive");
        assert!(
            directive.contains("curve expects 0.60 here"),
            "position past range clamps to nearest point: {directive}"
        );
    }
}

#[cfg(test)]
mod briefing_trim_tests {
    use super::*;

    fn summary(chapter_number: i32) -> ChapterSummaryBriefing {
        ChapterSummaryBriefing {
            book_number: 1,
            chapter_number,
            summary: format!("Chapter {chapter_number} happened."),
            key_events: Vec::new(),
            character_changes: Vec::new(),
            relationship_shifts: Vec::new(),
            arc_advances: Vec::new(),
            promise_events: Vec::new(),
        }
    }

    /// Defect item 9: budget trims cleared the whole recent-summaries list, so
    /// the re-rendered briefing claimed "None recorded before this chapter"
    /// even though the preceding chapter's summary row existed. A trim must
    /// keep the single most recent summary (the list arrives newest-first).
    #[test]
    fn budget_trim_keeps_the_most_recent_chapter_summary() {
        let mut canonical_facts = Vec::new();
        let mut continuity_sheets = Vec::new();
        let mut recent = vec![summary(11), summary(10), summary(9)];
        let mut chapter_outline = None;
        let mut book_outline = None;
        let mut chapter_plan = None;
        let mut active_threads = Vec::new();
        let mut scene_context = None;

        apply_chapter_briefing_bundle_trims(
            &["recent_chapter_summaries".to_string()],
            &mut canonical_facts,
            &mut continuity_sheets,
            &mut recent,
            &mut chapter_outline,
            &mut book_outline,
            &mut chapter_plan,
            &mut active_threads,
            &mut scene_context,
        );

        assert_eq!(
            recent.iter().map(|s| s.chapter_number).collect::<Vec<_>>(),
            vec![11],
            "the immediately preceding chapter's summary must survive a budget trim"
        );
    }
}
