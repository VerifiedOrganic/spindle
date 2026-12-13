use super::*;
use spindle_core::models::MergeBranchInput;

#[path = "merge_tests.rs"]
mod merge_tests;
#[path = "restore_tests.rs"]
mod restore_tests;
#[path = "search_tests.rs"]
mod search_tests;

#[tokio::test]
async fn phase_four_validator_context_uses_requested_branch_not_active_branch() {
    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "branch-context".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "branch isolation".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    svc.create_world_rule(CreateWorldRuleInput {
        project_id: project.project_id.clone(),
        rule_name: "main-only rule".to_string(),
        rule_type: "magic".to_string(),
        description: "This rule belongs to main.".to_string(),
        scan_pattern: Some("main-only".to_string()),
        relevance_tags: Vec::new(),
        established_in: None,
    })
    .await
    .unwrap();
    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "feature".to_string(),
            branch_type: "experiment".to_string(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();
    svc.create_world_rule(CreateWorldRuleInput {
        project_id: project.project_id.clone(),
        rule_name: "feature-only rule".to_string(),
        rule_type: "magic".to_string(),
        description: "This rule belongs to the feature branch.".to_string(),
        scan_pattern: Some("feature-only".to_string()),
        relevance_tags: Vec::new(),
        established_in: None,
    })
    .await
    .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: project.branch_id.clone(),
    })
    .await
    .unwrap();

    let context = svc
        .build_phase_four_validator_context(&project.project_id, &feature.branch_id, &[])
        .await
        .unwrap();
    let rule_names = context
        .world_rules
        .into_iter()
        .map(|rule| rule.rule_name)
        .collect::<Vec<_>>();

    assert_eq!(
        rule_names,
        vec![
            "feature-only rule".to_string(),
            "main-only rule".to_string()
        ]
    );

    let main_context = svc
        .build_phase_four_validator_context(&project.project_id, &project.branch_id, &[])
        .await
        .unwrap();
    let main_rule_names = main_context
        .world_rules
        .into_iter()
        .map(|rule| rule.rule_name)
        .collect::<Vec<_>>();
    assert_eq!(main_rule_names, vec!["main-only rule".to_string()]);
}

#[tokio::test]
async fn get_writer_state_aggregates_current_branch() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterStatePatch, CharacterVoiceProfileData,
        ContentRating, CreateCharacterInput, GetWriterStateInput, SaveSceneDraftInput,
        WriterIntent,
    };

    let (_tmp, svc) = fresh_service().await;

    // Project + 1 character + 1 saved scene on chapter 1.
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Wardens".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Oathbound wardens fail.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    svc.create_character(CreateCharacterInput {
        aliases: Vec::new(),
        project_id: proj.project_id.clone(),
        name: "Mara".into(),
        summary: "Warden of the Ash Gate.".into(),
        role: "protagonist".into(),
        realm: None,
        voice_profile: CharacterVoiceProfileData {
            tone: None,
            vocabulary: Vec::new(),
            sentence_structure: Vec::new(),
            tics: Vec::new(),
            forbidden_words: Vec::new(),
            example_lines: Vec::new(),
            established_in_scene_id: None,
            updated_at: None,
        },
        emotional_profile: CharacterEmotionalProfileData {
            base_emotions: std::collections::BTreeMap::new(),
            suppressed: Vec::new(),
            triggers: Vec::new(),
            defense_mechanisms: Vec::new(),
            flex_range: None,
        },
        initial_state: Some(CharacterStatePatch {
            emotional_state: std::collections::BTreeMap::new(),
            goals: None,
            status: Some(vec!["holding the gate".into()]),
            notes: None,
            source_summary: None,
        }),
    })
    .await
    .unwrap();

    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "Mara stood at the Ash Gate.".into(),
        summary: "Mara holds the gate".into(),
        content_rating: ContentRating::General,
        tone: Some("grim".into()),
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    // No branch / cursor / format supplied — defaults exercise the
    // active-branch resolution, cursor-from-last-scene fallback, and
    // markdown budget enforcement together.
    let state = svc
        .get_writer_state(GetWriterStateInput {
            project_id: proj.project_id.clone(),
            branch_id: None,
            at_scene_id: None,
            format: None,
            budget_tokens: None,
            include_subjects: None,
            include_recent_activity: None,
            recent_activity_limit: None,
        })
        .await
        .unwrap();

    assert_eq!(state.current.project.project_id, proj.project_id);
    assert_eq!(state.current.branch.branch_id, proj.branch_id);
    assert!(state.current.branch.is_active);
    let scene = state
        .current
        .scene
        .expect("cursor scene resolves from last scene");
    assert_eq!(scene.book_number, 1);
    assert_eq!(scene.chapter_number, 1);
    assert_eq!(scene.scene_order, 1);
    assert_eq!(state.current.intent, WriterIntent::Drafting);

    // Character snapshot present and includes the initial status patch.
    assert_eq!(state.subjects.len(), 1);
    assert_eq!(state.subjects[0].subject.name, "Mara");
    assert_eq!(
        state.subjects[0].status,
        vec!["holding the gate".to_string()]
    );

    // Bundle summary populated by enforce_writer_state_budget.
    assert!(state.bundle_summary.estimated_tokens > 0);
    assert_eq!(state.bundle_summary.token_budget, Some(8000));
    assert!(
        state
            .bundle_summary
            .included_sections
            .iter()
            .any(|s| s == "current")
    );

    // No scene_source_link rows were created in this fixture, so
    // SourceBridge divergence detection has nothing to report.
    assert!(state.unsynced_local_files.is_empty());
    assert!(state.drift_warnings.is_empty());

    let envelope = svc
        .get_writer_state_envelope(GetWriterStateInput {
            project_id: proj.project_id.clone(),
            branch_id: None,
            at_scene_id: None,
            format: None,
            budget_tokens: None,
            include_subjects: None,
            include_recent_activity: None,
            recent_activity_limit: None,
        })
        .await
        .unwrap();
    assert_eq!(envelope.current.project.project_id, proj.project_id);
    assert!(
        envelope
            .writer_state_markdown
            .as_deref()
            .is_some_and(|markdown| markdown.contains("# Writer state")),
        "public envelope should include markdown when requested/defaulted"
    );
}

#[tokio::test]
async fn diff_branches_reports_scene_modifications() {
    use spindle_core::models::{
        ContentRating, CreateBranchInput, DiffBranchesInput, SaveSceneDraftInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Diff".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "Original prose.".into(),
        summary: "original".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: proj.project_id.clone(),
            parent_branch_id: None,
            name: "feature".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "Revised prose with different content.".into(),
        summary: "revised".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let out = svc
        .diff_branches(DiffBranchesInput {
            project_id: proj.project_id.clone(),
            base_branch_id: proj.branch_id.clone(),
            compare_branch_id: feature.branch_id.clone(),
        })
        .await
        .unwrap();

    assert_eq!(out.scene_diffs.len(), 1);
    let diff = &out.scene_diffs[0];
    assert_eq!(diff.change_type, "modified");
    assert_eq!(diff.base_summary.as_deref(), Some("original"));
    assert_eq!(diff.compare_summary.as_deref(), Some("revised"));
    assert!(out.narrative_impact_summary.contains("1 scene changes"));
}

#[tokio::test]
async fn generate_alternatives_creates_branches_and_restores_active() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating,
        CreateCharacterInput, CreateLocationInput, GenerateAlternativesInput, SaveSceneDraftInput,
        WorldStateInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "AltGen".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Wardens hold the line.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "Warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();
    let gate = svc
        .create_location(CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A blackened wall.".into(),
            initial_state: WorldStateInput {
                controlling_faction: None,
                status: None,
                prosperity: None,
                stability: None,
                threat_level: None,
                sensory_details: Vec::new(),
            },
        })
        .await
        .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "Mara stood at the gate.".into(),
        summary: "stage".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let out = svc
        .generate_alternatives(GenerateAlternativesInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            character_ids: vec![mara.character_id.clone()],
            location_id: gate.location_id.clone(),
            alternatives: Some(2),
            variation_strategy: "approach".into(),
        })
        .await
        .unwrap();

    assert_eq!(out.alternatives.len(), 2);
    assert!(
        out.alternatives[0]
            .branch_name
            .starts_with("alt-approach-1-1-")
    );
    assert_eq!(out.alternatives[0].variation_strategy, "approach");

    // Active branch must be restored to the original (project's main).
    let active_after = svc
        .repository()
        .get_active_branch(&proj.project_id)
        .await
        .unwrap();
    assert_eq!(active_after.id, proj.branch_id);
}

/// `merge_branch` fast-forwards a feature branch onto the project's
/// main when there are no conflicts, and reports a conflict when the
/// target's existing scene has been edited after the source branch
/// diverged.
///
/// Per-project main lookup (Risk #6): the test omits
/// `target_branch_id` so the service must default to the project's
/// per-project `main` branch by name (NOT by the SurrealDB-era
/// singleton). The merged scene must land on the project's actual
/// main branch id.
#[tokio::test]
async fn merge_branch_fast_forwards_into_main_when_no_conflicts() {
    use spindle_core::models::{
        ContentRating, CreateBranchInput, MergeBranchInput, SaveSceneDraftInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Merge".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    // Feature branch off main, switch into it, write a brand-new scene
    // at a position main doesn't have. Switching back to main keeps the
    // feature branch's scene isolated.
    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: proj.project_id.clone(),
            parent_branch_id: None,
            name: "feature-alt".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "feature: oath sworn at the wall.".into(),
        summary: "feature 1.1.1".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: proj.branch_id.clone(),
    })
    .await
    .unwrap();

    // Merge feature → (defaulted-to-main). No target_branch_id supplied:
    // the service must resolve main by name on the per-project schema.
    let merged = svc
        .merge_branch(MergeBranchInput {
            project_id: proj.project_id.clone(),
            source_branch_id: feature.branch_id.clone(),
            target_branch_id: None,
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(
        !merged.has_conflicts,
        "no conflicts when target has no scene at this position"
    );
    assert_eq!(merged.applied_scenes, 1);
    assert_eq!(
        merged.target_branch_id, proj.branch_id,
        "default target resolves to the project's per-project main branch"
    );

    // Main now holds the merged scene.
    let main_scenes = svc
        .repository()
        .list_scenes_by_project_and_branch(&proj.project_id, &proj.branch_id)
        .await
        .unwrap();
    let merged_scene = main_scenes
        .iter()
        .find(|s| (s.book_number, s.chapter_number, s.scene_order) == (1, 1, 1))
        .expect("merged scene present on main");
    assert_eq!(merged_scene.summary, "feature 1.1.1");
    assert_eq!(merged_scene.branch_id, proj.branch_id);
}

/// Conflict detection: if main is edited at a position AFTER the
/// feature branch diverged, merging the feature branch's edit at that
/// position reports a conflict (target wasn't merged, source row is
/// dropped from the mergeable set).
#[tokio::test]
async fn merge_branch_reports_conflict_when_target_edited_after_divergence() {
    use spindle_core::models::{
        ContentRating, CreateBranchInput, MergeBranchInput, SaveSceneDraftInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Merge Conflict".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    // Baseline scene on main, then feature branch (so source.created_at
    // > target.updated_at for the baseline scene — that one is safe).
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "main v1: gate stands.".into(),
        summary: "main v1".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    // Brief pause so the next branch's created_at is strictly later
    // than main's baseline scene's updated_at (microsecond precision).
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;

    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: proj.project_id.clone(),
            parent_branch_id: None,
            name: "feature-conflict".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();

    // Now main edits the scene at (1,1,1) — strictly after feature's
    // created_at. The feature branch will see this as a conflict.
    tokio::time::sleep(std::time::Duration::from_millis(5)).await;
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "main v2: gate cracks.".into(),
        summary: "main v2".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    // Switch into feature and write a conflicting edit at (1,1,1).
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "feature: gate held under siege.".into(),
        summary: "feature 1.1.1".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: proj.branch_id.clone(),
    })
    .await
    .unwrap();

    let merged = svc
        .merge_branch(MergeBranchInput {
            project_id: proj.project_id.clone(),
            source_branch_id: feature.branch_id.clone(),
            target_branch_id: None,
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(merged.has_conflicts);
    assert_eq!(merged.conflicts.len(), 1);
    assert_eq!(merged.conflicts[0].book_number, 1);
    assert_eq!(merged.conflicts[0].chapter_number, 1);
    assert_eq!(merged.conflicts[0].scene_order, 1);
    assert_eq!(
        merged.applied_scenes, 0,
        "conflicting scene is dropped from the mergeable set"
    );

    // Main still has the v2 edit — merge did not overwrite a conflict.
    let main_scenes = svc
        .repository()
        .list_scenes_by_project_and_branch(&proj.project_id, &proj.branch_id)
        .await
        .unwrap();
    let main_scene = main_scenes
        .iter()
        .find(|s| (s.book_number, s.chapter_number, s.scene_order) == (1, 1, 1))
        .unwrap();
    assert_eq!(main_scene.summary, "main v2");
}

/// `select_alternative` merges the alternative branch into the
/// project's main and switches the active branch onto main. Verifies
/// the per-project main lookup (Risk #6) — the post-merge
/// switch_active_branch call must target the project's actual main
/// branch id, not the SurrealDB-era singleton.
#[tokio::test]
async fn select_alternative_promotes_branch_and_switches_active_to_main() {
    use spindle_core::models::{
        ContentRating, CreateBranchInput, SaveSceneDraftInput, SelectAlternativeInput,
        SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Select".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    // Feature branch with a unique scene at (1,1,1).
    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: proj.project_id.clone(),
            parent_branch_id: None,
            name: "feature-pick".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "feature pick: gate held.".into(),
        summary: "feature picked".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    // Run select_alternative from the feature branch (active branch is
    // feature). After the call, active branch must be main again.
    let out = svc
        .select_alternative(SelectAlternativeInput {
            project_id: proj.project_id.clone(),
            branch_id: feature.branch_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(out.selected_branch_id, feature.branch_id);
    assert_eq!(out.target_branch_id, proj.branch_id);
    assert_eq!(out.merge_type, "fast_forward");

    // Active branch is now the project's main, NOT the singleton.
    let active = svc
        .repository()
        .get_active_branch(&proj.project_id)
        .await
        .unwrap();
    assert_eq!(active.id, proj.branch_id);
    assert_eq!(active.name, "main");

    // The merged scene lives on main now.
    let main_scenes = svc
        .repository()
        .list_scenes_by_project_and_branch(&proj.project_id, &proj.branch_id)
        .await
        .unwrap();
    let merged = main_scenes
        .iter()
        .find(|s| (s.book_number, s.chapter_number, s.scene_order) == (1, 1, 1))
        .expect("alternative's scene now on main");
    assert_eq!(merged.summary, "feature picked");
}

/// End-to-end restore_save_point flow: create a project + character,
/// snapshot the branch via `create_save_point`, mutate the live state
/// (add a second character), then restore. The snapshot character must
/// survive; the post-snapshot mutation must be rolled back; and a
/// pre-restore backup save_point must be produced.
#[tokio::test]
async fn restore_save_point_rewinds_active_branch_to_snapshot() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, CreateCharacterInput,
        CreateSavePointInput, RestoreSavePointInput,
    };

    let (_tmp, svc) = fresh_service().await;

    let project = svc
        .create_project(CreateProjectInput {
            name: "RestoreSavePointFlow".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let empty_voice = CharacterVoiceProfileData {
        tone: None,
        vocabulary: Vec::new(),
        sentence_structure: Vec::new(),
        tics: Vec::new(),
        forbidden_words: Vec::new(),
        example_lines: Vec::new(),
        established_in_scene_id: None,
        updated_at: None,
    };
    let empty_emotional = CharacterEmotionalProfileData {
        base_emotions: std::collections::BTreeMap::new(),
        suppressed: Vec::new(),
        triggers: Vec::new(),
        defense_mechanisms: Vec::new(),
        flex_range: None,
    };
    // Initial character we want preserved across the restore.
    svc.create_character(CreateCharacterInput {
        aliases: Vec::new(),
        project_id: project.project_id.clone(),
        name: "Mara".into(),
        summary: "Survives.".into(),
        role: "protagonist".into(),
        realm: None,
        voice_profile: empty_voice.clone(),
        emotional_profile: empty_emotional.clone(),
        initial_state: None,
    })
    .await
    .unwrap();

    // Capture the save_point. This also writes the snapshot file +
    // sha256/record_count metadata via `persist_save_point_snapshot`.
    let sp = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "milestone-1".into(),
            description: None,
        })
        .await
        .unwrap();

    // Post-snapshot mutation: a second character that should NOT
    // survive the restore.
    svc.create_character(CreateCharacterInput {
        aliases: Vec::new(),
        project_id: project.project_id.clone(),
        name: "Ephemera".into(),
        summary: "Will vanish on restore.".into(),
        role: "antagonist".into(),
        realm: None,
        voice_profile: empty_voice.clone(),
        emotional_profile: empty_emotional.clone(),
        initial_state: None,
    })
    .await
    .unwrap();
    let pre = svc
        .repository
        .list_characters_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert_eq!(pre.len(), 2, "two characters before restore");

    // Restore.
    let out = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.project_id.clone(),
            save_point_id: sp.save_point_id.clone(),
        })
        .await
        .unwrap();

    assert_eq!(out.save_point_id, sp.save_point_id);
    assert_eq!(out.branch_id, project.branch_id);
    assert_eq!(out.status, "restored");
    assert!(
        out.backup_save_point_id.starts_with("save_point:"),
        "backup save_point id should be minted: got {}",
        out.backup_save_point_id
    );
    // The restored snapshot carried exactly one character row.
    assert!(out.restored_tables >= 1, "got {}", out.restored_tables);
    assert!(out.restored_records >= 1, "got {}", out.restored_records);

    // Post-condition: only the original character is on the branch.
    let post = svc
        .repository
        .list_characters_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert_eq!(post.len(), 1, "exactly the snapshot character remains");
    assert_eq!(post[0].name, "Mara");
}

#[tokio::test]
async fn merge_branch_carries_canonical_fact_canon() {
    use crate::sqlite::repository::CreateCanonicalFactParams;
    use spindle_core::models::{
        ContentRating, CreateBranchInput, MergeBranchInput, SaveSceneDraftInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "mergecf".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let main_branch = svc
        .repository()
        .get_active_branch(&proj.project_id)
        .await
        .unwrap();
    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: proj.project_id.clone(),
            name: "feature".into(),
            branch_type: "experiment".into(),
            description: None,
            parent_branch_id: Some(main_branch.id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "x".into(),
            summary: "s".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();
    // A branch-local canonical fact whose scene_id is a NOT NULL FK.
    svc.repository()
        .create_canonical_fact(CreateCanonicalFactParams {
            project_id: proj.project_id.clone(),
            branch_id: feature.branch_id.clone(),
            scene_id: Some(scene.scene_id.clone()),
            book_number: 1,
            chapter_number: 1,
            subject_table: "character".into(),
            subject_id: Some("character:mara".into()),
            predicate: "eye_color".into(),
            value_kind: "string".into(),
            value_text: Some("blue".into()),
            value_number: None,
            unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: "invariant".into(),
            valid_from: None,
            valid_until: None,
            legacy_untyped: false,
            secret: false,
            concealment_note: None,
        })
        .await
        .unwrap();

    svc.merge_branch(MergeBranchInput {
        project_id: proj.project_id.clone(),
        source_branch_id: feature.branch_id.clone(),
        target_branch_id: Some(main_branch.id.clone()),
        merge_type: "squash".into(),
    })
    .await
    .unwrap();

    let main_facts = svc
        .repository()
        .list_active_canonical_facts_by_project_and_branch(&proj.project_id, &main_branch.id)
        .await
        .unwrap();
    assert!(
        main_facts.iter().any(
            |f| f.predicate == "eye_color" && f.subject_id.as_deref() == Some("character:mara")
        ),
        "branch-local canonical fact must survive merge into main (count={})",
        main_facts.len()
    );
}

#[tokio::test]
async fn merge_branch_carries_quantity_canon() {
    use spindle_core::models::{
        CommitQuantityStateInput, CreateBranchInput, MergeBranchInput, QuantityBand,
        QuantityScheme, QuantityState, SetProjectQuantitySchemeInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "mergeqty".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let main_branch = svc
        .repository()
        .get_active_branch(&proj.project_id)
        .await
        .unwrap();
    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: proj.project_id.clone(),
            name: "feature".into(),
            branch_type: "experiment".into(),
            description: None,
            parent_branch_id: Some(main_branch.id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();

    // Declare a scheme and a stamped reading on the feature branch.
    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: proj.project_id.clone(),
        scheme: QuantityScheme {
            measure: "wealth".into(),
            denominations: Vec::new(),
            bands: vec![QuantityBand {
                name: "destitute".into(),
                lower_bound: None,
            }],
            max_band_jump: Some(1),
        },
    })
    .await
    .unwrap();
    svc.commit_quantity_state(CommitQuantityStateInput {
        project_id: proj.project_id.clone(),
        subject_table: "character".into(),
        subject_id: "character:mara".into(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            band: Some("destitute".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    svc.merge_branch(MergeBranchInput {
        project_id: proj.project_id.clone(),
        source_branch_id: feature.branch_id.clone(),
        target_branch_id: Some(main_branch.id.clone()),
        merge_type: "squash".into(),
    })
    .await
    .unwrap();

    // Both the scheme and the stamped state must now exist on main.
    assert!(
        svc.repository()
            .get_project_quantity_scheme(&proj.project_id, &main_branch.id, "wealth")
            .await
            .unwrap()
            .is_some(),
        "branch-local quantity scheme must survive merge into main"
    );
    let main_states = svc
        .repository()
        .list_quantity_states_by_project_and_branch(&proj.project_id, &main_branch.id)
        .await
        .unwrap();
    assert!(
        main_states
            .iter()
            .any(|s| s.subject_id == "character:mara"
                && s.state.band.as_deref() == Some("destitute")),
        "branch-local quantity state must survive merge into main (count={})",
        main_states.len()
    );
}

#[tokio::test]
async fn merge_branch_carries_world_rule_canon() {
    use spindle_core::models::{
        CreateBranchInput, CreateWorldRuleInput, MergeBranchInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "merge".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let main_branch = svc
        .repository()
        .get_active_branch(&proj.project_id)
        .await
        .unwrap();
    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: proj.project_id.clone(),
            name: "feature".into(),
            branch_type: "experiment".into(),
            description: None,
            parent_branch_id: Some(main_branch.id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: proj.project_id.clone(),
        branch_id: feature.branch_id.clone(),
    })
    .await
    .unwrap();
    // A branch-local world rule that today is dropped on merge.
    svc.create_world_rule(CreateWorldRuleInput {
        project_id: proj.project_id.clone(),
        rule_name: "Iron repels the fae".into(),
        rule_type: "magic".into(),
        description: "Cold iron burns fae flesh.".into(),
        scan_pattern: None,
        relevance_tags: Vec::new(),
        established_in: None,
    })
    .await
    .unwrap();

    svc.merge_branch(MergeBranchInput {
        project_id: proj.project_id.clone(),
        source_branch_id: feature.branch_id.clone(),
        target_branch_id: Some(main_branch.id.clone()),
        merge_type: "squash".into(),
    })
    .await
    .unwrap();

    let main_rules = svc
        .repository()
        .list_world_rules_by_project_and_branch(&proj.project_id, &main_branch.id)
        .await
        .unwrap();
    assert!(
        main_rules
            .iter()
            .any(|r| r.rule_name == "Iron repels the fae"),
        "branch-local world rule must survive merge into main: {:?}",
        main_rules.iter().map(|r| &r.rule_name).collect::<Vec<_>>()
    );
}

/// `scene_id` delete must never act on a row that is not on the active
/// branch — those are the alternative-branch rows the live run mistook
/// for duplicates, and active-branch tools have no business touching
/// them.
#[tokio::test]
async fn delete_scene_by_id_rejects_scene_on_another_branch() {
    use spindle_core::models::DeleteSceneInput;

    let (_tmp, svc, proj, spine_ids, alt_ids) = spine_chapter_with_unresolved_alternatives().await;

    let err = svc
        .delete_scene(DeleteSceneInput {
            project_id: proj.project_id.clone(),
            scene_id: Some(alt_ids[0].clone()),
            ..Default::default()
        })
        .await
        .expect_err("an alternative-branch scene must not be deletable by an active-branch tool");
    assert!(
        err.to_string().contains("not the active branch"),
        "expected an active-branch guard, got: {err}"
    );
    // The alternative row is untouched.
    assert!(
        svc.repository.get_scene(&alt_ids[0]).await.is_ok(),
        "the rejected delete must not touch the row"
    );
    // The spine scene at the same position is still deletable by id.
    let out = svc
        .delete_scene(DeleteSceneInput {
            project_id: proj.project_id.clone(),
            scene_id: Some(spine_ids[1].clone()),
            ..Default::default()
        })
        .await
        .expect("the real spine scene must be deletable by id");
    assert_eq!(out.scene_id, spine_ids[1]);
}

#[tokio::test]
async fn commit_character_state_and_record_knowledge_target_active_branch_and_merge_branch_aware() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterStatePatch, CharacterVoiceProfileData,
        CommitCharacterStateInput, ContentRating, CreateBranchInput, CreateCharacterInput,
        CreateProjectInput, RecordKnowledgeInput, SaveSceneDraftInput, StoryPlacement,
        SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "branch-canon-writes".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "branch isolation".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let hero = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Kael".to_string(),
            summary: "Guard captain of the Citadel.".to_string(),
            role: "protagonist".to_string(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let main_scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Kael walked the Citadel battlements with his bronze badge.".to_string(),
            summary: "Kael patrols the Citadel.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let mut main_emotions = std::collections::BTreeMap::new();
    main_emotions.insert("vigilance".to_string(), serde_json::json!(0.8));
    svc.commit_character_state(CommitCharacterStateInput {
        character_id: hero.character_id.clone(),
        scene_id: Some(main_scene.scene_id.clone()),
        anchor: None,
        changes: CharacterStatePatch {
            emotional_state: main_emotions,
            goals: Some(vec!["patrol the Citadel".to_string()]),
            status: Some(vec!["healthy".to_string()]),
            notes: Some(vec!["carrying bronze badge".to_string()]),
            source_summary: Some("main patrol".to_string()),
        },
    })
    .await
    .unwrap();

    let child_branch = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "alt-timeline".to_string(),
            branch_type: "experiment".to_string(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child_branch.branch_id.clone(),
    })
    .await
    .unwrap();

    let child_scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            full_text: "Kael fled into the Catacombs clutching the iron key.".to_string(),
            summary: "Kael flees into the Catacombs.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    // Omit `goals` and `status` so they merge from the prior state inherited from `main`.
    let child_commit = svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: hero.character_id.clone(),
            scene_id: Some(child_scene.scene_id.clone()),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: std::collections::BTreeMap::new(),
                goals: None,
                status: None,
                notes: Some(vec!["carrying iron key".to_string()]),
                source_summary: Some("catacombs escape".to_string()),
            },
        })
        .await
        .unwrap();

    let child_state = svc
        .repository
        .get_character_state_by_id(&child_commit.state_id)
        .await
        .unwrap();
    assert_eq!(child_state.branch_id, child_branch.branch_id);
    assert_eq!(
        child_state.goals,
        vec!["patrol the Citadel".to_string()],
        "child branch commit must merge prior goals inherited from parent branch"
    );
    assert_eq!(
        child_state.status,
        vec!["healthy".to_string()],
        "child branch commit must merge prior status inherited from parent branch"
    );
    assert_eq!(
        child_state.notes,
        vec!["carrying iron key".to_string()],
        "explicitly supplied notes replace prior notes on child branch"
    );

    let all_events = svc
        .repository
        .list_all_progression_events(&project.project_id)
        .await
        .unwrap();
    let child_events: Vec<_> = all_events
        .into_iter()
        .filter(|e| e.source_scene_id.as_deref() == Some(child_scene.scene_id.as_str()))
        .collect();
    assert_eq!(child_events.len(), 1);
    assert_eq!(child_events[0].branch_id, child_branch.branch_id);

    let knowledge = svc
        .record_knowledge(RecordKnowledgeInput {
            project_id: project.project_id.clone(),
            branch_id: None,
            character_id: hero.character_id.clone(),
            fact: "The regent forged the decree".to_string(),
            source_summary: "witnessed in catacombs".to_string(),
            learned_at: Some(StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(2),
                note: None,
            }),
            confidence: Some(1.0),
            tags: Vec::new(),
            reader_visible: true,
            secret_of_fact_id: None,
        })
        .await
        .unwrap();
    assert_eq!(knowledge.fact.branch_id, child_branch.branch_id);
    assert!(
        knowledge
            .knows_edge_id
            .as_deref()
            .unwrap()
            .contains(&child_branch.branch_id)
    );

    // Main branch must NOT see child-branch state or knowledge writes.
    let main_resolved = svc
        .repository
        .resolve_character_state_for_branch(&project.branch_id, &hero.character_id, 1, 1, 10)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(main_resolved.branch_id, project.branch_id);
    assert_eq!(
        main_resolved.notes,
        vec!["carrying bronze badge".to_string()]
    );

    let all_knows = svc
        .repository
        .list_all_knows(&project.project_id)
        .await
        .unwrap();
    assert!(
        all_knows
            .iter()
            .all(|k| k.branch_id == child_branch.branch_id)
    );
}

#[tokio::test]
async fn child_branch_inherits_parent_chain_canon_and_overrides_parent_rows() {
    use spindle_core::models::{
        CanonicalFactScope, ContentRating, CreateBranchInput, CreateProjectInput,
        CreateWorldRuleInput, RegisterCanonicalFactInput, SaveSceneDraftInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "branch-inheritance".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "consistent parent chain".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let main_scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Opening scene text.".to_string(),
            summary: "Opening.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let main_fact = svc
        .register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project.project_id.clone(),
            scene_id: Some(main_scene.scene_id.clone()),
            book_number: 1,
            chapter_number: 1,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("project".to_string()),
            subject_id: Some(project.project_id.clone()),
            predicate: Some("sunrise_direction".to_string()),
            value_kind: Some("string".to_string()),
            value_text: Some("west".to_string()),
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: Some(CanonicalFactScope::Invariant),
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: None,
            secrecy: None,
        })
        .await
        .unwrap();

    svc.create_world_rule(CreateWorldRuleInput {
        project_id: project.project_id.clone(),
        rule_name: "Gravity Law".to_string(),
        rule_type: "physics".to_string(),
        description: "Heavy objects fall downward.".to_string(),
        scan_pattern: None,
        relevance_tags: Vec::new(),
        established_in: None,
    })
    .await
    .unwrap();

    let parent_branch = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "book-2-draft".to_string(),
            branch_type: "arc".to_string(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: parent_branch.branch_id.clone(),
    })
    .await
    .unwrap();

    let parent_fact = svc
        .register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project.project_id.clone(),
            scene_id: None,
            book_number: 1,
            chapter_number: 2,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("project".to_string()),
            subject_id: Some(project.project_id.clone()),
            predicate: Some("northern_pass_state".to_string()),
            value_kind: Some("string".to_string()),
            value_text: Some("sealed by ice".to_string()),
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: Some(CanonicalFactScope::Evolving),
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: None,
            secrecy: None,
        })
        .await
        .unwrap();

    let leaf_branch = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            parent_branch_id: Some(parent_branch.branch_id.clone()),
            name: "book-2-alt".to_string(),
            branch_type: "experiment".to_string(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: leaf_branch.branch_id.clone(),
    })
    .await
    .unwrap();

    // Fresh leaf branch sees canonical facts from both parent and main.
    let inherited_facts = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(
            &project.project_id,
            &leaf_branch.branch_id,
        )
        .await
        .unwrap();
    let inherited_ids: Vec<String> = inherited_facts.iter().map(|f| f.id.clone()).collect();
    assert!(inherited_ids.contains(&main_fact.canonical_fact_id));
    assert!(inherited_ids.contains(&parent_fact.canonical_fact_id));

    // Override the world rule on the leaf branch and supersede the parent fact.
    svc.create_world_rule(CreateWorldRuleInput {
        project_id: project.project_id.clone(),
        rule_name: "Gravity Law".to_string(),
        rule_type: "physics".to_string(),
        description: "Gravity reverses inside the Spire.".to_string(),
        scan_pattern: None,
        relevance_tags: Vec::new(),
        established_in: None,
    })
    .await
    .unwrap();

    let leaf_fact = svc
        .register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project.project_id.clone(),
            scene_id: None,
            book_number: 1,
            chapter_number: 3,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("project".to_string()),
            subject_id: Some(project.project_id.clone()),
            predicate: Some("northern_pass_state".to_string()),
            value_kind: Some("string".to_string()),
            value_text: Some("thawed by dragonfire".to_string()),
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: Some(CanonicalFactScope::Evolving),
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: Some(parent_fact.canonical_fact_id.clone()),
            secrecy: None,
        })
        .await
        .unwrap();

    let leaf_rules = svc
        .repository
        .list_world_rules_by_project_and_branch(&project.project_id, &leaf_branch.branch_id)
        .await
        .unwrap();
    assert_eq!(leaf_rules.len(), 1);
    assert_eq!(
        leaf_rules[0].description,
        "Gravity reverses inside the Spire."
    );

    // Main branch still sees the original rule.
    let main_rules = svc
        .repository
        .list_world_rules_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert_eq!(main_rules.len(), 1);
    assert_eq!(main_rules[0].description, "Heavy objects fall downward.");

    let leaf_active_facts = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(
            &project.project_id,
            &leaf_branch.branch_id,
        )
        .await
        .unwrap();
    let leaf_fact_ids: Vec<String> = leaf_active_facts.iter().map(|f| f.id.clone()).collect();
    assert!(leaf_fact_ids.contains(&main_fact.canonical_fact_id));
    assert!(leaf_fact_ids.contains(&leaf_fact.canonical_fact_id));
    assert!(!leaf_fact_ids.contains(&parent_fact.canonical_fact_id));

    // Parent branch still sees `parent_fact` as active because `leaf_fact` is only on `leaf_branch`.
    let parent_active_facts = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(
            &project.project_id,
            &parent_branch.branch_id,
        )
        .await
        .unwrap();
    let parent_fact_ids: Vec<String> = parent_active_facts.iter().map(|f| f.id.clone()).collect();
    assert!(parent_fact_ids.contains(&main_fact.canonical_fact_id));
    assert!(parent_fact_ids.contains(&parent_fact.canonical_fact_id));
    assert!(!parent_fact_ids.contains(&leaf_fact.canonical_fact_id));
}

#[tokio::test]
async fn commit_scene_changes_validates_against_effective_write_branch_for_inherited_scene() {
    use spindle_core::models::{
        CanonicalFactEntry, CanonicalFactScope, CharacterEmotionalProfileData,
        CharacterVoiceProfileData, CommitContinuityGate, CommitSceneChangesInput, ContentRating,
        CreateBranchInput, CreateCharacterInput, CreateProjectInput, RegisterCanonicalFactInput,
        SaveSceneDraftInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "effective-branch-validation".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "branch-aware continuity gate".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let character = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Lyra".to_string(),
            summary: "Navigator.".to_string(),
            role: "protagonist".to_string(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    // Inherited scene S on `main`.
    let main_scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Lyra checked the compass on the deck.".to_string(),
            summary: "Lyra checks the compass.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    // Parent (`main`) invariant fact: eye_color = "blue".
    let main_eye_fact = svc
        .register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project.project_id.clone(),
            scene_id: Some(main_scene.scene_id.clone()),
            book_number: 1,
            chapter_number: 1,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("character".to_string()),
            subject_id: Some(character.character_id.clone()),
            predicate: Some("eye_color".to_string()),
            value_kind: Some("string".to_string()),
            value_text: Some("blue".to_string()),
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: Some(CanonicalFactScope::Invariant),
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: None,
            secrecy: None,
        })
        .await
        .unwrap();

    // Create and switch to child branch.
    let child_branch = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            name: "child-canon-gate".to_string(),
            description: Some("child branch for continuity gate test".to_string()),
            parent_branch_id: None,
            branch_type: "what_if".to_string(),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child_branch.branch_id.clone(),
    })
    .await
    .unwrap();

    // Child-only invariant fact: height = 170 (registered via inherited main_scene while child is active).
    let child_height_fact = svc
        .register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project.project_id.clone(),
            scene_id: Some(main_scene.scene_id.clone()),
            book_number: 1,
            chapter_number: 1,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("character".to_string()),
            subject_id: Some(character.character_id.clone()),
            predicate: Some("height".to_string()),
            value_kind: Some("number".to_string()),
            value_text: None,
            value_number: Some(170.0),
            value_unit: Some("cm".to_string()),
            value_json: None,
            aliases: Vec::new(),
            scope: Some(CanonicalFactScope::Invariant),
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: None,
            secrecy: None,
        })
        .await
        .unwrap();

    // Override parent's eye_color ("blue") on child with "green".
    let child_eye_fact = svc
        .register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project.project_id.clone(),
            scene_id: Some(main_scene.scene_id.clone()),
            book_number: 1,
            chapter_number: 1,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("character".to_string()),
            subject_id: Some(character.character_id.clone()),
            predicate: Some("eye_color".to_string()),
            value_kind: Some("string".to_string()),
            value_text: Some("green".to_string()),
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: Some(CanonicalFactScope::Invariant),
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: Some(main_eye_fact.canonical_fact_id.clone()),
            secrecy: None,
        })
        .await
        .unwrap();

    // 1. Committing contradicting `height = 180` through inherited `main_scene` while
    //    `child` is active MUST see the child-only `height = 170` fact and block under
    //    `BlockErrors` without writing the contradiction to `child`.
    let blocked_child_only = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: project.project_id.clone(),
            scene_id: main_scene.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: vec![CanonicalFactEntry {
                fact_type: None,
                key: None,
                value: None,
                subject_table: Some("character".to_string()),
                subject_id: Some(character.character_id.clone()),
                predicate: Some("height".to_string()),
                value_kind: Some("number".to_string()),
                value_text: None,
                value_number: Some(180.0),
                value_unit: Some("cm".to_string()),
                value_json: None,
                aliases: Vec::new(),
                scope: Some(CanonicalFactScope::Invariant),
                valid_from: None,
                valid_until: None,
                context: None,
                supersedes_fact_id: None,
            }],
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: Some(CommitContinuityGate::BlockErrors),
        })
        .await;
    assert!(
        blocked_child_only.is_err(),
        "committing height=180 through inherited scene while child has height=170 must be blocked"
    );

    let child_facts_after_block = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(
            &project.project_id,
            &child_branch.branch_id,
        )
        .await
        .unwrap();
    let height_values: Vec<Option<f64>> = child_facts_after_block
        .iter()
        .filter(|f| f.predicate == "height")
        .map(|f| f.value_number)
        .collect();
    assert_eq!(height_values, vec![Some(170.0)]);

    // 2. Committing `eye_color = "green"` (matching child's override of parent's "blue")
    //    and superseding `child_height_fact` with `height = 172` through inherited
    //    `main_scene` while `child` is active MUST succeed under `BlockErrors` and not
    //    be falsely blocked by parent's overridden `eye_color = "blue"`.
    let valid_child_commit = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: project.project_id.clone(),
            scene_id: main_scene.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: vec![
                CanonicalFactEntry {
                    fact_type: None,
                    key: None,
                    value: None,
                    subject_table: Some("character".to_string()),
                    subject_id: Some(character.character_id.clone()),
                    predicate: Some("eye_color".to_string()),
                    value_kind: Some("string".to_string()),
                    value_text: Some("green".to_string()),
                    value_number: None,
                    value_unit: None,
                    value_json: None,
                    aliases: Vec::new(),
                    scope: Some(CanonicalFactScope::Invariant),
                    valid_from: None,
                    valid_until: None,
                    context: None,
                    supersedes_fact_id: Some(child_eye_fact.canonical_fact_id.clone()),
                },
                CanonicalFactEntry {
                    fact_type: None,
                    key: None,
                    value: None,
                    subject_table: Some("character".to_string()),
                    subject_id: Some(character.character_id.clone()),
                    predicate: Some("height".to_string()),
                    value_kind: Some("number".to_string()),
                    value_text: None,
                    value_number: Some(172.0),
                    value_unit: Some("cm".to_string()),
                    value_json: None,
                    aliases: Vec::new(),
                    scope: Some(CanonicalFactScope::Invariant),
                    valid_from: None,
                    valid_until: None,
                    context: None,
                    supersedes_fact_id: Some(child_height_fact.canonical_fact_id.clone()),
                },
            ],
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: Some(CommitContinuityGate::BlockErrors),
        })
        .await
        .expect("valid child commit against overridden parent fact should succeed");
    assert_eq!(valid_child_commit.canonical_facts.len(), 2);

    // Parent (`main`) still has only `eye_color = "blue"` and no `height` fact.
    let main_facts = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert_eq!(main_facts.len(), 1);
    assert_eq!(main_facts[0].predicate, "eye_color");
    assert_eq!(main_facts[0].value_text.as_deref(), Some("blue"));
    assert!(
        svc.repository
            .get_canonical_fact(&main_eye_fact.canonical_fact_id)
            .await
            .unwrap()
            .superseded_by
            .is_none()
    );

    let save = svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "supersession-chain".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.restore_save_point(spindle_core::models::RestoreSavePointInput {
        project_id: project.project_id.clone(),
        save_point_id: save.save_point_id,
    })
    .await
    .unwrap();

    svc.merge_branch(spindle_core::models::MergeBranchInput {
        project_id: project.project_id.clone(),
        source_branch_id: child_branch.branch_id.clone(),
        target_branch_id: Some(project.branch_id.clone()),
        merge_type: "squash".into(),
    })
    .await
    .unwrap();
    let merged = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert!(
        !merged
            .iter()
            .any(|f| f.id == main_eye_fact.canonical_fact_id),
        "merging inherited supersession must retire the original parent fact"
    );
    assert!(
        merged
            .iter()
            .filter(|f| f.predicate == "eye_color")
            .all(|f| f.value_text.as_deref() == Some("green"))
    );

    let sibling = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            name: "voice-sibling".into(),
            parent_branch_id: Some(project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    for branch_id in [&child_branch.branch_id, &sibling.branch_id] {
        svc.switch_branch(SwitchBranchInput {
            project_id: project.project_id.clone(),
            branch_id: branch_id.clone(),
        })
        .await
        .unwrap();
        let profile = svc
            .repository
            .get_character_voice_profile(&character.character_id)
            .await
            .unwrap();
        assert_eq!(profile.tone, None);
        let mut profile: CharacterVoiceProfileData =
            serde_json::from_value(serde_json::to_value(profile).unwrap()).unwrap();
        profile.tone = Some("child-only".into());
        profile.updated_at = None;
        let result = svc
            .set_character_voice_profile(spindle_core::models::SetCharacterVoiceProfileInput {
                project_id: project.project_id.clone(),
                character_id: character.character_id.clone(),
                branch_id: branch_id.clone(),
                profile,
            })
            .await;
        assert!(
            result.is_err(),
            "inherited voice edits require branch-local storage"
        );
    }
    let parent_voice = svc
        .repository
        .get_character_voice_profile(&character.character_id)
        .await
        .unwrap();
    assert_eq!(parent_voice.tone, None);
}

#[tokio::test]
async fn restore_scene_version_rejects_a_version_of_another_scene_without_writes() {
    use spindle_core::models::{
        ContentRating, ListSceneVersionsInput, RestoreSceneVersionInput, SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "Scene version ownership".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let draft = |scene_order, text: &str| SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order,
        full_text: text.into(),
        summary: text.into(),
        content_rating: ContentRating::General,
        ..Default::default()
    };
    let source = svc
        .save_scene_draft(draft(1, "Sera takes the canal route."))
        .await
        .unwrap();
    svc.save_scene_draft(draft(1, "Sera takes the river route."))
        .await
        .unwrap();
    let target = svc
        .save_scene_draft(draft(2, "Amir watches the evening market."))
        .await
        .unwrap();
    let mut source_versions = svc
        .list_scene_versions(ListSceneVersionsInput {
            project_id: project.project_id.clone(),
            scene_id: source.scene_id,
        })
        .await
        .unwrap()
        .versions;
    assert_eq!(source_versions.len(), 1);
    let result = svc
        .restore_scene_version(RestoreSceneVersionInput {
            project_id: project.project_id.clone(),
            scene_id: target.scene_id.clone(),
            scene_version_id: source_versions.remove(0).scene_version_id,
        })
        .await;
    let current = svc.repository().get_scene(&target.scene_id).await.unwrap();
    let history = svc
        .list_scene_versions(ListSceneVersionsInput {
            project_id: project.project_id.clone(),
            scene_id: target.scene_id,
        })
        .await
        .unwrap();
    assert_eq!(current.full_text, "Amir watches the evening market.");
    assert!(history.versions.is_empty());
    assert!(result.is_err());
}

async fn save_version_test_scene(
    svc: &SqliteSpindleService,
    project_id: &str,
    scene_order: i32,
    text: &str,
) -> String {
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.into(),
        book_number: 1,
        chapter_number: 1,
        scene_order,
        full_text: text.into(),
        summary: format!("Summary of {text}"),
        content_rating: spindle_core::models::ContentRating::Teen,
        tone: Some("measured".into()),
        ..Default::default()
    })
    .await
    .unwrap()
    .scene_id
}

async fn seed_scene_version_review(svc: &SqliteSpindleService, scene_id: &str) {
    let scene = svc.repository().get_scene(scene_id).await.unwrap();
    let fingerprint = crate::sqlite::Repository::scene_revision_fingerprint(&scene);
    let scene_id = scene.id;
    let inserted = svc
        .repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "INSERT INTO dual_persona_review (id, project_id, branch_id, scene_id, \
                 scene_revision_fingerprint, rounds_completed, status, review_rounds, \
                 created_at, updated_at) \
                 SELECT 'dual_persona_review:' || id, project_id, branch_id, id, \
                        ?2, 1, 'complete', '[]', 10, 11 FROM scene WHERE id = ?1",
                [&scene_id, &fingerprint],
            )
        })
        .await
        .unwrap();
    assert_eq!(inserted, 1);
}

fn persisted_scene_version_state(db_path: &std::path::Path, scene_id: &str) -> serde_json::Value {
    // Open a fresh connection for every read, so assertions observe durable state.
    let conn = rusqlite::Connection::open(db_path).unwrap();
    let snapshot: String = conn
        .query_row(
            "SELECT json_object( \
                'scene', json_object('full_text', full_text, 'summary', summary, \
                    'rating', content_rating, 'tone', tone, 'created_at', created_at, \
                    'updated_at', updated_at), \
                'versions', (SELECT json_group_array(json_object('id', id, 'project_id', project_id, \
                    'branch_id', branch_id, 'number', version_number, 'full_text', full_text, \
                    'summary', summary, 'rating', content_rating, 'tone', tone, 'created_at', created_at)) \
                    FROM (SELECT * FROM scene_version WHERE scene_id = ?1 ORDER BY version_number)), \
                'reviews', (SELECT json_group_array(json_object('id', id, 'status', status, \
                    'created_at', created_at, 'updated_at', updated_at)) \
                    FROM (SELECT * FROM dual_persona_review WHERE scene_id = ?1 ORDER BY id)) \
             ) FROM scene WHERE id = ?1",
            [scene_id],
            |row| row.get(0),
        )
        .unwrap();
    serde_json::from_str(&snapshot).unwrap()
}

async fn version_test_history(
    svc: &SqliteSpindleService,
    project_id: &str,
    scene_id: &str,
) -> Vec<spindle_core::models::SceneVersionSummary> {
    svc.list_scene_versions(spindle_core::models::ListSceneVersionsInput {
        project_id: project_id.into(),
        scene_id: scene_id.into(),
    })
    .await
    .unwrap()
    .versions
}

#[tokio::test]
async fn scene_version_routes_reject_another_project_without_writes() {
    use spindle_core::models::{ListSceneVersionsInput, RestoreSceneVersionInput};

    let (tmp, svc) = fresh_service().await;
    let (project, source, _) = project_with_scene(&svc, "Canal contract").await;
    assert_eq!(
        save_version_test_scene(&svc, &project.project_id, 1, "Canal draft.").await,
        source
    );
    let (other, target, _) = project_with_scene(&svc, "Market contract").await;
    assert_eq!(
        save_version_test_scene(&svc, &other.project_id, 1, "Market draft.").await,
        target
    );
    seed_scene_version_review(&svc, &target).await;

    let source_version = &version_test_history(&svc, &project.project_id, &source).await[0];
    let target_version = &version_test_history(&svc, &other.project_id, &target).await[0];
    let path = tmp.path().join("svc.db");
    let before_source = persisted_scene_version_state(&path, &source);
    let before_target = persisted_scene_version_state(&path, &target);
    let foreign_history = svc
        .list_scene_versions(ListSceneVersionsInput {
            project_id: project.project_id.clone(),
            scene_id: target.clone(),
        })
        .await;
    let wrong_project = svc
        .restore_scene_version(RestoreSceneVersionInput {
            project_id: project.project_id,
            scene_id: target.clone(),
            scene_version_id: target_version.scene_version_id.clone(),
        })
        .await;
    let foreign_version = svc
        .restore_scene_version(RestoreSceneVersionInput {
            project_id: other.project_id,
            scene_id: target.clone(),
            scene_version_id: source_version.scene_version_id.clone(),
        })
        .await;

    assert_eq!(persisted_scene_version_state(&path, &source), before_source);
    assert_eq!(persisted_scene_version_state(&path, &target), before_target);
    assert!(wrong_project.is_err());
    assert!(foreign_version.is_err());
    assert!(foreign_history.is_err());
}

#[tokio::test]
async fn scene_version_routes_reject_other_branch_rows_without_writes() {
    use spindle_core::models::RestoreSceneVersionInput;

    let (tmp, svc) = fresh_service().await;
    let (project, main, _) = project_with_scene(&svc, "Market fork").await;
    let project_id = project.project_id;
    assert_eq!(
        save_version_test_scene(&svc, &project_id, 1, "Main draft.").await,
        main
    );
    let child_branch = svc
        .create_branch(CreateBranchInput {
            project_id: project_id.clone(),
            name: "canal".into(),
            branch_type: "what_if".into(),
            parent_branch_id: Some(project.branch_id),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child_branch.branch_id.clone(),
    })
    .await
    .unwrap();
    let child = save_version_test_scene(&svc, &project_id, 1, "Original child draft.").await;
    assert_ne!(child, main);
    assert_eq!(
        save_version_test_scene(&svc, &project_id, 1, "Current child draft.").await,
        child
    );
    seed_scene_version_review(&svc, &child).await;
    let main_version = &version_test_history(&svc, &project_id, &main).await[0];
    let child_version = &version_test_history(&svc, &project_id, &child).await[0];

    // Legacy databases can contain separately valid foreign keys with inconsistent ownership.
    let path = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    conn.execute(
        "INSERT INTO scene_version (id, project_id, branch_id, scene_id, version_number, \
         book_number, chapter_number, scene_order, full_text, summary, content_rating, created_at) \
         SELECT 'scene_version:wrong-branch', project_id, ?1, scene_id, version_number + 1, \
                book_number, chapter_number, scene_order, 'Unexpected branch prose.', \
                summary, content_rating, created_at FROM scene_version WHERE id = ?2",
        rusqlite::params![
            child_branch.parent_branch_id,
            &child_version.scene_version_id
        ],
    )
    .unwrap();
    let before_main = persisted_scene_version_state(&path, &main);
    let before_child = persisted_scene_version_state(&path, &child);
    let mut rejection_results = Vec::new();
    for version_id in [
        main_version.scene_version_id.as_str(),
        "scene_version:wrong-branch",
    ] {
        rejection_results.push(
            svc.restore_scene_version(RestoreSceneVersionInput {
                project_id: project_id.clone(),
                scene_id: child.clone(),
                scene_version_id: version_id.to_owned(),
            })
            .await,
        );
    }
    assert_eq!(persisted_scene_version_state(&path, &main), before_main);
    assert_eq!(persisted_scene_version_state(&path, &child), before_child);
    assert!(rejection_results.iter().all(Result::is_err));
    let after_history = version_test_history(&svc, &project_id, &child).await;
    assert_eq!(after_history.len(), 1);
    assert_eq!(
        after_history[0].scene_version_id,
        child_version.scene_version_id
    );
    let physical_history = svc.repository().list_scene_versions(&child).await.unwrap();
    assert!(
        physical_history
            .iter()
            .any(|version| version.id == "scene_version:wrong-branch")
    );
}

#[tokio::test]
async fn restore_same_scene_version_adds_one_undo_snapshot() {
    use spindle_core::models::RestoreSceneVersionInput;

    let (tmp, svc) = fresh_service().await;
    let (project, scene, original) = project_with_scene(&svc, "Scene undo contract").await;
    assert_eq!(
        save_version_test_scene(&svc, &project.project_id, 1, "Revised scene.").await,
        scene
    );
    seed_scene_version_review(&svc, &scene).await;
    let before = svc.repository().get_scene(&scene).await.unwrap();
    let versions = version_test_history(&svc, &project.project_id, &scene).await;
    assert_eq!(versions.len(), 1);
    let version = &versions[0];
    let output = svc
        .restore_scene_version(RestoreSceneVersionInput {
            project_id: project.project_id.clone(),
            scene_id: scene.clone(),
            scene_version_id: version.scene_version_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(output.scene_id, scene);
    assert_eq!(output.restored_from_version_id, version.scene_version_id);
    assert_eq!(output.restored_version_number, version.version_number);
    assert_eq!(output.status, "restored");

    let after = persisted_scene_version_state(&tmp.path().join("svc.db"), &scene);
    assert_eq!(after["scene"]["full_text"], original);
    assert_eq!(after["scene"]["summary"], "opening scene");
    assert_eq!(after["scene"]["rating"], "General");
    assert!(after["scene"]["tone"].is_null());
    assert_eq!(
        after["scene"]["created_at"],
        before.created_at.timestamp_micros()
    );
    assert!(after["scene"]["updated_at"].as_i64().unwrap() > before.updated_at.timestamp_micros());
    let history = after["versions"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[0]["id"], version.scene_version_id);
    assert_eq!(history[1]["number"], version.version_number + 1);
    assert_eq!(history[1]["full_text"], before.full_text);
    assert_eq!(history[1]["summary"], before.summary);
    assert_eq!(history[1]["rating"], before.content_rating);
    assert_eq!(history[1]["tone"], before.tone.unwrap());
    assert_eq!(after["reviews"][0]["status"], "stale");
    assert_eq!(after["reviews"][0]["created_at"], 10);
    assert_eq!(
        after["reviews"][0]["updated_at"],
        after["scene"]["updated_at"]
    );
}

async fn seed_style_rollback_audit(
    svc: &SqliteSpindleService,
    project_id: &str,
    scenes: &[(&str, &str, &str)],
) -> spindle_core::style::RollbackStyleRevisionPatchInput {
    let audit_id = "style_patch_audit:restore-test".to_owned();
    svc.repository()
        .insert_style_revision_patch_audit(&spindle_core::style::StyleRevisionPatchAuditRecord {
            id: audit_id.clone(),
            project_id: project_id.into(),
            profile_id: "style_profile:fixture".into(),
            applied_at: "2026-01-01T00:00:00Z".into(),
            target_ids: scenes.iter().map(|(id, _, _)| (*id).into()).collect(),
            before_hashes: scenes
                .iter()
                .map(|(_, before, _)| generation_sha256_hex(before.as_bytes()))
                .collect(),
            after_hashes: scenes
                .iter()
                .map(|(_, _, after)| generation_sha256_hex(after.as_bytes()))
                .collect(),
            model_receipt: None,
            rolled_back_at: None,
            rollback_status: "not_rolled_back".into(),
        })
        .await
        .unwrap();
    spindle_core::style::RollbackStyleRevisionPatchInput {
        project_id: project_id.into(),
        audit_id,
    }
}

#[tokio::test]
async fn style_rollback_restores_audited_scene_on_off_active_branch() {
    let (tmp, svc) = fresh_service().await;
    let (project, main, original) = project_with_scene(&svc, "Audited main scene").await;
    let project_id = project.project_id;
    let patched = "Patched main prose.";
    assert_eq!(
        save_version_test_scene(&svc, &project_id, 1, patched).await,
        main
    );
    let audit = seed_style_rollback_audit(&svc, &project_id, &[(&main, &original, patched)]).await;
    let child_branch = svc
        .create_branch(CreateBranchInput {
            project_id: project_id.clone(),
            name: "off-active rollback".into(),
            branch_type: "what_if".into(),
            parent_branch_id: Some(project.branch_id),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child_branch.branch_id.clone(),
    })
    .await
    .unwrap();
    let child =
        save_version_test_scene(&svc, &project_id, 1, "Child scene in the same slot.").await;
    assert_ne!(child, main);
    let path = tmp.path().join("svc.db");
    let before_child = persisted_scene_version_state(&path, &child);

    let result = svc
        .rollback_style_revision_patch(audit.clone())
        .await
        .unwrap();
    assert_eq!(result.project_id, project_id);
    assert_eq!(result.audit_id, audit.audit_id);
    assert_eq!(result.restored_scene_ids, vec![main.clone()]);
    let restored = persisted_scene_version_state(&path, &main);
    assert_eq!(restored["scene"]["full_text"], original);
    let history = restored["versions"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1]["full_text"], patched);
    assert_eq!(persisted_scene_version_state(&path, &child), before_child);
    assert_eq!(
        svc.repository()
            .active_branch_id_public(&project_id)
            .await
            .unwrap(),
        child_branch.branch_id
    );
    let audit = svc
        .repository()
        .get_style_revision_patch_audit(&project_id, &audit.audit_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit.rollback_status, "rolled_back");
    assert_eq!(
        audit.rolled_back_at.as_deref(),
        Some(result.rolled_back_at.as_str())
    );
}

#[tokio::test]
async fn style_rollback_rejects_inconsistent_version_without_restoring_other_targets() {
    let (tmp, svc) = fresh_service().await;
    let (project, first, first_original) = project_with_scene(&svc, "Audited pair").await;
    let project_id = project.project_id;
    let second_original = "Second original text.";
    let second = save_version_test_scene(&svc, &project_id, 2, second_original).await;
    let first_patched = "First patched text.";
    let second_patched = "Second patched text.";
    assert_eq!(
        save_version_test_scene(&svc, &project_id, 1, first_patched).await,
        first
    );
    assert_eq!(
        save_version_test_scene(&svc, &project_id, 2, second_patched).await,
        second
    );
    seed_scene_version_review(&svc, &first).await;
    seed_scene_version_review(&svc, &second).await;
    let audit = seed_style_rollback_audit(
        &svc,
        &project_id,
        &[
            (&first, &first_original, first_patched),
            (&second, second_original, second_patched),
        ],
    )
    .await;

    let (foreign, _, _) = project_with_scene(&svc, "Unrelated history").await;
    let path = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE scene_version SET project_id = ?1 WHERE scene_id = ?2",
            rusqlite::params![foreign.project_id, &second],
        )
        .unwrap(),
        1
    );
    let before_first = persisted_scene_version_state(&path, &first);
    let before_second = persisted_scene_version_state(&path, &second);

    let result = svc.rollback_style_revision_patch(audit.clone()).await;
    assert_eq!(persisted_scene_version_state(&path, &first), before_first);
    assert_eq!(persisted_scene_version_state(&path, &second), before_second);
    let audit = svc
        .repository()
        .get_style_revision_patch_audit(&project_id, &audit.audit_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit.rollback_status, "not_rolled_back");
    assert!(audit.rolled_back_at.is_none());
    assert!(result.is_err());
}

#[tokio::test]
async fn restoring_identical_scene_preserves_history_and_review_freshness() {
    let (tmp, svc) = fresh_service().await;
    let (project, _, _) = project_with_scene(&svc, "Scene no-op contract").await;
    let project_id = project.project_id;
    let original = "Unchanged scene.";
    let scene = save_version_test_scene(&svc, &project_id, 2, original).await;
    assert_eq!(
        save_version_test_scene(&svc, &project_id, 2, "Revised scene.").await,
        scene
    );
    assert_eq!(
        save_version_test_scene(&svc, &project_id, 2, original).await,
        scene
    );
    seed_scene_version_review(&svc, &scene).await;
    let path = tmp.path().join("svc.db");
    let before = persisted_scene_version_state(&path, &scene);
    let versions = version_test_history(&svc, &project_id, &scene).await;
    assert_eq!(versions.len(), 2);
    let original_version = &versions[1];

    let result = svc
        .restore_scene_version(RestoreSceneVersionInput {
            project_id,
            scene_id: scene.clone(),
            scene_version_id: original_version.scene_version_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        result.restored_from_version_id,
        original_version.scene_version_id
    );
    let after = persisted_scene_version_state(&path, &scene);
    assert_eq!(after["scene"]["full_text"], original);
    assert_eq!(after["versions"], before["versions"]);
    assert_eq!(after["reviews"], before["reviews"]);
}

#[tokio::test]
async fn save_scene_draft_rolls_back_if_research_usage_is_invalid() {
    use spindle_core::models::{ContentRating, ResearchAddSourceInput, SaveSceneDraftInput};

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "Research draft rollback".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let source = svc
        .research_add_source(ResearchAddSourceInput {
            project_id: project.project_id.clone(),
            branch_id: None,
            title: "Market plans".into(),
            source_type: "book".into(),
            url: None,
            file_path: None,
            author: Some("N. Finch".into()),
            publisher: None,
            published_date: None,
            accessed_at: None,
            reliability: "primary".into(),
            tags: vec![],
            summary: None,
        })
        .await
        .unwrap();
    let draft = |scene_order, query_pack: &str| SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order,
        full_text: "Sera reaches the market at dawn.".into(),
        summary: "Sera reaches the market.".into(),
        content_rating: ContentRating::General,
        research_source_ids: vec![source.source_id.clone()],
        research_query_pack_input: Some(query_pack.into()),
        ..Default::default()
    };
    let accepted = svc.save_scene_draft(draft(1, "{}")).await.unwrap();
    assert_eq!(
        svc.list_research_usages_for_scene(&project.project_id, &accepted.scene_id)
            .await
            .unwrap()
            .len(),
        1
    );

    let result = svc.save_scene_draft(draft(2, "{")).await;
    assert!(result.is_err(), "invalid query-pack JSON must fail");
    assert_eq!(
        svc.list_research_usages_by_project(&project.project_id)
            .await
            .unwrap()
            .len(),
        1
    );
    let scenes = svc
        .repository()
        .list_scenes_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.id.as_str())
            .collect::<Vec<_>>(),
        vec![accepted.scene_id.as_str()],
        "failed save published prose despite rejecting its research usage"
    );
}

async fn draft_test_character(svc: &SqliteSpindleService, project_id: &str) -> String {
    svc.create_character(spindle_core::models::CreateCharacterInput {
        project_id: project_id.into(),
        name: "Sera".into(),
        summary: "Market scout".into(),
        role: "protagonist".into(),
        realm: None,
        aliases: Vec::new(),
        voice_profile: Default::default(),
        emotional_profile: Default::default(),
        initial_state: None,
    })
    .await
    .unwrap()
    .character_id
}

fn persisted_draft_package(db: &std::path::Path) -> serde_json::Value {
    let conn = rusqlite::Connection::open(db).unwrap();
    let snapshot: String = conn.query_row(
        "SELECT json_object(
            'scenes', (SELECT json_group_array(json_array(scene_order,full_text,draft_origin))
                       FROM (SELECT * FROM scene ORDER BY scene_order)),
            'versions', (SELECT json_group_array(full_text)
                         FROM (SELECT * FROM scene_version ORDER BY version_number)),
            'knowledge', (SELECT json_group_array(json_array(fact,json_extract(learned_at,'$.scene_order')))
                          FROM knowledge_fact),
            'edges', (SELECT COUNT(*) FROM knows),
            'claims', (SELECT COUNT(*) FROM canon_claim),
            'maps', (SELECT COUNT(*) FROM canon_source_map WHERE source_table IN ('knowledge_fact','knows')),
            'usage', (SELECT json_group_array(json_array(scene_id,json(query_pack_input),context_hash))
                      FROM research_usage),
            'receipt', (SELECT claimed_scene_key FROM generation_receipt)
        )",
        [],
        |row| row.get(0),
    ).unwrap();
    serde_json::from_str(&snapshot).unwrap()
}

async fn exercise_draft_rollback_at_research_insert(edit: bool) {
    use spindle_core::models::{ContentRating, KnowledgeLearnedEntry, SaveSceneDraftInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, original_id, original_text) = project_with_scene(&svc, "Draft rollback").await;
    let character_id = draft_test_character(&svc, &project.project_id).await;
    let db = tmp.path().join("svc.db");
    let now = chrono::Utc::now();
    let receipt_id = "model_generation:late-draft-failure";
    let receipt_text = "The generation receipt authenticates the save.";
    svc.repository()
        .insert_generation_receipt(
            receipt_id,
            None,
            None,
            "draft",
            "draft-test-agent",
            Some("explicit"),
            true,
            &generation_sha256_hex(receipt_text.as_bytes()),
            receipt_text,
            now,
            now + chrono::Duration::minutes(10),
        )
        .await
        .unwrap();
    {
        let conn = rusqlite::Connection::open(&db).unwrap();
        conn.execute(
            "INSERT INTO canon_cutover_state VALUES (?1,'dual_write',0,'test fixture',0)",
            [&project.project_id],
        )
        .unwrap();
        conn.execute_batch(
            "CREATE TRIGGER reject_usage_for_draft_test BEFORE INSERT ON research_usage
             BEGIN SELECT RAISE(ABORT, 'fixture rejected late research usage'); END;",
        )
        .unwrap();
    }
    let scene_order = if edit { 1 } else { 2 };
    let package = SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order,
        full_text: "Sera reads the seal behind the market gates.".into(),
        summary: "Sera finds the forged seal.".into(),
        content_rating: ContentRating::Explicit,
        generation_id: Some(receipt_id.into()),
        research_source_ids: vec!["research_source:market-map".into()],
        research_query_pack_input: Some(r#"{"query":"market gates"}"#.into()),
        research_context_hash: Some("market-fixture".into()),
        knowledge_learned: vec![KnowledgeLearnedEntry {
            character_id,
            fact: "The gate seal is forged.".into(),
            source_summary: Some("Sera reads the seal.".into()),
            secret_of_fact_id: None,
            reader_visible: Some(false),
        }],
        ..Default::default()
    };
    let before = persisted_draft_package(&db);
    assert_eq!(
        before["scenes"],
        serde_json::json!([[1, original_text, "operator"]])
    );
    assert_eq!(before["versions"], serde_json::json!([]));
    assert_eq!(before["knowledge"], serde_json::json!([]));
    assert_eq!(before["edges"], 0);
    assert_eq!(before["claims"], 0);
    assert_eq!(before["maps"], 0);
    assert_eq!(before["usage"], serde_json::json!([]));
    assert!(before["receipt"].is_null());

    let failure = svc.save_scene_draft(package.clone()).await.unwrap_err();
    assert!(format!("{failure:#}").contains("fixture rejected late research usage"));
    assert_eq!(
        persisted_draft_package(&db),
        before,
        "late error published a partial draft package"
    );
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("DROP TRIGGER reject_usage_for_draft_test")
        .unwrap();

    let reopened = service_over_same_db(&db, &tmp.path().join("data")).await;
    let result = reopened.save_scene_draft(package.clone()).await.unwrap();
    assert_eq!(result.status, if edit { "updated" } else { "saved" });
    assert_eq!(result.scene_id == original_id, edit);
    assert_eq!(result.draft_origin, "agent:draft-test-agent");
    let saved = persisted_draft_package(&db);
    assert_eq!(
        saved["scenes"].as_array().unwrap().len(),
        if edit { 1 } else { 2 }
    );
    assert_eq!(
        saved["scenes"][if edit { 0 } else { 1 }],
        serde_json::json!([scene_order, package.full_text, "agent:draft-test-agent"])
    );
    assert_eq!(
        saved["versions"],
        if edit {
            serde_json::json!([original_text])
        } else {
            serde_json::json!([])
        }
    );
    assert_eq!(
        saved["knowledge"],
        serde_json::json!([["The gate seal is forged.", scene_order]])
    );
    assert_eq!(saved["edges"], 1);
    assert_eq!(saved["claims"], 3);
    assert_eq!(saved["maps"], 2);
    assert_eq!(
        saved["usage"],
        serde_json::json!([[result.scene_id, {"query":"market gates"}, "market-fixture"]])
    );
    assert_eq!(
        saved["receipt"],
        format!("{}|1|1|{scene_order}", project.project_id)
    );
}

#[tokio::test]
async fn late_research_failure_rolls_back_new_draft_package() {
    exercise_draft_rollback_at_research_insert(false).await;
}

#[tokio::test]
async fn late_research_failure_rolls_back_draft_edit_package() {
    exercise_draft_rollback_at_research_insert(true).await;
}

#[tokio::test]
async fn draft_save_returns_committed_scene_when_retcon_scan_fails() {
    use spindle_core::models::SaveSceneDraftInput;

    let (tmp, svc) = fresh_service_local().await;
    let (project, _, _) = project_with_scene(&svc, "Advisory failure").await;
    let character_id = draft_test_character(&svc, &project.project_id).await;
    let db = tmp.path().join("svc.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "INSERT INTO future_knowledge
             (id, project_id, branch_id, character_id, knowledge_summary, source,
              learned_at, notes, created_at, updated_at)
             VALUES ('future_knowledge:advisory-test',?1,?2,?3,'A forged seal','fixture','{}','[]',0,0)",
            rusqlite::params![project.project_id, project.branch_id, character_id],
        )
        .unwrap();
    let result = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: "Sera reads the seal behind the market gates.".into(),
            summary: "Sera reads the seal.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(result.status, "saved");
    assert!(result.retcon_findings.is_empty());
    let reopened = service_over_same_db(&db, &tmp.path().join("data")).await;
    let scene = reopened
        .repository()
        .get_scene(&result.scene_id)
        .await
        .unwrap();
    assert_eq!(
        scene.full_text,
        "Sera reads the seal behind the market gates."
    );
    assert_eq!(scene.branch_id, project.branch_id);
    assert!(
        reopened
            .scan_retcon_findings(&project.project_id, &scene)
            .await
            .is_err()
    );
}

async fn seed_style_patch_profile(svc: &SqliteSpindleService, project_id: &str) -> String {
    use spindle_core::style::{
        StyleCorpusSummary, StyleProfileCard, StyleProfileSourcePolicy, StyleProfileStatus,
    };

    let profile_id = "style_profile:branch-pin".to_string();
    let timestamp = "2026-01-01T00:00:00Z";
    svc.repository()
        .insert_style_profile(&StyleProfileCard {
            profile_id: profile_id.clone(),
            project_id: project_id.to_string(),
            name: "Ferry style".into(),
            status: StyleProfileStatus::Ready,
            created_at: timestamp.into(),
            updated_at: timestamp.into(),
            corpus: StyleCorpusSummary {
                source_count: 0,
                analyzed_source_count: 0,
                skipped_source_count: 0,
                total_words: 0,
                total_characters: 0,
                chunk_count: 0,
                source_refs: Vec::new(),
                warnings: Vec::new(),
            },
            metrics: crate::sqlite::style_helper::compute_metrics(&[]),
            guidance: Default::default(),
            source_policy: StyleProfileSourcePolicy {
                local_user_provided: true,
                source_text_persisted: false,
                max_excerpt_words: 0,
                allowed_roots: Vec::new(),
                metrics_only: true,
                source_sample_word_budget: None,
                source_paths: Vec::new(),
                recursive: None,
                include_globs: None,
                exclude_globs: None,
                max_files: None,
                max_bytes_per_file: None,
                max_total_words: None,
            },
            model_receipt: None,
            quality: Default::default(),
            archived_at: None,
            parent_profile_id: None,
            refreshed_from_profile_id: None,
            version_number: None,
            refreshed_at: None,
        })
        .await
        .unwrap();
    profile_id
}

fn style_patch_scene(
    id: &str,
    before: &str,
    after: &str,
) -> spindle_core::style::StyleRevisionPatchScene {
    spindle_core::style::StyleRevisionPatchScene {
        scene_id: id.into(),
        original_word_count: before.split_whitespace().count(),
        revised_word_count: after.split_whitespace().count(),
        before_hash: generation_sha256_hex(before.as_bytes()),
        after_hash: generation_sha256_hex(after.as_bytes()),
        revised_text: after.into(),
        unified_diff: String::new(),
        hunks: None,
    }
}

#[tokio::test]
async fn style_patch_stays_on_validated_branch_after_selection_changes() {
    use spindle_core::style::ApplyStyleRevisionPatchInput;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first, first_before) = project_with_scene(&svc, "Style branch pin").await;
    let second_before = "Sera waits for the morning ferry.";
    let second = save_version_test_scene(&svc, &project.project_id, 2, second_before).await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "style-patch-control".into(),
            branch_type: "what_if".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    let child_before = "Sera travels by the forest road.";
    let child_scene = save_version_test_scene(&svc, &project.project_id, 2, child_before).await;
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: project.branch_id.clone(),
    })
    .await
    .unwrap();

    let profile_id = seed_style_patch_profile(&svc, &project.project_id).await;
    let db = tmp.path().join("svc.db");
    // The first accepted patch moves the selection before the second write.
    // A trigger makes the interleaving independent of connection scheduling.
    rusqlite::Connection::open(&db).unwrap().execute_batch(
        "CREATE TRIGGER switch_branch_during_style_patch AFTER UPDATE OF full_text ON scene
         WHEN NEW.full_text = 'Sera counts the ferries.'
         BEGIN
            UPDATE project SET active_branch_id = (
                SELECT id FROM bible_branch WHERE project_id = OLD.project_id AND name = 'style-patch-control'
            ) WHERE id = OLD.project_id;
         END;",
    ).unwrap();

    let first_after = "Sera counts the ferries.";
    let second_after = "The ferry comes at dawn.";
    let scenes = vec![
        style_patch_scene(&first, &first_before, first_after),
        style_patch_scene(&second, second_before, second_after),
    ];
    let expected_hashes: Vec<_> = scenes
        .iter()
        .map(|patch| patch.after_hash.clone())
        .collect();
    let result = svc
        .apply_style_revision_patch(ApplyStyleRevisionPatchInput {
            project_id: project.project_id.clone(),
            profile_id,
            scenes,
            model_receipt: None,
            require_positive_evaluation: None,
            minimum_improvement_score: None,
        })
        .await
        .unwrap();
    let reopened = service_over_same_db(&db, &tmp.path().join("data")).await;
    let repository = reopened.repository();
    assert_eq!(
        repository
            .active_branch_id_public(&project.project_id)
            .await
            .unwrap(),
        child.branch_id
    );
    assert_eq!(
        repository.get_scene(&first).await.unwrap().full_text,
        first_after
    );
    assert_eq!(
        repository.get_scene(&second).await.unwrap().full_text,
        second_after
    );
    assert_eq!(
        repository.get_scene(&child_scene).await.unwrap().full_text,
        child_before
    );
    assert_eq!(result.applied_scene_ids, vec![first, second]);
    let audit = repository
        .get_style_revision_patch_audit(&project.project_id, &result.audit_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit.target_ids, result.applied_scene_ids);
    assert_eq!(audit.after_hashes, expected_hashes);
    for (scene_id, expected_before) in result
        .applied_scene_ids
        .into_iter()
        .zip([first_before.as_str(), second_before])
    {
        let versions = repository.list_scene_versions(&scene_id).await.unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].full_text, expected_before);
    }
    let child_versions = repository.list_scene_versions(&child_scene).await.unwrap();
    assert!(child_versions.is_empty());
}

#[tokio::test]
async fn draft_research_pack_preserves_sqlite_valid_opaque_json() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, _) = project_with_scene(&svc, "Opaque research query").await;
    let db = tmp.path().join("svc.db");
    let query_pack = "  {\"weight\": 1e400, \"query\" : \"market\"}\n";
    assert!(
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row("SELECT json_valid(?1)", [query_pack], |row| row
                .get::<_, bool>(0))
            .unwrap(),
        "the query pack is in the shipped SQLite CHECK domain"
    );
    let source = svc
        .research_add_source(ResearchAddSourceInput {
            project_id: project.project_id.clone(),
            branch_id: None,
            title: "Market plans".into(),
            source_type: "book".into(),
            url: None,
            file_path: None,
            author: None,
            publisher: None,
            published_date: None,
            accessed_at: None,
            reliability: "primary".into(),
            tags: Vec::new(),
            summary: None,
        })
        .await
        .unwrap();
    let result = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: "Sera reaches the market at dawn.".into(),
            summary: "Sera reaches the market.".into(),
            research_source_ids: vec![source.source_id.clone()],
            research_query_pack_input: Some(query_pack.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(result.status, "saved");
    let reopened = service_over_same_db(&db, &tmp.path().join("data")).await;
    let usages = reopened
        .list_research_usages_for_scene(&project.project_id, &result.scene_id)
        .await
        .unwrap();
    assert_eq!(usages.len(), 1);
    assert_eq!(usages[0].source_ids, vec![source.source_id]);
    assert_eq!(usages[0].query_pack_input.as_bytes(), query_pack.as_bytes());
    let scene = reopened
        .repository()
        .get_scene(&result.scene_id)
        .await
        .unwrap();
    assert_eq!(scene.full_text, "Sera reaches the market at dawn.");
    assert_eq!(scene.branch_id, project.branch_id);
}

async fn exercise_atomic_style_patch(trigger: &str, expected_error: &str) {
    use spindle_core::style::{ApplyStyleRevisionPatchInput, RollbackStyleRevisionPatchInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, first, first_before) = project_with_scene(&svc, "Atomic style patch").await;
    let second_before = "Sera waits for the morning ferry.";
    let second = save_version_test_scene(&svc, &project.project_id, 2, second_before).await;
    let cache_prose = "Sera waits by the wall.";
    let cache_scene = save_version_test_scene(&svc, &project.project_id, 3, cache_prose).await;
    seed_phase_four_cache(
        &svc,
        &project.project_id,
        &project.branch_id,
        &cache_scene,
        cache_prose,
        PhaseFourCacheId::StyleCompliance,
    )
    .await;
    let profile_id = seed_style_patch_profile(&svc, &project.project_id).await;
    let db = tmp.path().join("svc.db");
    let cache_is_resolved = || {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT resolved_at IS NOT NULL FROM validator_finding
             WHERE scene_id = ?1 AND validator_id = ?2",
                rusqlite::params![cache_scene, PhaseFourCacheId::StyleCompliance.as_str()],
                |row| row.get::<_, bool>(0),
            )
            .unwrap()
    };
    seed_scene_version_review(&svc, &first).await;
    // The first scene was accepted in an earlier run. Its revision and
    // review must survive a failed style patch together.
    let accepted = first.clone();
    svc.repository().pool().write(move |conn| {
        conn.execute(
            "INSERT INTO authoring_run(id, project_id, active_branch_id, book_number,
                start_chapter, end_chapter, checkpoint_interval, last_checkpoint_end_chapter,
                artifacts_dir, editorial_directives, status, created_at, updated_at)
             SELECT 'authoring_run:accepted', project_id, branch_id, book_number,
                chapter_number, chapter_number, 1, chapter_number, 'artifacts', '[]',
                'completed', 1, 2 FROM scene WHERE id = ?1",
            [&accepted],
        )?;
        assert_eq!(conn.execute(
            "UPDATE authoring_scene_revision SET run_id = 'authoring_run:accepted' WHERE scene_id = ?1",
            [&accepted],
        )?, 1);
        Ok(())
    }).await.unwrap();
    let revisions = || {
        let conn = rusqlite::Connection::open(&db).unwrap();
        let revision = |id: &str| {
            conn.query_row(
                "SELECT revision, run_id FROM authoring_scene_revision WHERE scene_id = ?1",
                [id],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, Option<String>>(1)?)),
            )
            .unwrap()
        };
        assert!(
            !conn
                .prepare("PRAGMA foreign_key_check")
                .unwrap()
                .exists([])
                .unwrap()
        );
        (revision(&first), revision(&second))
    };
    let original_revisions = revisions();
    assert_eq!(
        original_revisions.0.1.as_deref(),
        Some("authoring_run:accepted")
    );
    assert!(original_revisions.1.1.is_none());
    let first_state = persisted_scene_version_state(&db, &first);
    let second_state = persisted_scene_version_state(&db, &second);
    assert_eq!(first_state["reviews"][0]["status"], "complete");
    assert!(!cache_is_resolved());
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(trigger)
        .unwrap();
    let first_after = "Sera counts the ferries.";
    let second_after = "The ferry comes at dawn.";
    let input = ApplyStyleRevisionPatchInput {
        project_id: project.project_id.clone(),
        profile_id,
        scenes: vec![
            style_patch_scene(&first, &first_before, first_after),
            style_patch_scene(&second, second_before, second_after),
        ],
        model_receipt: None,
        require_positive_evaluation: None,
        minimum_improvement_score: None,
    };
    let failure = svc.apply_style_revision_patch(input.clone()).await;
    let error_message = failure.as_ref().err().map(|error| format!("{error:#}"));
    assert_eq!(
        persisted_scene_version_state(&db, &first),
        first_state,
        "a failed patch must not publish the first revision, patch error: {error_message:?}"
    );
    assert_eq!(
        persisted_scene_version_state(&db, &second),
        second_state,
        "a failed patch must leave the exact second target and its history intact"
    );
    assert_eq!(
        revisions(),
        original_revisions,
        "failed style changes must preserve both manuscript revisions"
    );
    let error = failure.unwrap_err();
    assert!(format!("{error:#}").contains(expected_error), "{error:#}");
    let reopened = service_over_same_db(&db, &tmp.path().join("data")).await;
    assert_eq!(
        reopened
            .repository()
            .active_branch_id_public(&project.project_id)
            .await
            .unwrap(),
        project.branch_id
    );
    assert!(
        reopened
            .repository()
            .list_style_revision_patch_audits(&project.project_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(!cache_is_resolved());

    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch("DROP TRIGGER fail_style_patch")
        .unwrap();
    let applied = reopened.apply_style_revision_patch(input).await.unwrap();
    assert_eq!(
        persisted_scene_version_state(&db, &first)["reviews"][0]["status"],
        "stale"
    );
    assert!(revisions().0.1.is_none());
    assert_eq!(
        applied.applied_scene_ids,
        vec![first.clone(), second.clone()]
    );
    let audits = reopened
        .repository()
        .list_style_revision_patch_audits(&project.project_id)
        .await
        .unwrap();
    assert_eq!(audits.len(), 1);
    assert_eq!(audits[0].id, applied.audit_id);
    assert_eq!(audits[0].target_ids, applied.applied_scene_ids);
    assert_eq!(
        audits[0].before_hashes,
        [first_before.as_str(), second_before].map(|text| generation_sha256_hex(text.as_bytes()))
    );
    assert_eq!(
        audits[0].after_hashes,
        [first_after, second_after].map(|text| generation_sha256_hex(text.as_bytes()))
    );
    assert!(cache_is_resolved());
    for (id, before, after) in [
        (&first, first_before.as_str(), first_after),
        (&second, second_before, second_after),
    ] {
        let snapshot = persisted_scene_version_state(&db, id);
        assert_eq!(snapshot["scene"]["full_text"], after);
        let scene = reopened.repository().get_scene(id).await.unwrap();
        assert_eq!(scene.draft_origin.as_deref(), Some("assistant:host"));
        assert_eq!(snapshot["versions"].as_array().unwrap().len(), 1);
        assert_eq!(snapshot["versions"][0]["full_text"], before);
    }

    let rollback = reopened
        .rollback_style_revision_patch(RollbackStyleRevisionPatchInput {
            project_id: project.project_id.clone(),
            audit_id: applied.audit_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(rollback.restored_scene_ids, applied.applied_scene_ids);
    for (id, before, after) in [
        (&first, first_before.as_str(), first_after),
        (&second, second_before, second_after),
    ] {
        let snapshot = persisted_scene_version_state(&db, id);
        assert_eq!(snapshot["scene"]["full_text"], before);
        assert_eq!(snapshot["versions"].as_array().unwrap().len(), 2);
        assert_eq!(snapshot["versions"][1]["full_text"], after);
    }
    let audit = reopened
        .repository()
        .get_style_revision_patch_audit(&project.project_id, &applied.audit_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(audit.rollback_status, "rolled_back");
    assert_eq!(
        audit.rolled_back_at.as_deref(),
        Some(rollback.rolled_back_at.as_str())
    );
}

#[tokio::test]
async fn style_patch_rolls_back_if_a_later_target_changes() {
    exercise_atomic_style_patch(
        "CREATE TRIGGER fail_style_patch AFTER UPDATE OF full_text ON scene
         WHEN NEW.full_text = 'Sera counts the ferries.'
         BEGIN
           UPDATE scene SET full_text = 'Sera boards a fishing boat.'
           WHERE project_id = NEW.project_id AND branch_id = NEW.branch_id AND scene_order = 2;
         END;",
        "patch is stale",
    )
    .await;
}

#[tokio::test]
async fn style_patch_rolls_back_if_a_later_scene_id_is_replaced() {
    exercise_atomic_style_patch(
        "CREATE TRIGGER fail_style_patch AFTER UPDATE OF full_text ON scene
         WHEN NEW.full_text = 'Sera counts the ferries.'
         BEGIN
           -- Recreate the dependent revision as part of the replacement.
           -- This must reach the style writer's missing-target check with FKs enabled.
           DELETE FROM authoring_scene_revision
             WHERE scene_id IN (SELECT id FROM scene WHERE project_id = NEW.project_id
               AND branch_id = NEW.branch_id AND scene_order = 2);
           UPDATE scene SET id = 'scene:replacement-fixture', full_text = full_text
           WHERE project_id = NEW.project_id AND branch_id = NEW.branch_id AND scene_order = 2;
         END;",
        "scene not found",
    )
    .await;
}

#[tokio::test]
async fn style_patch_rolls_back_if_audit_insert_fails() {
    exercise_atomic_style_patch(
        "CREATE TRIGGER fail_style_patch BEFORE INSERT ON style_revision_patch_audit
         WHEN (SELECT COUNT(*) FROM scene WHERE project_id = NEW.project_id
               AND full_text IN ('Sera counts the ferries.', 'The ferry comes at dawn.')) = 2
         BEGIN SELECT RAISE(ABORT, 'fixture rejected final style audit'); END;",
        "fixture rejected final style audit",
    )
    .await;
}

async fn audit_project_and_scene(
    svc: &SqliteSpindleService,
    prose: &str,
) -> (String, String, String) {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};
    let p = svc
        .create_project(CreateProjectInput {
            name: "Tide".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: p.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: prose.into(),
            summary: "Original".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    (p.project_id, p.branch_id, scene.scene_id)
}

#[tokio::test]
async fn restore_preserves_literal_base64_prefixed_prose() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};
    let (tmp, svc) = fresh_service_local().await;
    let original = "base64:SGVsbG8=";
    let edited = "base64:";
    let (project_id, _, scene_id) = audit_project_and_scene(&svc, original).await;
    assert_eq!(
        svc.repository()
            .get_scene(&scene_id)
            .await
            .unwrap()
            .full_text,
        original
    );
    let saved = svc
        .create_save_point(CreateSavePointInput {
            project_id: project_id.clone(),
            name: "A coded letter".into(),
            description: None,
        })
        .await
        .unwrap();

    // S1 skips unchanged values. Edit the row so restoration binds the prose.
    let database = tmp.path().join("svc.db");
    assert_eq!(
        rusqlite::Connection::open(&database)
            .unwrap()
            .execute(
                "UPDATE scene SET full_text = ?1 WHERE id = ?2",
                (edited, &scene_id),
            )
            .unwrap(),
        1
    );
    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project_id.clone(),
            save_point_id: saved.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let scene = svc
        .repository()
        .get_scene(&scene_id)
        .await
        .expect("Restored prose must remain TEXT");
    assert_eq!(scene.full_text, original);
    assert_scene_cell_types(
        &database,
        &scene_id,
        original,
        scene.updated_at.timestamp_micros(),
    );

    let backup = svc
        .repository()
        .get_save_point(&restored.backup_save_point_id)
        .await
        .unwrap();
    let (_, payload) = svc.read_save_point_file(&backup).unwrap();
    assert_eq!(payload["tables"]["scene"][0]["full_text"], edited);
    assert_eq!(
        payload["tables"]["scene"][0]["updated_at"],
        scene.updated_at.timestamp_micros(),
    );
    assert!(payload["tables"].get("search_embedding").is_none());

    let replay = svc
        .restore_save_point(RestoreSavePointInput {
            project_id,
            save_point_id: backup.id,
        })
        .await
        .unwrap();
    assert_eq!(replay.status, "restored");
    let scene = svc.repository().get_scene(&scene_id).await.unwrap();
    assert_eq!(scene.full_text, edited);
    assert_scene_cell_types(
        &database,
        &scene_id,
        edited,
        scene.updated_at.timestamp_micros(),
    );
}

fn assert_scene_cell_types(
    database: &std::path::Path,
    scene_id: &str,
    prose: &str,
    updated_at: i64,
) {
    let stored = rusqlite::Connection::open(database)
        .unwrap()
        .query_row(
            "SELECT typeof(full_text), full_text, typeof(updated_at), updated_at
             FROM scene WHERE id = ?1",
            [scene_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, i64>(3)?,
                ))
            },
        )
        .unwrap();
    assert_eq!(
        stored,
        ("text".into(), prose.into(), "integer".into(), updated_at)
    );
}

#[tokio::test]
async fn snapshot_cells_restore_legacy_and_replay_its_backup() {
    use spindle_core::models::{CreateCharacterInput, CreateSavePointInput, RestoreSavePointInput};
    let (tmp, svc) = fresh_service_local().await;
    let original = "base64:!invalid!";
    let edited = "雪が降る。 La mer est calme.";
    let (project_id, _, scene_id) = audit_project_and_scene(&svc, original).await;
    let character = svc
        .create_character(CreateCharacterInput {
            project_id: project_id.clone(),
            name: "Sera".into(),
            role: "navigator".into(),
            summary: "Reads old maps".into(),
            aliases: vec!["base64:SGVsbG8=".into(), "セラ".into()],
            realm: None,
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            initial_state: None,
        })
        .await
        .unwrap()
        .character_id;
    let original_scene = svc.repository().get_scene(&scene_id).await.unwrap();
    let point = svc
        .create_save_point(CreateSavePointInput {
            project_id: project_id.clone(),
            name: "Legacy bookmark".into(),
            description: None,
        })
        .await
        .unwrap();
    let saved = svc
        .repository()
        .get_save_point(&point.save_point_id)
        .await
        .unwrap();
    let mut payload = svc
        .build_project_export_payload(
            &project_id,
            "spindle-save-point-v1",
            std::collections::BTreeMap::new(),
        )
        .await
        .unwrap()
        .payload;
    payload["save_point_id"] = serde_json::json!(saved.id);
    assert!(payload["tables"]["scene"][0]["updated_at"].is_string());
    assert_eq!(
        payload["tables"]["character"][0]["aliases"],
        serde_json::json!(["base64:SGVsbG8=", "セラ"]),
    );
    let bytes = serde_json::to_vec(&payload).unwrap();
    let path = svc
        .repository()
        .data_dir()
        .join(saved.snapshot_file_path.unwrap());
    std::fs::write(path, &bytes).unwrap();

    let database = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&database).unwrap();
    let indexed: bool = conn
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM search_embedding WHERE entity_id = ?1)",
            [&character],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        indexed,
        "the backup's search exclusion needs a real embedding"
    );
    conn.execute(
        "UPDATE save_point SET snapshot_format = 'spindle-save-point-v1', snapshot_sha256 = ?1
         WHERE id = ?2",
        (crate::sqlite::import::sha256_hex(&bytes), &saved.id),
    )
    .unwrap();
    let edited_at = original_scene.updated_at.timestamp_micros() + 17;
    let edited_aliases = r#"[ "Navegante" , "海" ]"#;
    conn.execute(
        "UPDATE scene SET full_text = ?1, updated_at = ?2 WHERE id = ?3",
        (edited, edited_at, &scene_id),
    )
    .unwrap();
    conn.execute(
        "UPDATE character SET aliases = ?1 WHERE id = ?2",
        (edited_aliases, &character),
    )
    .unwrap();
    drop(conn);

    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project_id.clone(),
            save_point_id: saved.id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    assert_scene_cell_types(
        &database,
        &scene_id,
        original,
        original_scene.updated_at.timestamp_micros(),
    );
    let scene = svc.repository().get_scene(&scene_id).await.unwrap();
    assert_eq!(
        (scene.full_text.as_str(), scene.updated_at),
        (original, original_scene.updated_at)
    );
    let row = svc.repository().get_character(&character).await.unwrap();
    assert_eq!(row.aliases, ["base64:SGVsbG8=", "セラ"]);

    let backup = svc
        .repository()
        .get_save_point(&restored.backup_save_point_id)
        .await
        .unwrap();
    let (_, payload) = svc.read_save_point_file(&backup).unwrap();
    assert_eq!(payload["tables"]["scene"][0]["updated_at"], edited_at);
    assert_eq!(payload["tables"]["character"][0]["aliases"], edited_aliases);
    assert!(payload["tables"].get("search_embedding").is_none());

    let replay = svc
        .restore_save_point(RestoreSavePointInput {
            project_id,
            save_point_id: backup.id,
        })
        .await
        .unwrap();
    assert_eq!(replay.status, "restored");
    assert_scene_cell_types(&database, &scene_id, edited, edited_at);
    let scene = svc.repository().get_scene(&scene_id).await.unwrap();
    assert_eq!(
        (
            scene.full_text.as_str(),
            scene.updated_at.timestamp_micros()
        ),
        (edited, edited_at)
    );
    let row = svc.repository().get_character(&character).await.unwrap();
    assert_eq!(row.aliases, ["Navegante", "海"]);
    let reopened = rusqlite::Connection::open(&database).unwrap();
    let stored: (String, String) = reopened
        .query_row(
            "SELECT typeof(aliases), aliases FROM character WHERE id = ?1",
            [&character],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(stored, ("text".into(), edited_aliases.into()));
}

async fn merge_history_project_and_scene(
    svc: &SqliteSpindleService,
    prose: &str,
) -> (String, String, String) {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};
    let p = svc
        .create_project(CreateProjectInput {
            name: "Tide".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: p.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: prose.into(),
            summary: "Original".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    (p.project_id, p.branch_id, scene.scene_id)
}

#[tokio::test]
async fn merging_a_changed_scene_preserves_target_history() {
    use spindle_core::models::{
        ContentRating, CreateBranchInput, ListSceneVersionsInput, MergeBranchInput,
        SaveSceneDraftInput, SwitchBranchInput,
    };
    let (_tmp, svc) = fresh_service().await;
    let (pid, main, id) = merge_history_project_and_scene(&svc, "The ship docked.").await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: pid.clone(),
            parent_branch_id: Some(main.clone()),
            name: "tidal".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    let switch = |branch_id: String| SwitchBranchInput {
        project_id: pid.clone(),
        branch_id,
    };
    svc.switch_branch(switch(child.branch_id.clone()))
        .await
        .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: pid.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: "The ship sank.".into(),
        summary: "New ending".into(),
        content_rating: ContentRating::General,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.switch_branch(switch(main)).await.unwrap();
    let version_input = ListSceneVersionsInput {
        project_id: pid.clone(),
        scene_id: id.clone(),
    };
    assert!(
        svc.list_scene_versions(version_input.clone())
            .await
            .unwrap()
            .versions
            .is_empty()
    );
    let merge = svc
        .merge_branch(MergeBranchInput {
            project_id: pid,
            source_branch_id: child.branch_id,
            target_branch_id: None,
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(!merge.has_conflicts);
    assert_eq!(
        svc.repository().get_scene(&id).await.unwrap().full_text,
        "The ship sank."
    );
    let versions = svc
        .list_scene_versions(version_input)
        .await
        .unwrap()
        .versions;
    assert_eq!(
        versions.len(),
        1,
        "Overwriting main during a merge must preserve the previous draft"
    );
    assert_eq!(versions[0].summary, "Original");
}

async fn stage_scene_history_merge(
    svc: &SqliteSpindleService,
    project_id: &str,
    main: &str,
) -> MergeBranchInput {
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project_id.into(),
            parent_branch_id: Some(main.into()),
            name: "tidal".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.repository()
        .switch_active_branch(project_id, &child.branch_id)
        .await
        .unwrap();
    MergeBranchInput {
        project_id: project_id.into(),
        source_branch_id: child.branch_id,
        target_branch_id: Some(main.into()),
        merge_type: "fast_forward".into(),
    }
}

async fn save_scene_history_merge_draft(
    svc: &SqliteSpindleService,
    input: &MergeBranchInput,
    scene_order: i32,
    text: &str,
    location_id: Option<String>,
) -> String {
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: input.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order,
        full_text: text.into(),
        summary: "New ending".into(),
        content_rating: spindle_core::models::ContentRating::Teen,
        tone: Some("somber".into()),
        location_id,
        ..Default::default()
    })
    .await
    .unwrap()
    .scene_id
}

#[tokio::test]
async fn merge_rejects_commit_for_old_target_version() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, scene) = merge_history_project_and_scene(&svc, "The ship docked.").await;
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    save_scene_history_merge_draft(&svc, &input, 1, "The ship sank.", None).await;
    let result = svc.merge_branch(input).await.unwrap();
    assert_eq!(result.applied_scenes, 1);
    assert!(!result.has_conflicts);

    let commit =
        serde_json::from_value::<spindle_core::models::CommitSceneInput>(serde_json::json!({
            "project_id": project,
            "branch_id": main,
            "scene_id": scene,
            "expected_scene_version": 1,
            "full_text": "A stale editor restored the ship.",
            "summary": "Wrong revision",
            "content_rating": "general",
            "authorship": "human",
        }))
        .unwrap();
    let db = tmp.path().join("svc.db");
    let before = persisted_scene_version_state(&db, &scene);
    let error = svc.commit_scene(commit).await.unwrap_err();
    assert!(
        error.to_string().contains("stale expected_scene_version")
            && error.to_string().contains("current is 2"),
        "{error:#}"
    );
    assert_eq!(persisted_scene_version_state(&db, &scene), before);
    assert_eq!(before["scene"]["full_text"], "The ship sank.");
}

#[tokio::test]
async fn merge_invalidates_old_review_and_preserves_slot_metadata() {
    use spindle_core::models::{RestoreSceneVersionInput, SelectAlternativeInput, WorldStateInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, scene) = merge_history_project_and_scene(&svc, "The ship docked.").await;
    let db = tmp.path().join("svc.db");
    let create_location = |name: &str| CreateLocationInput {
        project_id: project.clone(),
        name: name.into(),
        kind: "harbor".into(),
        realm: None,
        summary: "A busy harbor.".into(),
        initial_state: WorldStateInput {
            controlling_faction: None,
            status: None,
            prosperity: None,
            stability: None,
            threat_level: None,
            sensory_details: Vec::new(),
        },
    };
    let old_location = svc
        .create_location(create_location("North Harbor"))
        .await
        .unwrap();
    let child_location = svc
        .create_location(create_location("South Harbor"))
        .await
        .unwrap();
    let set_metadata = rusqlite::Connection::open(&db).unwrap();
    set_metadata
        .execute(
            "UPDATE scene SET draft_origin = 'assistant:host', location_id = ?1 WHERE id = ?2",
            [&old_location.location_id, &scene],
        )
        .unwrap();
    set_metadata
        .execute(
            "INSERT INTO validator_finding (
                id, project_id, branch_id, scene_id, scene_text_hash, validator_id,
                finding_id, severity, message, created_at
             ) VALUES ('validator_finding:before-merge', ?1, ?2, ?3, 'old', 'fixture',
                       'finding', 'warning', 'Old prose finding', 11)",
            [&project, &main, &scene],
        )
        .unwrap();
    drop(set_metadata);
    seed_scene_version_review(&svc, &scene).await;
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    let changed_child = save_scene_history_merge_draft(
        &svc,
        &input,
        1,
        "The ship sank beside the lighthouse.",
        Some(child_location.location_id.clone()),
    )
    .await;
    let new_child = save_scene_history_merge_draft(
        &svc,
        &input,
        2,
        "The ferryman waited.",
        Some(child_location.location_id.clone()),
    )
    .await;
    let selected = svc
        .select_alternative(SelectAlternativeInput {
            project_id: project.clone(),
            branch_id: input.source_branch_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(selected.target_branch_id, main);

    let connection = rusqlite::Connection::open(&db).unwrap();
    let (active, existing_origin, existing_location): (String, String, String) = connection
        .query_row(
            "SELECT project.active_branch_id, scene.draft_origin, scene.location_id
             FROM scene JOIN project ON project.id = scene.project_id WHERE scene.id = ?1",
            [&scene],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(active, main);
    assert_eq!(existing_origin, "assistant:host");
    assert_eq!(existing_location, old_location.location_id);
    let (added_id, origin, location, history): (String, Option<String>, String, i32) = connection
        .query_row(
            "SELECT id, draft_origin, location_id,
                    (SELECT COUNT(*) FROM scene_version WHERE scene_id = scene.id)
             FROM scene WHERE branch_id = ?1 AND scene_order = 2",
            [&main],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap();
    assert_ne!(added_id, new_child);
    let new_source = svc.repository().get_scene(&new_child).await.unwrap();
    assert_eq!(new_source.draft_origin.as_deref(), Some("operator"));
    assert_eq!(
        new_source.location_id.as_deref(),
        Some(child_location.location_id.as_str())
    );
    assert_eq!(
        (origin, location, history),
        (None, child_location.location_id, 0)
    );
    let source = svc.repository().get_scene(&changed_child).await.unwrap();
    assert_eq!(source.branch_id, input.source_branch_id);
    assert_eq!(source.full_text, "The ship sank beside the lighthouse.");
    let searchable: String = connection
        .query_row(
            "SELECT scene_id FROM fts_scene
             WHERE fts_scene MATCH 'lighthouse' AND project_id = ?1 AND branch_id = ?2",
            [&project, &main],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(searchable, scene);
    let validator_resolved: bool = connection
        .query_row(
            "SELECT resolved_at IS NOT NULL FROM validator_finding
             WHERE id = 'validator_finding:before-merge'",
            [],
            |row| row.get(0),
        )
        .unwrap();
    let after = persisted_scene_version_state(&db, &scene);
    assert_eq!(after["reviews"][0]["status"], "stale");
    assert!(validator_resolved);
    assert_eq!(
        after["scene"]["full_text"],
        "The ship sank beside the lighthouse."
    );
    assert_eq!(after["scene"]["summary"], "New ending");
    assert_eq!(after["scene"]["rating"], "Teen");
    assert_eq!(after["scene"]["tone"], "somber");
    assert_eq!(after["versions"].as_array().unwrap().len(), 1);
    assert_eq!(after["versions"][0]["project_id"], project);
    assert_eq!(after["versions"][0]["branch_id"], main);
    assert_eq!(after["versions"][0]["number"], 1);
    assert_eq!(after["versions"][0]["full_text"], "The ship docked.");
    assert_eq!(after["versions"][0]["summary"], "Original");
    assert_eq!(after["versions"][0]["rating"], "General");
    assert!(after["versions"][0]["tone"].is_null());

    let version_id = after["versions"][0]["id"].as_str().unwrap().to_owned();
    let restored = svc
        .restore_scene_version(RestoreSceneVersionInput {
            project_id: project,
            scene_id: scene.clone(),
            scene_version_id: version_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(restored.restored_from_version_id, version_id);
    assert_eq!(restored.restored_version_number, 1);
    let durable = persisted_scene_version_state(&db, &scene);
    assert_eq!(durable["scene"]["full_text"], "The ship docked.");
    assert_eq!(durable["versions"].as_array().unwrap().len(), 2);
    assert_eq!(
        durable["versions"][1]["full_text"],
        "The ship sank beside the lighthouse."
    );
}

#[tokio::test]
async fn identical_scene_merge_keeps_target_revision_and_current_review() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, scene) = merge_history_project_and_scene(&svc, "The ship docked.").await;
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    save_scene_history_merge_draft(&svc, &input, 1, "The ship sank.", None).await;
    let first = svc.merge_branch(input.clone()).await.unwrap();
    assert!(!first.has_conflicts);
    seed_scene_version_review(&svc, &scene).await;
    let db = tmp.path().join("svc.db");
    let manuscript_revision = || {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT revision FROM authoring_scene_revision WHERE scene_id = ?1",
                [&scene],
                |row| row.get::<_, String>(0),
            )
            .unwrap()
    };
    let before = persisted_scene_version_state(&db, &scene);
    let previous_revision = manuscript_revision();
    let repeated = svc.merge_branch(input).await.unwrap();
    assert_eq!(repeated.applied_scenes, 1);
    assert!(!repeated.has_conflicts);
    assert_eq!(persisted_scene_version_state(&db, &scene), before);
    assert_eq!(manuscript_revision(), previous_revision);
    assert_eq!(before["reviews"][0]["status"], "complete");
    assert_eq!(before["versions"].as_array().unwrap().len(), 1);
}

async fn rejected_history_promotion_keeps_the_target(trigger: &str, expected_error: &str) {
    use spindle_core::models::SelectAlternativeInput;

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, scene) = merge_history_project_and_scene(&svc, "The ship docked.").await;
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    save_scene_history_merge_draft(&svc, &input, 1, "The ship sank.", None).await;
    save_scene_history_merge_draft(&svc, &input, 2, "The ferryman waited.", None).await;
    seed_scene_version_review(&svc, &scene).await;
    let db = tmp.path().join("svc.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(trigger)
        .unwrap();
    let before = persisted_scene_version_state(&db, &scene);
    let error = svc
        .select_alternative(SelectAlternativeInput {
            project_id: project.clone(),
            branch_id: input.source_branch_id.clone(),
        })
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains(expected_error), "{error:#}");
    assert_eq!(persisted_scene_version_state(&db, &scene), before);
    let (active, target_count, source_count, target_search_hits): (String, i32, i32, i32) =
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT active_branch_id,
                        (SELECT COUNT(*) FROM scene WHERE branch_id = ?2),
                        (SELECT COUNT(*) FROM scene WHERE branch_id = ?3),
                        (SELECT COUNT(*) FROM fts_scene
                         WHERE fts_scene MATCH 'ferryman' AND branch_id = ?2)
                 FROM project WHERE id = ?1",
                [&project, &main, &input.source_branch_id],
                |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
            )
            .unwrap();
    assert_eq!(
        (active, target_count, source_count, target_search_hits),
        (input.source_branch_id, 1, 2, 0)
    );
}

#[tokio::test]
async fn promotion_rolls_back_if_target_history_is_ignored() {
    rejected_history_promotion_keeps_the_target(
        "CREATE TRIGGER ignore_merge_history BEFORE INSERT ON scene_version
         BEGIN SELECT RAISE(IGNORE); END;",
        "scene_version",
    )
    .await;
}

#[tokio::test]
async fn failed_promotion_after_revision_rolls_back_history_and_reviews() {
    rejected_history_promotion_keeps_the_target(
        "CREATE TRIGGER abort_promotion_after_revision BEFORE UPDATE OF active_branch_id ON project
         WHEN EXISTS (SELECT 1 FROM scene_version WHERE branch_id = NEW.active_branch_id)
         BEGIN SELECT RAISE(ABORT, 'forced switch failure after target archive'); END;",
        "forced switch failure after target archive",
    )
    .await;
}

#[tokio::test]
async fn promotion_rolls_back_if_review_invalidation_is_ignored() {
    rejected_history_promotion_keeps_the_target(
        "CREATE TRIGGER ignore_merge_review_invalidation
         BEFORE UPDATE OF status ON dual_persona_review WHEN NEW.status = 'stale'
         BEGIN SELECT RAISE(IGNORE); END;",
        "scene review invalidation",
    )
    .await;
}

#[tokio::test]
async fn revising_a_scene_in_merge_queues_memory_rebuild() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, scene) = merge_history_project_and_scene(&svc, "The ship docked.").await;
    svc.rebuild_layered_memory(&project, &main).await.unwrap();
    let db = tmp.path().join("svc.db");
    let memory_state = || {
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT status,
                        (SELECT COUNT(*) FROM memory_recompute_job WHERE summary_id = memory_summary.id
                         AND status = 'pending')
                 FROM memory_summary WHERE project_id = ?1 AND branch_id = ?2
                 AND scope_key = ?3",
                [&project, &main, &format!("scene:{scene}")],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap()
    };
    assert_eq!(memory_state(), ("fresh".into(), 0));

    let input = stage_scene_history_merge(&svc, &project, &main).await;
    save_scene_history_merge_draft(&svc, &input, 1, "The ship sank.", None).await;
    let result = svc.merge_branch(input).await.unwrap();
    assert_eq!(result.applied_scenes, 1);
    assert!(!result.has_conflicts);
    assert_eq!(memory_state(), ("stale".into(), 1));
    assert_eq!(
        persisted_scene_version_state(&db, &scene)["scene"]["full_text"],
        "The ship sank."
    );
}

#[tokio::test]
async fn merge_appends_to_existing_target_history() {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, target) = merge_history_project_and_scene(&svc, "First draft.").await;
    let second = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "Second draft.".into(),
            summary: "Second".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(second.scene_id, target);
    assert_eq!(second.status, "updated");
    let db = tmp.path().join("svc.db");
    let before = persisted_scene_version_state(&db, &target);
    assert_eq!(before["versions"].as_array().unwrap().len(), 1);
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    let child = save_scene_history_merge_draft(&svc, &input, 1, "Third draft.", None).await;
    let source_before = persisted_scene_version_state(&db, &child);
    let result = svc.merge_branch(input).await.unwrap();
    assert!(!result.has_conflicts);
    assert_eq!(result.applied_scenes, 1);
    let after = persisted_scene_version_state(&db, &target);
    assert_eq!(after["versions"].as_array().unwrap().len(), 2);
    assert_eq!(after["versions"][0], before["versions"][0]);
    assert_eq!(after["versions"][1]["number"], 2);
    assert_eq!(after["versions"][1]["full_text"], "Second draft.");
    assert_eq!(after["scene"]["full_text"], "Third draft.");
    assert_eq!(persisted_scene_version_state(&db, &child), source_before);
}

#[tokio::test]
async fn merge_publishes_target_revision_source_map_like_save() {
    use spindle_core::canon::{CanonCutoverModeV1, exact_text_sha256};

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, target) = merge_history_project_and_scene(&svc, "First draft.").await;
    svc.backfill_project_canon(&project).await.unwrap();
    svc.set_canon_cutover_mode(&project, CanonCutoverModeV1::DualWrite, "S6 review")
        .await
        .unwrap();
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    let text = "Replacement draft.";
    let child = save_scene_history_merge_draft(&svc, &input, 1, text, None).await;
    let child_source = input.source_branch_id.clone();
    let db = tmp.path().join("svc.db");
    let source_map = |branch: &str, scene: &str| -> i64 {
        let revision = format!("scene-revision:{scene}:{}", exact_text_sha256(text));
        rusqlite::Connection::open(&db)
            .unwrap()
            .query_row(
                "SELECT COUNT(*) FROM canon_source_map
                 WHERE project_id = ?1 AND branch_id = ?2 AND source_table = 'scene_revision'
                   AND legacy_primary_key = ?3",
                [&project, branch, &revision],
                |row| row.get(0),
            )
            .unwrap()
    };
    assert_eq!(source_map(&child_source, &child), 1);

    let result = svc.merge_branch(input.clone()).await.unwrap();
    assert_eq!(result.applied_scenes, 1);
    assert!(!result.has_conflicts);
    let after_merge = persisted_scene_version_state(&db, &target);
    assert_eq!(after_merge["scene"]["full_text"], text);
    assert_eq!(after_merge["versions"].as_array().unwrap().len(), 1);
    let target_source_map_after_merge = source_map(&main, &target);

    svc.repository()
        .switch_active_branch(&project, &main)
        .await
        .unwrap();
    let resaved = save_scene_history_merge_draft(&svc, &input, 1, text, None).await;
    assert_eq!(resaved, target);
    assert_eq!(
        persisted_scene_version_state(&db, &target)["versions"],
        after_merge["versions"],
        "ordinary save must be of the same revision"
    );
    assert_eq!(source_map(&main, &target), 1);
    assert_eq!(
        target_source_map_after_merge, 1,
        "merge accepted the target revision but left its canon source map unpublished"
    );
}

fn persisted_scene_revision_map(
    db: &std::path::Path,
    project: &str,
    branch: &str,
    scene: &str,
    text: &str,
) -> Option<(serde_json::Value, i64)> {
    let revision = format!(
        "scene-revision:{scene}:{}",
        spindle_core::canon::exact_text_sha256(text)
    );
    let conn = rusqlite::Connection::open(db).unwrap();
    let row = conn.query_row(
        "SELECT raw_snapshot, updated_at FROM canon_source_map
         WHERE project_id = ?1 AND branch_id = ?2 AND source_table = 'scene_revision'
           AND legacy_primary_key = ?3",
        [project, branch, &revision],
        |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
    );
    match row {
        Ok((snapshot, updated_at)) => Some((serde_json::from_str(&snapshot).unwrap(), updated_at)),
        Err(rusqlite::Error::QueryReturnedNoRows) => None,
        Err(error) => panic!("read scene revision source map: {error}"),
    }
}

async fn enable_scene_revision_source_maps(svc: &SqliteSpindleService, project: &str) {
    use spindle_core::canon::CanonCutoverModeV1;

    svc.backfill_project_canon(project).await.unwrap();
    svc.set_canon_cutover_mode(
        project,
        CanonCutoverModeV1::DualWrite,
        "merge evidence test",
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn promotion_publishes_revision_evidence_for_each_changed_target_slot() {
    use spindle_core::{canon::exact_text_sha256, models::SelectAlternativeInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, target) = merge_history_project_and_scene(&svc, "First draft.").await;
    enable_scene_revision_source_maps(&svc, &project).await;
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    let existing_text = "Revised prose at the harbor.";
    let new_text = "À l’aube, un matelot arrive.";
    save_scene_history_merge_draft(&svc, &input, 1, existing_text, None).await;
    let child_new = save_scene_history_merge_draft(&svc, &input, 2, new_text, None).await;
    let db = tmp.path().join("svc.db");
    let result = svc
        .select_alternative(SelectAlternativeInput {
            project_id: project.clone(),
            branch_id: input.source_branch_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(result.target_branch_id, main);

    let conn = rusqlite::Connection::open(&db).unwrap();
    let active: String = conn
        .query_row(
            "SELECT active_branch_id FROM project WHERE id = ?1",
            [&project],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(active, main);
    let target_new: String = conn
        .query_row(
            "SELECT id FROM scene WHERE branch_id = ?1 AND scene_order = 2",
            [&main],
            |row| row.get(0),
        )
        .unwrap();
    assert_ne!(target_new, child_new);

    let expected_snapshot = |scene: &str, text: &str| {
        let hash = exact_text_sha256(text);
        serde_json::json!({
            "scene_id": scene,
            "revision_id": format!("scene-revision:{scene}:{hash}"),
            "accepted_text_sha256": hash,
            "byte_length": text.len(),
        })
    };
    let target_evidence = [(target, existing_text), (target_new, new_text)].map(|(scene, text)| {
        let evidence = persisted_scene_revision_map(&db, &project, &main, &scene, text)
            .expect("promotion must publish accepted target evidence");
        assert_eq!(evidence.0, expected_snapshot(&scene, text));
        (scene, text, evidence)
    });
    let retry = svc.merge_branch(input).await.unwrap();
    assert!(!retry.has_conflicts);
    assert_eq!(retry.applied_scenes, 2);
    for (scene, text, evidence) in target_evidence {
        assert_eq!(
            persisted_scene_revision_map(&db, &project, &main, &scene, text),
            Some(evidence),
            "an identical merge must not republish revision evidence"
        );
    }
}

#[tokio::test]
async fn failed_promotion_does_not_publish_target_revision_evidence() {
    use spindle_core::models::SelectAlternativeInput;

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, target) = merge_history_project_and_scene(&svc, "First draft.").await;
    enable_scene_revision_source_maps(&svc, &project).await;
    let input = stage_scene_history_merge(&svc, &project, &main).await;
    let text = "Replacement draft.";
    let child = save_scene_history_merge_draft(&svc, &input, 1, text, None).await;
    let db = tmp.path().join("svc.db");
    let source_evidence =
        persisted_scene_revision_map(&db, &project, &input.source_branch_id, &child, text)
            .expect("saving the child draft must publish its own evidence");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_evidence_test_promotion BEFORE UPDATE OF active_branch_id ON project
             WHEN EXISTS(SELECT 1 FROM scene_version WHERE branch_id = NEW.active_branch_id)
             BEGIN SELECT RAISE(ABORT, 'forced abort after revision replacement'); END;",
        )
        .unwrap();

    let error = svc
        .select_alternative(SelectAlternativeInput {
            project_id: project.clone(),
            branch_id: input.source_branch_id.clone(),
        })
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("forced abort after revision replacement"));
    let stored = persisted_scene_version_state(&db, &target);
    assert_eq!(stored["scene"]["full_text"], "First draft.");
    assert!(stored["versions"].as_array().unwrap().is_empty());
    assert!(persisted_scene_revision_map(&db, &project, &main, &target, text).is_none());
    assert_eq!(
        persisted_scene_revision_map(&db, &project, &input.source_branch_id, &child, text),
        Some(source_evidence)
    );
}

#[tokio::test]
async fn scene_version_history_is_empty_for_a_missing_scene_in_an_existing_project() {
    use spindle_core::models::ListSceneVersionsInput;
    let (_tmp, svc) = fresh_service().await;
    let (owner, scene, _) = project_with_scene(&svc, "History project").await;
    assert!(
        version_test_history(&svc, &owner.project_id, &scene)
            .await
            .is_empty()
    );
    assert!(
        svc.list_scene_versions(ListSceneVersionsInput {
            project_id: "project:missing".into(),
            scene_id: "scene:missing".into(),
        })
        .await
        .is_err()
    );
    let absent = svc
        .list_scene_versions(ListSceneVersionsInput {
            project_id: owner.project_id,
            scene_id: "scene:missing".into(),
        })
        .await
        .expect("an absent scene under a valid project has no history");
    assert!(absent.versions.is_empty());
}
