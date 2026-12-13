use super::*;

/// The load-bearing guarantee: a temporal finding NEVER blocks a commit,
/// even under `BlockErrors` with `accept_continuity_risks = false`, and it
/// never leaks into `blocking_continuity_findings`.
#[tokio::test]
async fn commit_scene_changes_temporal_findings_never_block() {
    use spindle_core::models::{
        CommitContinuityGate, CommitSceneChangesInput, ContentRating, SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "commit-temporal".into(),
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
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: TELEPORT_PROSE.into(),
            summary: "s".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let commit = |gate: CommitContinuityGate| CommitSceneChangesInput {
        project_id: proj.project_id.clone(),
        scene_id: scene.scene_id.clone(),
        character_states: Vec::new(),
        canonical_facts: Vec::new(),
        relationship_updates: Vec::new(),
        accept_world_rule_risks: false,
        accept_continuity_risks: false,
        continuity_gate: Some(gate),
    };

    // BlockErrors + no risk acceptance: a teleport must still NOT block.
    let out = svc
        .commit_scene_changes(commit(CommitContinuityGate::BlockErrors))
        .await
        .expect("a temporal finding must never block a commit");
    assert!(
        out.temporal_findings
            .iter()
            .any(|i| i.check_type == "temporal_coherence"),
        "commit must surface temporal findings: {:?}",
        out.temporal_findings
    );
    assert!(
        !out.blocking_continuity_findings
            .iter()
            .any(|i| i.check_type == "temporal_coherence"),
        "temporal findings must never appear in blocking_continuity_findings: {:?}",
        out.blocking_continuity_findings
    );

    // Gate Off skips the scan entirely.
    let off = svc
        .commit_scene_changes(commit(CommitContinuityGate::Off))
        .await
        .unwrap();
    assert!(
        off.temporal_findings.is_empty(),
        "continuity_gate Off must skip the temporal scan: {:?}",
        off.temporal_findings
    );
}

#[tokio::test]
async fn commit_scene_changes_blocks_contradicting_canonical_fact() {
    use spindle_core::models::{
        CanonicalFactEntry, CanonicalFactScope, CommitSceneChangesInput, ContentRating,
        SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "gate".into(),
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

    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Her eyes were blue.".into(),
            summary: "s".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let blue = CanonicalFactEntry {
        fact_type: None,
        key: None,
        value: None,
        subject_table: Some("character".into()),
        subject_id: Some("character:mara".into()),
        predicate: Some("eye_color".into()),
        value_kind: Some("string".into()),
        value_text: Some("blue".into()),
        value_number: None,
        value_unit: None,
        value_json: None,
        aliases: Vec::new(),
        scope: Some(CanonicalFactScope::Invariant),
        valid_from: None,
        valid_until: None,
        context: None,
        supersedes_fact_id: None,
    };

    // Establish eye_color = blue.
    svc.commit_scene_changes(CommitSceneChangesInput {
        project_id: proj.project_id.clone(),
        scene_id: scene.scene_id.clone(),
        character_states: Vec::new(),
        canonical_facts: vec![blue.clone()],
        relationship_updates: Vec::new(),
        accept_world_rule_risks: false,
        accept_continuity_risks: false,
        continuity_gate: None,
    })
    .await
    .unwrap();

    // An unbounded, non-superseding eye_color = brown contradicts canon and
    // must be blocked by the write-time continuity gate.
    let mut brown = blue.clone();
    brown.value_text = Some("brown".into());
    let blocked = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: proj.project_id.clone(),
            scene_id: scene.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: vec![brown.clone()],
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: None,
        })
        .await;
    assert!(
        blocked.is_err(),
        "contradicting canonical fact should be blocked by the continuity gate"
    );

    // The same commit goes through once the caller accepts the risk.
    let overridden = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: proj.project_id.clone(),
            scene_id: scene.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: vec![brown],
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: true,
            continuity_gate: None,
        })
        .await;
    assert!(
        overridden.is_ok(),
        "accept_continuity_risks should allow the commit: {:?}",
        overridden.err()
    );
}

#[tokio::test]
async fn commit_scene_changes_happy_path_state_and_fact() {
    use spindle_core::models::{
        CanonicalFactEntry, CanonicalFactScope, CharacterEmotionalProfileData, CharacterStatePatch,
        CharacterStatePatchEntry, CharacterVoiceProfileData, CommitSceneChangesInput,
        ContentRating, SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "csc".into(),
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

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "Warden".into(),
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

    let tal = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Tal".into(),
            summary: "Scout".into(),
            role: "ally".into(),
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

    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara stood at the Ash Gate.".into(),
            summary: "stage".into(),
            content_rating: ContentRating::General,
            tone: Some("grim".into()),
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let out = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: proj.project_id.clone(),
            scene_id: scene.scene_id.clone(),
            character_states: vec![CharacterStatePatchEntry {
                character_id: mara.character_id.clone(),
                changes: CharacterStatePatch {
                    emotional_state: std::collections::BTreeMap::new(),
                    goals: None,
                    status: Some(vec!["bracing for the dark".into()]),
                    notes: None,
                    source_summary: None,
                },
            }],
            canonical_facts: vec![CanonicalFactEntry {
                fact_type: None,
                key: None,
                value: None,
                subject_table: Some("character".into()),
                subject_id: Some(mara.character_id.clone()),
                predicate: Some("oath".into()),
                value_kind: Some("string".into()),
                value_text: Some("ash gate warden".into()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: Some(CanonicalFactScope::Invariant),
                valid_from: None,
                valid_until: None,
                context: None,
                supersedes_fact_id: None,
            }],
            relationship_updates: vec![spindle_core::models::RelationshipUpdateEntry {
                character_a_id: mara.character_id.clone(),
                character_b_id: tal.character_id.clone(),
                trust_delta: 2,
                tension_delta: 1,
                reason: "Mara accepts Tal's warning at the gate.".into(),
            }],
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: Some(spindle_core::models::CommitContinuityGate::Off),
        })
        .await
        .unwrap();

    assert_eq!(out.scene_id, scene.scene_id);
    assert_eq!(out.character_states.len(), 1, "one character state entry");
    assert!(
        out.character_states[0].state_id.is_some(),
        "character state should commit: {:?}",
        out.character_states[0].error
    );
    assert!(out.character_states[0].error.is_none());
    assert_eq!(out.canonical_facts.len(), 1, "one canonical fact entry");
    assert!(
        out.canonical_facts[0].canonical_fact_id.is_some(),
        "fact should register: {:?}",
        out.canonical_facts[0].error
    );
    assert_eq!(out.canonical_facts[0].fact_type, "oath");
    assert_eq!(out.canonical_facts[0].key, "oath");
    assert_eq!(out.relationship_updates.len(), 1);
    assert!(
        out.relationship_updates[0].relationship_id.is_some(),
        "first-contact relationship update should create a relationship: {:?}",
        out.relationship_updates[0].error
    );
    assert_eq!(out.relationship_updates[0].trust, Some(2));
    assert_eq!(out.relationship_updates[0].tension, Some(1));
    assert!(out.world_rule_hits.is_empty(), "no world rules seeded");
    // Phase-4 fan-out runs but produces nothing: the only fact has
    // scene_id == this scene's id (validators skip same-scene facts)
    // and there are no other characters / world rules / interventions.
    assert_eq!(out.findings_summary.total_count, 0);
    assert_eq!(out.findings_summary.error_count, 0);
}

/// Phase-4 fan-out wiring inside `commit_scene_changes`: with a project
/// where scene 1 has registered the canonical fact `oath -> ash gate
/// warden`, committing changes on scene 2 — whose prose mentions
/// "oath" but not "ash gate warden" — must produce a
/// `canonical_fact_prose_drift` finding in `findings_summary`.
#[tokio::test]
async fn commit_scene_changes_populates_phase_four_findings_summary() {
    use spindle_core::models::{
        CanonicalFactEntry, CanonicalFactScope, CharacterEmotionalProfileData, CharacterStatePatch,
        CharacterStatePatchEntry, CharacterVoiceProfileData, CommitSceneChangesInput,
        ContentRating, CreateBookInput, CreateChapterInput, SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "ph4-commit".into(),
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

    svc.create_book(CreateBookInput {
        project_id: proj.project_id.clone(),
        title: Some("Book One".into()),
    })
    .await
    .unwrap();
    svc.create_chapter(CreateChapterInput {
        project_id: proj.project_id.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(1),
        title: Some("Chapter One".into()),
    })
    .await
    .unwrap();
    svc.create_chapter(CreateChapterInput {
        project_id: proj.project_id.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(2),
        title: Some("Chapter Two".into()),
    })
    .await
    .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "Warden".into(),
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

    // Scene 1: register the canonical fact (mara.oath = "ash gate warden")
    // by saving the scene then committing the fact against scene 1.
    let scene1 = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara swore her oath at the Ash Gate.".into(),
            summary: "establishment".into(),
            content_rating: ContentRating::General,
            tone: Some("grim".into()),
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();
    svc.commit_scene_changes(CommitSceneChangesInput {
        project_id: proj.project_id.clone(),
        scene_id: scene1.scene_id.clone(),
        character_states: Vec::new(),
        canonical_facts: vec![CanonicalFactEntry {
            fact_type: None,
            key: None,
            value: None,
            subject_table: Some("character".into()),
            subject_id: Some(mara.character_id.clone()),
            predicate: Some("eye color".into()),
            value_kind: Some("string".into()),
            value_text: Some("amber".into()),
            value_number: None,
            value_unit: None,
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
        continuity_gate: Some(spindle_core::models::CommitContinuityGate::Off),
    })
    .await
    .unwrap();

    // Scene 2: prose gives a conflicting eye colour for the same character.
    // The Phase-4 canonical-fact validator should fire on positive
    // contradiction evidence, not merely on a key mention.
    let scene2 = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara's eyes were a flat brown in the lantern light.".into(),
            summary: "drift beat".into(),
            content_rating: ContentRating::General,
            tone: Some("grim".into()),
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let out = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: proj.project_id.clone(),
            scene_id: scene2.scene_id.clone(),
            character_states: vec![CharacterStatePatchEntry {
                character_id: mara.character_id.clone(),
                changes: CharacterStatePatch {
                    emotional_state: std::collections::BTreeMap::new(),
                    goals: None,
                    status: Some(vec!["bracing for the dark".into()]),
                    notes: None,
                    source_summary: None,
                },
            }],
            canonical_facts: Vec::new(),
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: Some(spindle_core::models::CommitContinuityGate::Off),
        })
        .await
        .unwrap();

    // The summary must reflect the Phase-4 drift finding.
    assert!(
        out.findings_summary.total_count >= 1,
        "expected at least one Phase-4 finding, got summary: {:?}",
        out.findings_summary
    );
    assert!(
        out.findings_summary
            .by_check
            .get("canonical_fact_prose_drift")
            .copied()
            .unwrap_or(0)
            >= 1,
        "expected a canonical_fact_prose_drift finding, got summary: {:?}",
        out.findings_summary
    );
}

#[tokio::test]
async fn commit_scene_changes_is_atomic_on_midway_failure() {
    use spindle_core::models::{
        CanonicalFactEntry, CanonicalFactScope, CharacterEmotionalProfileData, CharacterStatePatch,
        CharacterStatePatchEntry, CharacterVoiceProfileData, CommitContinuityGate,
        CommitSceneChangesInput, ContentRating, CreateCharacterInput, CreateProjectInput,
        RelationshipUpdateEntry, SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "atomic-commit".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "all or nothing".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let char_a = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Aria".to_string(),
            summary: "Protagonist.".to_string(),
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

    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Aria stood in the courtyard and learned the truth.".to_string(),
            summary: "Aria learns a truth.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    // Attempt a commit_scene_changes where the first character_state and canonical_fact are valid,
    // but a relationship_update references a nonexistent character, causing a mid-way failure.
    let res = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: project.project_id.clone(),
            scene_id: scene.scene_id.clone(),
            character_states: vec![CharacterStatePatchEntry {
                character_id: char_a.character_id.clone(),
                changes: CharacterStatePatch {
                    emotional_state: std::collections::BTreeMap::new(),
                    goals: Some(vec!["find the truth".to_string()]),
                    status: Some(vec!["unharmed".to_string()]),
                    notes: None,
                    source_summary: Some("courtyard scene".to_string()),
                },
            }],
            canonical_facts: vec![CanonicalFactEntry {
                fact_type: None,
                key: None,
                value: None,
                subject_table: Some("project".to_string()),
                subject_id: Some(project.project_id.clone()),
                predicate: Some("courtyard_fountain".to_string()),
                value_kind: Some("string".to_string()),
                value_text: Some("dry".to_string()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: Some(CanonicalFactScope::Invariant),
                valid_from: None,
                valid_until: None,
                context: None,
                supersedes_fact_id: None,
            }],
            relationship_updates: vec![RelationshipUpdateEntry {
                character_a_id: char_a.character_id.clone(),
                character_b_id: "nonexistent-character-id".to_string(),
                trust_delta: 10,
                tension_delta: -5,
                reason: "broken ref".to_string(),
            }],
            accept_world_rule_risks: true,
            accept_continuity_risks: true,
            continuity_gate: Some(CommitContinuityGate::WarnOnly),
        })
        .await;

    assert!(
        res.is_err(),
        "commit_scene_changes should fail on invalid character_b_id"
    );

    // Verify that the earlier scene character_state, progression_event, and canonical_fact were rolled back.
    let states = svc
        .repository
        .list_character_states_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert!(
        states.iter().all(|s| s.scene_id.is_none()),
        "scene character_state must be rolled back (only initial create_character state may exist)"
    );

    let events = svc
        .repository
        .list_all_progression_events(&project.project_id)
        .await
        .unwrap();
    assert!(events.is_empty(), "progression_event must be rolled back");

    let facts = svc
        .repository
        .list_canonical_facts_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert!(facts.is_empty(), "canonical_fact must be rolled back");
}

#[tokio::test]
async fn relationship_updates_are_idempotent_per_scene_and_replace_across_recommit_and_mining() {
    use crate::sqlite::repository::StageCanonDeltaParams;
    use spindle_core::models::{
        CanonDeltaDecisionInput, CharacterEmotionalProfileData, CharacterVoiceProfileData,
        CommitContinuityGate, CommitSceneChangesInput, ContentRating, CreateCharacterInput,
        CreateProjectInput, CreateRelationshipInput, DecideCanonDeltasInput,
        RelationshipUpdateEntry, SaveSceneDraftInput, UpdateRelationshipInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "rel-idempotency".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "no double counting".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let char_a = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Rowan".to_string(),
            summary: "Knight.".to_string(),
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

    let char_b = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Sylvi".to_string(),
            summary: "Scout.".to_string(),
            role: "deuteragonist".to_string(),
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

    svc.create_relationship(CreateRelationshipInput {
        character_a_id: char_a.character_id.clone(),
        character_b_id: char_b.character_id.clone(),
        relationship_type: "companions".to_string(),
        initial_trust: 50,
        initial_tension: 30,
        dynamics: vec!["wary allies".to_string()],
    })
    .await
    .unwrap();

    let scene1 = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Rowan handed Sylvi a ration pack by the fire.".to_string(),
            summary: "Rowan and Sylvi share camp.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    // First commit of scene 1 applies +10 trust, -5 tension (50 -> 60, 30 -> 25).
    let out1 = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: project.project_id.clone(),
            scene_id: scene1.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: Vec::new(),
            relationship_updates: vec![RelationshipUpdateEntry {
                character_a_id: char_a.character_id.clone(),
                character_b_id: char_b.character_id.clone(),
                trust_delta: 10,
                tension_delta: -5,
                reason: "shared rations".to_string(),
            }],
            accept_world_rule_risks: true,
            accept_continuity_risks: true,
            continuity_gate: Some(CommitContinuityGate::WarnOnly),
        })
        .await
        .unwrap();
    assert_eq!(out1.relationship_updates[0].trust, Some(60));
    assert_eq!(out1.relationship_updates[0].tension, Some(25));

    // A save point must preserve the per-scene ledger alongside totals.
    let saved = svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "relationship-ledger".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.restore_save_point(spindle_core::models::RestoreSavePointInput {
        project_id: project.project_id.clone(),
        save_point_id: saved.save_point_id.clone(),
    })
    .await
    .unwrap();

    // Recommitting the same scene with the same delta must be idempotent (60, not 70).
    let out2 = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: project.project_id.clone(),
            scene_id: scene1.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: Vec::new(),
            relationship_updates: vec![RelationshipUpdateEntry {
                character_a_id: char_a.character_id.clone(),
                character_b_id: char_b.character_id.clone(),
                trust_delta: 10,
                tension_delta: -5,
                reason: "shared rations".to_string(),
            }],
            accept_world_rule_risks: true,
            accept_continuity_risks: true,
            continuity_gate: Some(CommitContinuityGate::WarnOnly),
        })
        .await
        .unwrap();
    assert_eq!(out2.relationship_updates[0].trust, Some(60));
    assert_eq!(out2.relationship_updates[0].tension, Some(25));

    // Omitting the restored contribution must reverse it back to baseline.
    svc.commit_scene_changes(CommitSceneChangesInput {
        project_id: project.project_id.clone(),
        scene_id: scene1.scene_id.clone(),
        character_states: Vec::new(),
        canonical_facts: Vec::new(),
        relationship_updates: Vec::new(),
        accept_world_rule_risks: true,
        accept_continuity_risks: true,
        continuity_gate: Some(CommitContinuityGate::WarnOnly),
    })
    .await
    .unwrap();
    let removed = svc
        .repository
        .list_relationships_by_branch(&project.branch_id)
        .await
        .unwrap();
    assert_eq!((removed[0].trust, removed[0].tension), (50, 30));
    svc.restore_save_point(spindle_core::models::RestoreSavePointInput {
        project_id: project.project_id.clone(),
        save_point_id: saved.save_point_id,
    })
    .await
    .unwrap();

    // Recommitting the revised scene with an updated delta (+15 trust, -10 tension)
    // replaces the scene's prior (+10, -5) delta -> (65, 20).
    let out3 = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: project.project_id.clone(),
            scene_id: scene1.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: Vec::new(),
            relationship_updates: vec![RelationshipUpdateEntry {
                character_a_id: char_a.character_id.clone(),
                character_b_id: char_b.character_id.clone(),
                trust_delta: 15,
                tension_delta: -10,
                reason: "saved from ambush".to_string(),
            }],
            accept_world_rule_risks: true,
            accept_continuity_risks: true,
            continuity_gate: Some(CommitContinuityGate::WarnOnly),
        })
        .await
        .unwrap();
    assert_eq!(out3.relationship_updates[0].trust, Some(65));
    assert_eq!(out3.relationship_updates[0].tension, Some(20));

    // Accepting a mined `relationship_shift` canon delta for the same scene replaces the scene's
    // effective delta (+20 trust, -8 tension -> 70, 22) rather than double-counting on top of the
    // continuity package.
    let staged_delta = svc
        .repository
        .stage_canon_delta(StageCanonDeltaParams {
            project_id: project.project_id.clone(),
            branch_id: project.branch_id.clone(),
            scene_id: scene1.scene_id.clone(),
            authoring_run_id: None,
            delta_class: "relationship_shift".to_string(),
            target_id: None,
            payload: serde_json::json!({
                "character_a_id": char_a.character_id,
                "character_b_id": char_b.character_id,
                "trust_delta": 20,
                "tension_delta": -8,
                "reason": "swore an oath",
                "scene_id": scene1.scene_id
            }),
            evidence: "Rowan handed Sylvi a ration pack by the fire.".to_string(),
            confidence: "high".to_string(),
        })
        .await
        .unwrap();

    let decide_out = svc
        .decide_canon_deltas(DecideCanonDeltasInput {
            project_id: project.project_id.clone(),
            decided_by: None,
            decisions: vec![CanonDeltaDecisionInput {
                delta_id: staged_delta.id,
                action: "apply".to_string(),
                edit: None,
                note: None,
            }],
        })
        .await
        .unwrap();
    assert_eq!(decide_out.applied_count, 1);

    let rels_after_mining = svc
        .repository
        .list_relationships_by_branch(&project.branch_id)
        .await
        .unwrap();
    assert_eq!(rels_after_mining.len(), 1);
    assert_eq!(rels_after_mining[0].trust, 70);
    assert_eq!(rels_after_mining[0].tension, 22);

    // Older snapshots have no ledger table. Restore their totals without
    // retaining ledger entries from the live branch's later state.
    let mut legacy = svc
        .build_project_export_payload(
            &project.project_id,
            "spindle-save-point-v1",
            std::collections::BTreeMap::new(),
        )
        .await
        .unwrap()
        .payload;
    legacy["tables"]
        .as_object_mut()
        .unwrap()
        .remove("relationship_scene_delta");
    let legacy_snapshot = build_branch_restore_snapshot(
        &svc.repository,
        &project.project_id,
        &project.branch_id,
        &legacy,
    )
    .await
    .unwrap();
    svc.repository
        .restore_branch_snapshot(&project.project_id, &project.branch_id, &legacy_snapshot)
        .await
        .unwrap();
    let legacy_rels = svc
        .repository
        .list_relationships_by_branch(&project.branch_id)
        .await
        .unwrap();
    assert_eq!((legacy_rels[0].trust, legacy_rels[0].tension), (70, 22));
    let legacy_ledger = svc
        .repository
        .dump_table_by_column("relationship_scene_delta", "branch_id", &project.branch_id)
        .await
        .unwrap();
    assert!(legacy_ledger.is_empty());

    // A second scene accumulates its delta on top of scene 1 (70 + 5 = 75, 22 - 2 = 20).
    let scene2 = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            full_text: "Rowan and Sylvi crossed the bridge together.".to_string(),
            summary: "Rowan and Sylvi cross the bridge.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let out_scene2 = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: char_a.character_id.clone(),
            character_b_id: char_b.character_id.clone(),
            trust_delta: Some(5),
            tension_delta: Some(-2),
            reason: "crossed bridge".to_string(),
            scene_id: Some(scene2.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(out_scene2.trust, 75);
    assert_eq!(out_scene2.tension, 20);
}

#[tokio::test]
async fn relationship_child_materialization_isolates_later_parent_updates() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating, CreateBranchInput,
        CreateCharacterInput, CreateProjectInput, CreateRelationshipInput, SaveSceneDraftInput,
        SwitchBranchInput, UpdateRelationshipInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "rel-branch-isolation".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "branch-isolated relationship deltas".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let char_a = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Alden".to_string(),
            summary: "Knight.".to_string(),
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

    let char_b = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Bryn".to_string(),
            summary: "Mage.".to_string(),
            role: "deuteragonist".to_string(),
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

    // Parent (main) starts with trust 50, tension 20.
    svc.create_relationship(CreateRelationshipInput {
        character_a_id: char_a.character_id.clone(),
        character_b_id: char_b.character_id.clone(),
        relationship_type: "allies".to_string(),
        initial_trust: 50,
        initial_tension: 20,
        dynamics: Vec::new(),
    })
    .await
    .unwrap();

    let main_scene_a = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Alden and Bryn met at the camp.".to_string(),
            summary: "Scene A on main.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let main_scene_c = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 3,
            full_text: "Alden and Bryn shared watch.".to_string(),
            summary: "Scene C on main.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    // Parent applies +10 at scene C before child branches (parent trust = 60).
    let main_c_initial = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: char_a.character_id.clone(),
            character_b_id: char_b.character_id.clone(),
            trust_delta: Some(10),
            tension_delta: Some(-2),
            reason: "parent scene C initial".to_string(),
            scene_id: Some(main_scene_c.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(main_c_initial.trust, 60);
    assert_eq!(main_c_initial.tension, 18);

    // Create and switch to child branch `alt-rel`.
    let child_branch = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            name: "alt-rel".to_string(),
            description: Some("child branch relationship test".to_string()),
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

    // Child applies +5 in scene B (materializing child relationship at 60 + 5 = 65).
    let child_scene_b = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            full_text: "Alden and Bryn crossed the river on child branch.".to_string(),
            summary: "Scene B on child.".to_string(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();
    let child_after_b = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: char_a.character_id.clone(),
            character_b_id: char_b.character_id.clone(),
            trust_delta: Some(5),
            tension_delta: Some(-1),
            reason: "child scene B".to_string(),
            scene_id: Some(child_scene_b.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(child_after_b.trust, 65);
    assert_eq!(child_after_b.tension, 17);

    // Switch back to main (parent) and apply:
    // 1. +10 in scene A (which had no delta when child materialized)
    // 2. +25 in scene C (replacing parent's earlier +10 after child already materialized)
    let main_branch_id = child_branch.parent_branch_id.clone();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: main_branch_id,
    })
    .await
    .unwrap();

    let main_after_a = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: char_a.character_id.clone(),
            character_b_id: char_b.character_id.clone(),
            trust_delta: Some(10),
            tension_delta: Some(-5),
            reason: "parent scene A after child materialized".to_string(),
            scene_id: Some(main_scene_a.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(main_after_a.trust, 70);

    let main_after_c_update = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: char_a.character_id.clone(),
            character_b_id: char_b.character_id.clone(),
            trust_delta: Some(25),
            tension_delta: Some(-6),
            reason: "parent scene C updated after child materialized".to_string(),
            scene_id: Some(main_scene_c.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(main_after_c_update.trust, 85);

    // Switch back to child branch.
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child_branch.branch_id.clone(),
    })
    .await
    .unwrap();

    // Child applies +3 at scene A: must NOT subtract parent's post-materialization +10.
    // Expected trust: 65 + 3 = 68 (not 58).
    let child_after_a = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: char_a.character_id.clone(),
            character_b_id: char_b.character_id.clone(),
            trust_delta: Some(3),
            tension_delta: Some(1),
            reason: "child scene A".to_string(),
            scene_id: Some(main_scene_a.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        child_after_a.trust, 68,
        "child must not subtract parent's post-materialization scene A delta"
    );
    assert_eq!(child_after_a.tension, 18);

    // Child overrides scene C with +4: must subtract the +10 that WAS included in
    // child's materialized baseline, NOT parent's later +25.
    // Expected trust: 68 - 10 + 4 = 62.
    let child_after_c = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: char_a.character_id.clone(),
            character_b_id: char_b.character_id.clone(),
            trust_delta: Some(4),
            tension_delta: Some(-3),
            reason: "child scene C override".to_string(),
            scene_id: Some(main_scene_c.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        child_after_c.trust, 62,
        "child must subtract only the inherited +10 delta included at materialization"
    );
    assert_eq!(child_after_c.tension, 17);
}

#[tokio::test]
async fn commit_scene_changes_auto_supersedes_evolving_facts_and_preserves_invariant_guard() {
    use spindle_core::models::{
        CanonicalFactEntry, CanonicalFactScope, CheckConsistencyInput, CommitSceneChangesInput,
        ConsistencyScopeInput, ContentRating, SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "evolving-supersede".into(),
            project_type: "serial".into(),
            genre: "litrpg".into(),
            reader_contract: ReaderContract {
                promise: "Tight resource accounting.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let scene1 = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Fen counted three full power cells and titanium hull plating.".into(),
            summary: "Scene 1".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: proj.project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();

    let scene2 = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            chapter_id: None,
            scene_order: 1,
            full_text: "Fen drained all three cells down to zero.".into(),
            summary: "Scene 2".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    // Commit evolving counter (decoupled extraction shape: subject_table = None)
    // plus an invariant backstory fact.
    let evolving_3 = CanonicalFactEntry {
        fact_type: Some("inventory".into()),
        key: Some("fen_power_cells".into()),
        value: Some("3".into()),
        subject_table: None,
        subject_id: None,
        predicate: None,
        value_kind: None,
        value_text: None,
        value_number: None,
        value_unit: None,
        value_json: None,
        aliases: Vec::new(),
        scope: Some(CanonicalFactScope::Evolving),
        valid_from: None,
        valid_until: None,
        context: None,
        supersedes_fact_id: None,
    };
    let invariant_hull = CanonicalFactEntry {
        fact_type: Some("world_rule".into()),
        key: None,
        value: None,
        subject_table: Some("character".into()),
        subject_id: Some("character:fen".into()),
        predicate: Some("hull_alloy".into()),
        value_kind: Some("string".into()),
        value_text: Some("titanium".into()),
        value_number: None,
        value_unit: None,
        value_json: None,
        aliases: Vec::new(),
        scope: Some(CanonicalFactScope::Invariant),
        valid_from: None,
        valid_until: None,
        context: None,
        supersedes_fact_id: None,
    };
    svc.commit_scene_changes(CommitSceneChangesInput {
        project_id: proj.project_id.clone(),
        scene_id: scene1.scene_id.clone(),
        character_states: Vec::new(),
        canonical_facts: vec![evolving_3.clone(), invariant_hull.clone()],
        relationship_updates: Vec::new(),
        accept_world_rule_risks: false,
        accept_continuity_risks: false,
        continuity_gate: None,
    })
    .await
    .unwrap();

    // Scene 2 updates fen_power_cells with scope = Evolving and no explicit
    // supersedes_fact_id: must supersede Scene 1's evolving fact cleanly.
    let mut evolving_0 = evolving_3;
    evolving_0.value = Some("0".into());
    evolving_0.context = Some("drained".into());
    let sc2_out = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: proj.project_id.clone(),
            scene_id: scene2.scene_id.clone(),
            character_states: Vec::new(),
            canonical_facts: vec![evolving_0],
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: None,
        })
        .await
        .unwrap();
    assert_eq!(sc2_out.canonical_facts.len(), 1);
    assert!(
        sc2_out.canonical_facts[0].superseded_fact_id.is_some(),
        "prior evolving fact must be auto-superseded: {:?}",
        sc2_out.canonical_facts[0]
    );

    let consistency = svc
        .check_consistency(CheckConsistencyInput {
            deep_scan_offset: None,
            budget_tokens: None,
            project_id: proj.project_id.clone(),
            scope: ConsistencyScopeInput::full(),
            checks: vec!["canonical_fact_consistency".to_string()],
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
        })
        .await
        .unwrap();
    assert!(
        consistency.issues.is_empty(),
        "evolving updates must leave zero canonical_fact_consistency issues: {:?}",
        consistency.issues
    );

    // An invariant fact must STILL fail the continuity gate even if an incoming
    // contradictory update tries to tag itself scope = Evolving.
    let mut conflicting_hull = invariant_hull;
    conflicting_hull.value_text = Some("ceramic".into());
    conflicting_hull.scope = Some(CanonicalFactScope::Evolving);
    let err = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: proj.project_id.clone(),
            scene_id: scene2.scene_id,
            character_states: Vec::new(),
            canonical_facts: vec![conflicting_hull],
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: None,
        })
        .await;
    assert!(
        err.is_err(),
        "contradicting an active invariant fact must still be blocked even if incoming scope is Evolving"
    );
}

async fn seed_fact_audit_scenes(
    svc: &SqliteSpindleService,
    name: &str,
) -> (String, String, String) {
    use spindle_core::models::{CreateChapterInput, SaveSceneDraftInput};

    let project = svc
        .create_project(CreateProjectInput {
            name: name.into(),
            project_type: "serial".into(),
            genre: "science-fiction".into(),
            reader_contract: ReaderContract {
                promise: "A precise account of an expedition.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let project_id = project.project_id;
    svc.create_chapter(CreateChapterInput {
        project_id: project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();

    let mut scene_ids = Vec::new();
    for (chapter, prose) in [
        (1, "Three spare cells sat in the locker."),
        (2, "The expedition used the last spare cell."),
    ] {
        let scene = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project_id.clone(),
                book_number: 1,
                chapter_number: chapter,
                scene_order: 1,
                full_text: prose.into(),
                summary: prose.into(),
                ..Default::default()
            })
            .await
            .unwrap();
        scene_ids.push(scene.scene_id);
    }
    (project_id, scene_ids.remove(0), scene_ids.remove(0))
}

fn fact_audit_commit(
    project_id: &str,
    scene_id: &str,
    key: &str,
    value: &str,
    scope: spindle_core::models::CanonicalFactScope,
) -> spindle_core::models::CommitSceneChangesInput {
    use spindle_core::models::{CanonicalFactEntry, CommitSceneChangesInput};

    CommitSceneChangesInput {
        project_id: project_id.into(),
        scene_id: scene_id.into(),
        character_states: Vec::new(),
        canonical_facts: vec![CanonicalFactEntry {
            fact_type: None,
            key: Some(key.into()),
            value: Some(value.into()),
            subject_table: None,
            subject_id: None,
            predicate: None,
            value_kind: None,
            value_text: None,
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: Some(scope),
            valid_from: None,
            valid_until: None,
            context: None,
            supersedes_fact_id: None,
        }],
        relationship_updates: Vec::new(),
        accept_world_rule_risks: false,
        accept_continuity_risks: false,
        continuity_gate: None,
    }
}

#[tokio::test]
async fn commit_scene_changes_blocks_conflicting_default_project_fact() {
    use spindle_core::models::CanonicalFactScope::Invariant;

    let (tmp, svc) = fresh_service().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "project-fact-gate").await;
    svc.commit_scene_changes(fact_audit_commit(
        &project,
        &first_scene,
        "expedition_motto",
        "Keep a watch.",
        Invariant,
    ))
    .await
    .unwrap();

    let before = svc.repository().get_scene(&second_scene).await.unwrap();
    let history = svc
        .repository()
        .list_scene_versions(&second_scene)
        .await
        .unwrap();
    let activity = svc
        .repository()
        .list_recent_session_activity(&project, &before.branch_id, 20)
        .await
        .unwrap();

    let rejected = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "expedition_motto",
            "Travel alone.",
            Invariant,
        ))
        .await;
    let error = rejected.expect_err("conflicting project facts must trip the default gate");
    assert!(error.to_string().contains("expedition_motto"));
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let stored = repo
        .list_active_canonical_facts_by_project(&project)
        .await
        .unwrap();
    let values: Vec<_> = stored
        .iter()
        .filter(|fact| fact.predicate == "expedition_motto")
        .filter_map(|fact| fact.value_text.as_deref())
        .collect();
    assert_eq!(values, ["Keep a watch."]);
    assert_eq!(
        repo.get_scene(&second_scene).await.unwrap().full_text,
        before.full_text
    );
    assert_eq!(
        repo.list_scene_versions(&second_scene)
            .await
            .unwrap()
            .iter()
            .map(|v| &v.id)
            .collect::<Vec<_>>(),
        history.iter().map(|v| &v.id).collect::<Vec<_>>()
    );
    assert_eq!(
        repo.list_recent_session_activity(&project, &before.branch_id, 20)
            .await
            .unwrap()
            .iter()
            .map(|row| &row.id)
            .collect::<Vec<_>>(),
        activity.iter().map(|row| &row.id).collect::<Vec<_>>()
    );
}

#[tokio::test]
async fn commit_scene_changes_preserves_project_fact_warning_and_override() {
    use spindle_core::models::{CanonicalFactScope::Invariant, CommitContinuityGate::WarnOnly};

    for (gate, accept_risks) in [(Some(WarnOnly), false), (None, true)] {
        let (tmp, svc) = fresh_service_local().await;
        let (project, first_scene, second_scene) =
            seed_fact_audit_scenes(&svc, "project-fact-override").await;
        let first = fact_audit_commit(&project, &first_scene, "motto", "Keep a watch.", Invariant);
        svc.commit_scene_changes(first).await.unwrap();

        let mut second =
            fact_audit_commit(&project, &second_scene, "motto", "Travel alone.", Invariant);
        second.canonical_facts[0].subject_table = Some("project".into());
        second.canonical_facts[0].subject_id = Some(project.clone());
        second.continuity_gate = gate;
        second.accept_continuity_risks = accept_risks;
        let output = svc.commit_scene_changes(second).await.unwrap();
        assert_eq!(output.canonical_facts.len(), 1);
        assert!(output.canonical_facts[0].canonical_fact_id.is_some());
        assert_eq!(output.blocking_continuity_findings.len(), 1);
        let finding = &output.blocking_continuity_findings[0];
        assert_eq!(finding.check_type, "canonical_fact_consistency");
        assert!(finding.message.contains("motto"));

        drop(svc);
        let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
            .await
            .unwrap();
        let repo = Repository::new(pool, tmp.path().join("data"));
        let facts = repo
            .list_active_canonical_facts_by_project(&project)
            .await
            .unwrap();
        let mut values = facts
            .iter()
            .map(|fact| fact.value_text.as_deref().unwrap())
            .collect::<Vec<_>>();
        values.sort_unstable();
        assert_eq!(values, ["Keep a watch.", "Travel alone."]);
        let override_fact = facts
            .iter()
            .find(|fact| fact.value_text.as_deref() == Some("Travel alone."))
            .unwrap();
        assert_eq!(override_fact.subject_id.as_deref(), Some(project.as_str()));
    }
}

#[tokio::test]
async fn commit_scene_changes_compares_the_typed_numeric_value() {
    use spindle_core::models::CanonicalFactScope::Invariant;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "project-typed-value").await;
    let entry = |scene: &str, value| {
        let mut input = fact_audit_commit(&project, scene, "spare_cells", "inventory", Invariant);
        let fact = &mut input.canonical_facts[0];
        fact.subject_table = Some("project".into());
        fact.value_text = fact.value.take();
        fact.value_kind = Some("number".into());
        fact.value_number = Some(value);
        input
    };
    let first = svc
        .commit_scene_changes(entry(&first_scene, 3.0))
        .await
        .unwrap();
    assert_eq!(first.canonical_facts.len(), 1);
    let error = svc
        .commit_scene_changes(entry(&second_scene, 0.0))
        .await
        .expect_err("the identical legacy label must not mask the changed number");
    assert!(error.to_string().contains("spare_cells"));

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let facts = repo
        .list_active_canonical_facts_by_project(&project)
        .await
        .unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].value_kind, "number");
    assert_eq!(facts[0].value_number, Some(3.0));
    assert_eq!(facts[0].value_text, None);
}

#[tokio::test]
async fn commit_scene_changes_evolves_a_fact_with_either_project_subject_form() {
    use spindle_core::models::CanonicalFactScope::Evolving;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "evolving-project-alias").await;
    let mut first = fact_audit_commit(&project, &first_scene, "spare_cells", "3", Evolving);
    first.canonical_facts[0].subject_table = Some("project".into());
    first.canonical_facts[0].subject_id = Some(project.clone());
    let first = svc.commit_scene_changes(first).await.unwrap();
    let first_id = first.canonical_facts[0]
        .canonical_fact_id
        .as_deref()
        .unwrap();

    let second = fact_audit_commit(&project, &second_scene, "spare_cells", "0", Evolving);
    let second = svc.commit_scene_changes(second).await.unwrap();
    assert_eq!(
        second.canonical_facts[0].superseded_fact_id.as_deref(),
        Some(first_id)
    );

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let active = repo
        .list_active_canonical_facts_by_project(&project)
        .await
        .unwrap();
    assert_eq!(active.len(), 1);
    assert_eq!(active[0].value_text.as_deref(), Some("0"));
    let previous = repo.get_canonical_fact(first_id).await.unwrap();
    assert_eq!(previous.subject_id.as_deref(), Some(project.as_str()));
    assert_eq!(previous.superseded_by, None);
    assert_eq!(active[0].supersedes_fact_id, None);
    let branch = active[0].branch_id.as_str();
    assert_eq!(
        stored_cells(&repo, &project, branch, &fact_cursor(1, 1, 2)).await,
        ["3"]
    );
    assert_eq!(
        stored_cells(&repo, &project, branch, &fact_cursor(1, 2, 2)).await,
        ["0"]
    );
}

async fn briefing_spare_cells(
    svc: &SqliteSpindleService,
    project: &str,
    chapter_number: i32,
) -> Vec<String> {
    use spindle_core::models::{ContextFormat, GetChapterBriefingInput};

    let briefing = svc
        .get_chapter_briefing(GetChapterBriefingInput {
            project_id: project.into(),
            book_number: 1,
            chapter_number,
            scene_order: Some(2),
            character_ids: Vec::new(),
            location_id: None,
            format: Some(ContextFormat::Json),
            budget_tokens: Some(4000),
            recent_chapter_limit: None,
            token_budget: None,
        })
        .await
        .unwrap();
    briefing
        .canonical_facts
        .into_iter()
        .filter(|fact| fact.predicate == "spare_cells")
        .filter_map(|fact| fact.value_text)
        .collect()
}

#[tokio::test]
async fn evolving_scene_facts_remain_available_as_of_their_chapter() {
    use spindle_core::models::CanonicalFactScope::Evolving;

    let (_tmp, svc) = fresh_service().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "evolving-fact-history").await;
    for (scene, value) in [(&first_scene, "3"), (&second_scene, "0")] {
        svc.commit_scene_changes(fact_audit_commit(
            &project,
            scene,
            "spare_cells",
            value,
            Evolving,
        ))
        .await
        .unwrap();
    }

    assert_eq!(briefing_spare_cells(&svc, &project, 2).await, ["0"]);
    assert_eq!(briefing_spare_cells(&svc, &project, 1).await, ["3"]);
}

#[tokio::test]
async fn evolving_scene_fact_inserted_out_of_order_keeps_later_value() {
    use spindle_core::models::CanonicalFactScope::Evolving;

    let (_tmp, svc) = fresh_service().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "evolving-fact-backfill").await;
    for (scene, value) in [(&second_scene, "0"), (&first_scene, "3")] {
        svc.commit_scene_changes(fact_audit_commit(
            &project,
            scene,
            "spare_cells",
            value,
            Evolving,
        ))
        .await
        .unwrap();
    }

    assert_eq!(briefing_spare_cells(&svc, &project, 1).await, ["3"]);
    assert_eq!(briefing_spare_cells(&svc, &project, 2).await, ["0"]);
}

fn fact_cursor(book_number: i32, chapter_number: i32, scene_order: i32) -> StoryPlacement {
    StoryPlacement {
        book_number,
        chapter_number,
        scene_order: Some(scene_order),
        note: None,
    }
}

async fn stored_cells(
    repo: &Repository,
    project: &str,
    branch: &str,
    cursor: &StoryPlacement,
) -> Vec<String> {
    repo.list_canonical_facts_for_project_wide(project, branch, cursor)
        .await
        .unwrap()
        .into_iter()
        .filter(|fact| fact.predicate == "spare_cells")
        .filter_map(|fact| fact.value_text)
        .collect()
}

#[tokio::test]
async fn evolving_scene_fact_uses_book_scene_and_latest_revision_after_reopening() {
    use spindle_core::models::{CanonicalFactScope::Evolving, CreateBookInput, CreateChapterInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, _) = seed_fact_audit_scenes(&svc, "fact-scene-positions").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let book2 = svc
        .create_book(CreateBookInput {
            project_id: project.clone(),
            title: None,
        })
        .await
        .unwrap();
    svc.create_chapter(CreateChapterInput {
        project_id: project.clone(),
        book_number: Some(book2.book_number),
        book_id: None,
        chapter_number: Some(1),
        title: None,
    })
    .await
    .unwrap();

    let mut scene_ids = Vec::new();
    for (book_number, scene_order) in [(1, 3), (2, 1)] {
        let scene = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.clone(),
                book_number,
                chapter_number: 1,
                scene_order,
                full_text: "They count the remaining cells.".into(),
                summary: "A count.".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        scene_ids.push(scene.scene_id);
    }

    for (scene, value) in [
        (&scene_ids[1], "8"),
        (&scene_ids[0], "2"),
        (&first_scene, "3"),
        (&scene_ids[0], "1"),
    ] {
        svc.commit_scene_changes(fact_audit_commit(
            &project,
            scene,
            "spare_cells",
            value,
            Evolving,
        ))
        .await
        .unwrap();
    }

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    for (cursor, expected) in [
        (fact_cursor(1, 1, 0), &[][..]),
        (fact_cursor(1, 1, 2), &["3"][..]),
        (fact_cursor(1, 1, 3), &["1"][..]),
        (fact_cursor(1, 2, 1), &["1"][..]),
        (fact_cursor(2, 1, 1), &["8"][..]),
    ] {
        assert_eq!(
            stored_cells(&repo, &project, &branch, &cursor).await,
            expected,
            "{cursor:?}"
        );
    }
}

#[tokio::test]
async fn evolving_scene_fact_inherits_until_child_scene_and_excludes_sibling() {
    use spindle_core::models::{
        CanonicalFactScope::Evolving, CreateBranchInput, SwitchBranchInput,
    };

    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let root = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let added = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &first_scene,
            "spare_cells",
            "3",
            Evolving,
        ))
        .await
        .unwrap();
    let parent_id = added.canonical_facts[0].canonical_fact_id.as_ref().unwrap();

    let mut branches = Vec::new();
    for (name, value) in [("child", "0"), ("sibling", "7")] {
        let child = svc
            .create_branch(CreateBranchInput {
                project_id: project.clone(),
                parent_branch_id: Some(root.clone()),
                name: name.into(),
                branch_type: "alternate".into(),
                description: None,
            })
            .await
            .unwrap();
        svc.switch_branch(SwitchBranchInput {
            project_id: project.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
        let delta = svc
            .commit_scene_changes(fact_audit_commit(
                &project,
                &second_scene,
                "spare_cells",
                value,
                Evolving,
            ))
            .await
            .unwrap();
        assert_eq!(
            delta.canonical_facts[0].superseded_fact_id.as_ref(),
            Some(parent_id)
        );
        branches.push(child.branch_id);
    }

    svc.backfill_project_canon(&project).await.unwrap();
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    for (branch, at_later) in [(&root, "3"), (&branches[0], "0"), (&branches[1], "7")] {
        for (cursor, expected) in [
            (fact_cursor(1, 1, 2), "3"),
            (fact_cursor(1, 2, 2), at_later),
        ] {
            assert_eq!(
                stored_cells(&repo, &project, branch, &cursor).await,
                [expected]
            );
            let snapshot = repo
                .get_canon_projected_subject_snapshot(
                    &project,
                    branch,
                    &Subject::project(),
                    Some(&cursor),
                )
                .await
                .unwrap();
            assert_eq!(
                snapshot
                    .canonical_facts()
                    .iter()
                    .map(|fact| fact.fact.as_str())
                    .collect::<Vec<_>>(),
                [format!("spare_cells: {expected}")]
            );
        }
    }
    assert_eq!(
        repo.get_canonical_fact(parent_id)
            .await
            .unwrap()
            .superseded_by,
        None
    );
}

#[tokio::test]
async fn evolving_scene_fact_validity_is_inclusive_and_corrections_remove_old_values() {
    use spindle_core::canon::CanonCutoverModeV1;
    use spindle_core::models::CanonicalFactScope::Evolving;
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    svc.backfill_project_canon(&project).await.unwrap();
    svc.set_canon_cutover_mode(&project, CanonCutoverModeV1::DualWrite, "test")
        .await
        .unwrap();
    let mut bounded = fact_audit_commit(&project, &first_scene, "spare_cells", "3", Evolving);
    bounded.canonical_facts[0].valid_from = Some(fact_cursor(1, 1, 1));
    bounded.canonical_facts[0].valid_until = Some(fact_cursor(1, 1, 2));
    let added = svc.commit_scene_changes(bounded).await.unwrap();
    let old_id = added.canonical_facts[0].canonical_fact_id.as_ref().unwrap();
    assert_eq!(
        stored_cells(svc.repository(), &project, &branch, &fact_cursor(1, 1, 2)).await,
        ["3"]
    );
    assert!(
        stored_cells(svc.repository(), &project, &branch, &fact_cursor(1, 1, 3))
            .await
            .is_empty()
    );

    let mut correction = fact_audit_commit(&project, &second_scene, "spare_cells", "4", Evolving);
    correction.canonical_facts[0].supersedes_fact_id = Some(old_id.clone());
    let updated = svc.commit_scene_changes(correction).await.unwrap();
    let new_id = updated.canonical_facts[0]
        .canonical_fact_id
        .as_ref()
        .unwrap();

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 1, 2))
            .await
            .is_empty()
    );
    assert_eq!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 2, 1)).await,
        ["4"]
    );
    assert_eq!(
        repo.get_canonical_fact(old_id)
            .await
            .unwrap()
            .superseded_by
            .as_ref(),
        Some(new_id)
    );
    assert_eq!(
        repo.get_canonical_fact(new_id)
            .await
            .unwrap()
            .supersedes_fact_id
            .as_ref(),
        Some(old_id)
    );
    for (cursor, expected) in [
        (fact_cursor(1, 1, 2), &[][..]),
        (fact_cursor(1, 2, 1), &["spare_cells: 4"][..]),
    ] {
        let snapshot = repo
            .get_canon_projected_subject_snapshot(
                &project,
                &branch,
                &Subject::project(),
                Some(&cursor),
            )
            .await
            .unwrap();
        assert_eq!(
            snapshot
                .canonical_facts()
                .iter()
                .map(|fact| fact.fact.as_str())
                .collect::<Vec<_>>(),
            expected
        );
    }
}

#[tokio::test]
async fn evolving_scene_fact_matches_after_atomic_commit_ratification_and_backfill() {
    use crate::sqlite::repository::StageCanonDeltaParams;
    use spindle_core::models::{CanonDeltaDecisionInput, CommitSceneInput, DecideCanonDeltasInput};
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let delta = svc.repository().stage_canon_delta(StageCanonDeltaParams {
        project_id: project.clone(),
        branch_id: branch.clone(),
        scene_id: second_scene,
        authoring_run_id: None,
        delta_class: "canonical_fact".into(),
        target_id: None,
        payload: serde_json::json!({"predicate":"spare_cells", "value_text":"0", "scope":"evolving"}),
        evidence: "The last cell is spent.".into(),
        confidence: "high".into(),
    }).await.unwrap();
    let decision = svc
        .decide_canon_deltas(DecideCanonDeltasInput {
            project_id: project.clone(),
            decisions: vec![CanonDeltaDecisionInput {
                delta_id: delta.id,
                action: "apply".into(),
                edit: None,
                note: None,
            }],
            decided_by: None,
        })
        .await
        .unwrap();
    assert_eq!(decision.applied_count, 1);
    assert!(decision.results[0].applied_record_id.is_some());

    let atomic: CommitSceneInput = serde_json::from_value(serde_json::json!({
        "project_id":project, "scene_id":first_scene, "full_text":"Three cells remain.",
        "summary":"A count.", "content_rating":"General",
        "continuity":{"canonical_facts":[{"predicate":"spare_cells", "value_text":"3", "scope":"evolving"}]}
    })).unwrap();
    let committed = svc.commit_scene(atomic).await.unwrap();
    assert_eq!(committed.blocking_count, 0, "{committed:?}");
    assert_eq!(committed.applied.canonical_fact_ids.len(), 1);

    svc.backfill_project_canon(&project).await.unwrap();
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    for (cursor, value) in [(fact_cursor(1, 1, 2), "3"), (fact_cursor(1, 2, 2), "0")] {
        assert_eq!(
            stored_cells(&repo, &project, &branch, &cursor).await,
            [value]
        );
        let snapshot = repo
            .get_canon_projected_subject_snapshot(
                &project,
                &branch,
                &Subject::project(),
                Some(&cursor),
            )
            .await
            .unwrap();
        assert_eq!(
            snapshot
                .canonical_facts()
                .iter()
                .map(|fact| fact.fact.as_str())
                .collect::<Vec<_>>(),
            [format!("spare_cells: {value}")]
        );
    }
}

#[tokio::test]
async fn evolving_scene_fact_backfill_withdraws_deleted_scene_value() {
    use spindle_core::canon::CanonCutoverModeV1;
    use spindle_core::models::{CanonicalFactScope::Evolving, DeleteSceneInput};
    use spindle_core::subject::Subject;

    for mode in [CanonCutoverModeV1::Legacy, CanonCutoverModeV1::DualWrite] {
        let (tmp, svc) = fresh_service_local().await;
        let (project, first_scene, second_scene) =
            seed_fact_audit_scenes(&svc, "spare_cells").await;
        let branch = svc
            .repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id;
        if mode == CanonCutoverModeV1::DualWrite {
            svc.backfill_project_canon(&project).await.unwrap();
            svc.set_canon_cutover_mode(&project, mode, "test")
                .await
                .unwrap();
        }
        for (scene, value) in [(&first_scene, "3"), (&second_scene, "0")] {
            svc.commit_scene_changes(fact_audit_commit(
                &project,
                scene,
                "spare_cells",
                value,
                Evolving,
            ))
            .await
            .unwrap();
        }
        svc.backfill_project_canon(&project).await.unwrap();
        let deleted = svc
            .delete_scene(DeleteSceneInput {
                project_id: project.clone(),
                scene_id: Some(second_scene.clone()),
                book_number: 1,
                chapter_number: 2,
                scene_order: 1,
            })
            .await
            .unwrap();
        assert_eq!(deleted.scene_id, second_scene);
        svc.backfill_project_canon(&project).await.unwrap();

        drop(svc);
        let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
            .await
            .unwrap();
        let repo = Repository::new(pool, tmp.path().join("data"));
        let cursor = fact_cursor(1, 2, 2);
        assert_eq!(stored_cells(&repo, &project, &branch, &cursor).await, ["3"]);
        let snapshot = repo
            .get_canon_projected_subject_snapshot(
                &project,
                &branch,
                &Subject::project(),
                Some(&cursor),
            )
            .await
            .unwrap();
        assert_eq!(
            snapshot
                .canonical_facts()
                .iter()
                .map(|fact| fact.fact.as_str())
                .collect::<Vec<_>>(),
            ["spare_cells: 3"]
        );
    }
}

#[tokio::test]
async fn evolving_scene_fact_preserves_ambiguous_legacy_links_after_reopening() {
    use spindle_core::models::{CanonicalFactScope::Evolving, RegisterCanonicalFactInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "legacy-fact-links").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let mut ids = Vec::new();
    for (scene, chapter, value) in [(&first_scene, 1, "3"), (&second_scene, 2, "0")] {
        let input: RegisterCanonicalFactInput = serde_json::from_value(serde_json::json!({
            "project_id":project, "scene_id":scene, "book_number":1, "chapter_number":chapter,
            "predicate":"spare_cells", "value_text":value, "scope":Evolving,
        }))
        .unwrap();
        ids.push(
            svc.register_canonical_fact(input)
                .await
                .unwrap()
                .canonical_fact_id,
        );
    }
    // Before evolution was separated from corrections, this was the exact
    // transaction used for both intents. Neither stored edge records which.
    let old_id = ids[0].clone();
    let new_id = ids[1].clone();
    let branch_id = branch.clone();
    svc.repository()
        .with_transaction(move |tx| tx.supersede_canonical_fact(&branch_id, &old_id, &new_id))
        .await
        .unwrap();
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let svc = SqliteSpindleService::new(Repository::new(pool, tmp.path().join("data")));
    let repo = svc.repository();
    assert!(
        stored_cells(repo, &project, &branch, &fact_cursor(1, 1, 2))
            .await
            .is_empty()
    );
    assert_eq!(
        stored_cells(repo, &project, &branch, &fact_cursor(1, 2, 2)).await,
        ["0"]
    );
    assert_eq!(
        repo.get_canonical_fact(&ids[0])
            .await
            .unwrap()
            .superseded_by
            .as_ref(),
        Some(&ids[1])
    );
    assert_eq!(
        repo.get_canonical_fact(&ids[1])
            .await
            .unwrap()
            .supersedes_fact_id
            .as_ref(),
        Some(&ids[0])
    );

    // An operator can restore the verified opening value as a new assertion
    // without altering the historical audit edge or the later value.
    let entry: RegisterCanonicalFactInput = serde_json::from_value(serde_json::json!({
        "project_id":project, "scene_id":first_scene, "book_number":1, "chapter_number":1,
        "predicate":"spare_cells", "value_text":"3", "scope":Evolving,
    }))
    .unwrap();
    let restored = svc.register_canonical_fact(entry).await.unwrap();
    assert_eq!(restored.superseded_fact_id, None);

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert_eq!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 1, 2)).await,
        ["3"]
    );
    assert_eq!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 2, 2)).await,
        ["0"]
    );
    assert_eq!(
        repo.get_canonical_fact(&ids[0])
            .await
            .unwrap()
            .superseded_by
            .as_ref(),
        Some(&ids[1])
    );
}

#[tokio::test]
async fn evolving_scene_fact_atomic_commit_is_visible_in_dual_write_before_backfill() {
    use spindle_core::canon::CanonCutoverModeV1;
    use spindle_core::models::CommitSceneInput;
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, _) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    svc.backfill_project_canon(&project).await.unwrap();
    svc.set_canon_cutover_mode(&project, CanonCutoverModeV1::DualWrite, "test")
        .await
        .unwrap();
    let atomic: CommitSceneInput = serde_json::from_value(serde_json::json!({
        "project_id":project, "scene_id":first_scene, "full_text":"Three cells remain.",
        "summary":"A count.", "content_rating":"General",
        "continuity":{"canonical_facts":[{"predicate":"spare_cells", "value_text":"3", "scope":"evolving"}]}
    })).unwrap();
    let committed = svc.commit_scene(atomic).await.unwrap();
    assert_eq!(committed.blocking_count, 0, "{committed:?}");
    assert_eq!(committed.applied.canonical_fact_ids.len(), 1);

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let cursor = fact_cursor(1, 1, 2);
    assert_eq!(stored_cells(&repo, &project, &branch, &cursor).await, ["3"]);
    let snapshot = repo
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(
        snapshot
            .canonical_facts()
            .iter()
            .map(|fact| fact.fact.as_str())
            .collect::<Vec<_>>(),
        ["spare_cells: 3"]
    );
}

#[tokio::test]
async fn evolving_scene_fact_backdated_explicit_correction_hides_later_original_in_shadow() {
    use spindle_core::canon::CanonCutoverModeV1;
    use spindle_core::models::CanonicalFactScope::Evolving;
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    svc.backfill_project_canon(&project).await.unwrap();
    svc.set_canon_cutover_mode(&project, CanonCutoverModeV1::DualWrite, "test")
        .await
        .unwrap();
    let initial = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "spare_cells",
            "0",
            Evolving,
        ))
        .await
        .unwrap();
    let old_id = initial.canonical_facts[0]
        .canonical_fact_id
        .as_ref()
        .unwrap();
    let mut correction = fact_audit_commit(&project, &first_scene, "spare_cells", "4", Evolving);
    correction.canonical_facts[0].supersedes_fact_id = Some(old_id.clone());
    let corrected = svc.commit_scene_changes(correction).await.unwrap();
    assert_eq!(
        corrected.canonical_facts[0].superseded_fact_id.as_ref(),
        Some(old_id)
    );
    drop(svc);

    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let cursor = fact_cursor(1, 2, 2);
    assert_eq!(stored_cells(&repo, &project, &branch, &cursor).await, ["4"]);
    let snapshot = repo
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(
        snapshot
            .canonical_facts()
            .iter()
            .map(|fact| fact.fact.as_str())
            .collect::<Vec<_>>(),
        ["spare_cells: 4"]
    );
}

#[tokio::test]
async fn evolving_scene_fact_corrects_earlier_history_via_direct_changes() {
    check_earlier_evolving_correction(false).await;
}

#[tokio::test]
async fn evolving_scene_fact_corrects_earlier_history_via_atomic_commit() {
    check_earlier_evolving_correction(true).await;
}

async fn check_earlier_evolving_correction(atomic: bool) {
    use spindle_core::models::{CanonicalFactScope::Evolving, CommitSceneInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "historical-retcon").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let before = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &first_scene,
            "spare_cells",
            "3",
            Evolving,
        ))
        .await
        .unwrap();
    let old_id = before.canonical_facts[0]
        .canonical_fact_id
        .as_ref()
        .unwrap();
    let later = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "spare_cells",
            "0",
            Evolving,
        ))
        .await
        .unwrap();
    let later_id = later.canonical_facts[0].canonical_fact_id.as_ref().unwrap();

    let new_id = if atomic {
        let input: CommitSceneInput = serde_json::from_value(serde_json::json!({
            "project_id":project, "scene_id":first_scene, "full_text":"Four cells remain.",
            "summary":"A corrected count.", "content_rating":"General",
            "continuity":{"canonical_facts":[{
                "predicate":"spare_cells", "value_text":"4", "scope":"evolving",
                "supersedes_fact_id":old_id
            }]}
        }))
        .unwrap();
        let out = svc.commit_scene(input).await.unwrap();
        assert_eq!(out.blocking_count, 0, "{out:?}");
        assert_eq!(out.applied.canonical_fact_ids.len(), 1);
        out.applied.canonical_fact_ids[0].clone()
    } else {
        let mut input = fact_audit_commit(&project, &first_scene, "spare_cells", "4", Evolving);
        input.canonical_facts[0].supersedes_fact_id = Some(old_id.clone());
        let out = svc.commit_scene_changes(input).await.unwrap();
        assert_eq!(
            out.canonical_facts[0].superseded_fact_id.as_ref(),
            Some(old_id)
        );
        out.canonical_facts[0].canonical_fact_id.clone().unwrap()
    };

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert_eq!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 1, 2)).await,
        ["4"]
    );
    assert_eq!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 2, 2)).await,
        ["0"]
    );
    assert_eq!(
        repo.get_canonical_fact(old_id)
            .await
            .unwrap()
            .superseded_by
            .as_ref(),
        Some(&new_id)
    );
    assert_eq!(
        repo.get_canonical_fact(&new_id)
            .await
            .unwrap()
            .supersedes_fact_id
            .as_ref(),
        Some(old_id)
    );
    assert_eq!(
        repo.get_canonical_fact(later_id)
            .await
            .unwrap()
            .superseded_by,
        None
    );
}

#[tokio::test]
async fn review_c2_global_invariant_compares_registered_evolution_history() {
    use spindle_core::models::{
        CanonicalFactScope::{Evolving, Invariant},
        CommitSceneInput, RegisterCanonicalFactInput,
    };

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "review-global-evolution").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    for (scene, chapter, value) in [(&first_scene, 1, "3"), (&second_scene, 2, "0")] {
        let input: RegisterCanonicalFactInput = serde_json::from_value(serde_json::json!({
            "project_id":project, "scene_id":scene, "book_number":1, "chapter_number":chapter,
            "predicate":"spare_cells", "value_text":value, "scope":Evolving,
        }))
        .unwrap();
        svc.register_canonical_fact(input).await.unwrap();
    }

    assert_eq!(
        stored_cells(svc.repository(), &project, &branch, &fact_cursor(1, 1, 1)).await,
        ["3"]
    );
    assert_eq!(
        stored_cells(svc.repository(), &project, &branch, &fact_cursor(1, 2, 1)).await,
        ["0"]
    );

    let result = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "spare_cells",
            "0",
            Invariant,
        ))
        .await;
    assert!(
        result.is_err(),
        "Invariant 0 contradicted chapter 1 but was written: {result:?}"
    );
    let error = result.unwrap_err();
    assert!(error.to_string().contains("spare_cells"), "{error:#}");
    let before = svc.repository().get_scene(&second_scene).await.unwrap();
    let input: CommitSceneInput = serde_json::from_value(serde_json::json!({
        "project_id":project, "scene_id":second_scene, "full_text":"Should not be persisted.",
        "summary":"A conflicting invariant.", "content_rating":"General",
        "continuity":{"canonical_facts":[{
            "predicate":"spare_cells", "value_text":"0", "scope":Invariant,
        }]}
    }))
    .unwrap();
    let rejected = svc.commit_scene(input).await.unwrap();
    assert_eq!(rejected.blocking_count, 1, "{rejected:?}");
    assert!(rejected.applied.canonical_fact_ids.is_empty());

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert_eq!(
        repo.get_scene(&second_scene).await.unwrap().full_text,
        before.full_text
    );
    assert_eq!(
        repo.list_all_canonical_facts(&project).await.unwrap().len(),
        2
    );
    assert_eq!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 1, 1)).await,
        ["3"]
    );
    assert_eq!(
        stored_cells(&repo, &project, &branch, &fact_cursor(1, 2, 1)).await,
        ["0"]
    );
}

#[tokio::test]
async fn review_c2_registered_literal_revision_separator_remains_source_mapped() {
    use spindle_core::canon::CanonCutoverModeV1;
    use spindle_core::models::{DeleteSceneInput, RegisterCanonicalFactInput};
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, _, second_scene) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    svc.backfill_project_canon(&project).await.unwrap();
    svc.set_canon_cutover_mode(&project, CanonCutoverModeV1::DualWrite, "review")
        .await
        .unwrap();
    let predicate = "spare_cells#supersedes:manual";
    let input: RegisterCanonicalFactInput = serde_json::from_value(serde_json::json!({
        "project_id":project, "scene_id":second_scene, "book_number":1, "chapter_number":2,
        "predicate":predicate, "value_text":"0", "scope":"evolving",
    }))
    .unwrap();
    let fact_id = svc
        .register_canonical_fact(input)
        .await
        .unwrap()
        .canonical_fact_id;
    let cursor = fact_cursor(1, 2, 2);
    let before = svc
        .repository()
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(
        before
            .canonical_facts()
            .iter()
            .map(|fact| fact.fact.as_str())
            .collect::<Vec<_>>(),
        [format!("{predicate}: 0")]
    );

    let deleted = svc
        .delete_scene(DeleteSceneInput {
            project_id: project.clone(),
            scene_id: Some(second_scene.clone()),
            book_number: 1,
            chapter_number: 2,
            scene_order: 1,
        })
        .await
        .unwrap();
    assert_eq!(deleted.scene_id, second_scene);
    svc.backfill_project_canon(&project).await.unwrap();
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert!(repo.get_canonical_fact(&fact_id).await.is_err());
    assert!(
        repo.effective_facts_at(&project, &branch, &cursor)
            .await
            .unwrap()
            .is_empty()
    );
    let after = repo
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(
        after
            .canonical_facts()
            .iter()
            .map(|fact| fact.fact.as_str())
            .collect::<Vec<_>>(),
        Vec::<String>::new()
    );
}

#[tokio::test]
async fn review_c2_equal_position_and_timestamp_use_id_in_compatibility_snapshot() {
    use spindle_core::models::{CanonicalFactScope::Evolving, RegisterCanonicalFactInput};
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, _) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let mut ids_and_values = Vec::new();
    for value in ["3", "0"] {
        let input: RegisterCanonicalFactInput = serde_json::from_value(serde_json::json!({
            "project_id":project, "scene_id":first_scene, "book_number":1, "chapter_number":1,
            "predicate":"spare_cells", "value_text":value, "scope":Evolving,
        }))
        .unwrap();
        let output = svc.register_canonical_fact(input).await.unwrap();
        ids_and_values.push((output.canonical_fact_id, value));
    }
    drop(svc);
    let db = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    assert_eq!(
        conn.execute(
            "UPDATE canonical_fact SET created_at = 1730000000000000 WHERE id = ?1 OR id = ?2",
            [&ids_and_values[0].0, &ids_and_values[1].0]
        )
        .unwrap(),
        2
    );
    drop(conn);

    ids_and_values.sort_by(|a, b| a.0.cmp(&b.0));
    let (expected_id, expected_value) = ids_and_values.last().unwrap();
    let pool = crate::sqlite::SqlitePool::open(&db).await.unwrap();
    let svc = SqliteSpindleService::new(Repository::new(pool, tmp.path().join("data")));
    svc.backfill_project_canon(&project).await.unwrap();
    let cursor = fact_cursor(1, 1, 1);
    let facts = svc
        .repository()
        .effective_facts_at(&project, &branch, &cursor)
        .await
        .unwrap();
    assert_eq!(
        facts.iter().map(|f| &f.id).collect::<Vec<_>>(),
        [expected_id]
    );
    let snapshot = svc
        .repository()
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(
        snapshot
            .canonical_facts()
            .iter()
            .map(|fact| fact.fact.as_str())
            .collect::<Vec<_>>(),
        [format!("spare_cells: {expected_value}")]
    );
    let invariant = fact_audit_commit(
        &project,
        &first_scene,
        "spare_cells",
        expected_value,
        spindle_core::models::CanonicalFactScope::Invariant,
    );
    let accepted = svc.commit_scene_changes(invariant).await.unwrap();
    assert!(accepted.canonical_facts[0].canonical_fact_id.is_some());
}

#[tokio::test]
async fn review_c2_moved_scene_keeps_legacy_and_compatibility_position_in_sync() {
    use spindle_core::models::{CanonicalFactScope::Evolving, MoveSceneInput};
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, _) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let move_scene = |from_scene_order, to_scene_order| MoveSceneInput {
        project_id: project.clone(),
        scene_id: Some(first_scene.clone()),
        from_book_number: 1,
        from_chapter_number: 1,
        from_scene_order,
        to_book_number: 1,
        to_chapter_number: 1,
        to_scene_order,
    };
    svc.move_scene(move_scene(1, 3)).await.unwrap();
    svc.commit_scene_changes(fact_audit_commit(
        &project,
        &first_scene,
        "spare_cells",
        "3",
        Evolving,
    ))
    .await
    .unwrap();
    svc.backfill_project_canon(&project).await.unwrap();
    let cursor = fact_cursor(1, 1, 2);
    assert!(
        stored_cells(svc.repository(), &project, &branch, &cursor)
            .await
            .is_empty()
    );
    let before = svc
        .repository()
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert!(before.canonical_facts().is_empty());

    let moved = svc.move_scene(move_scene(3, 2)).await.unwrap();
    assert_eq!(moved.to_scene_order, 2);
    let positioned = svc
        .repository()
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(
        positioned
            .canonical_facts()
            .iter()
            .map(|fact| fact.fact.as_str())
            .collect::<Vec<_>>(),
        ["spare_cells: 3"]
    );
    svc.backfill_project_canon(&project).await.unwrap();
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert_eq!(stored_cells(&repo, &project, &branch, &cursor).await, ["3"]);
    let after = repo
        .get_canon_projected_subject_snapshot(&project, &branch, &Subject::project(), Some(&cursor))
        .await
        .unwrap();
    assert_eq!(
        after
            .canonical_facts()
            .iter()
            .map(|fact| fact.fact.as_str())
            .collect::<Vec<_>>(),
        ["spare_cells: 3"]
    );
}

#[tokio::test]
async fn review_c2_scene_move_preserves_event_targeted_fact_tombstone() {
    use spindle_core::canon::*;
    use spindle_core::models::{CanonicalFactScope::Evolving, CreateBranchInput, MoveSceneInput};
    use spindle_core::subject::Subject;

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, _) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let branch = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let fact = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &first_scene,
            "spare_cells",
            "3",
            Evolving,
        ))
        .await
        .unwrap();
    let id = fact.canonical_facts[0].canonical_fact_id.as_ref().unwrap();
    svc.backfill_project_canon(&project).await.unwrap();
    let snapshot_key = format!("legacy.canonical_fact.{id}");
    let target = svc.repository().list_canon_events_for_lineage(&project, &branch)
        .await.unwrap().into_iter().find(|event| matches!(
            &event.payload,
            CanonEventPayloadV1::Assertion { assertion: ClaimAssertion::Attribute { key, .. }, .. }
                if key == &snapshot_key
        )).unwrap();
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            parent_branch_id: Some(branch.clone()),
            name: "child".into(),
            branch_type: "alternate".into(),
            description: None,
        })
        .await
        .unwrap()
        .branch_id;
    svc.repository()
        .append_canon_decision(AppendCanonDecisionInputV1 {
            project_id: project.clone(),
            branch_id: child.clone(),
            resolve_active_descendant_branch: false,
            tier: CanonTier::Ratified,
            action: CanonPolicyAction::BranchMask,
            actor: "test".into(),
            policy_version: CANON_POLICY_VERSION_V1.into(),
            source_revision_id: "review:fact-tombstone".into(),
            target_scene_id: None,
            replace_prior_scene_revisions: false,
            previous_decision_id: None,
            confidence_inputs: Vec::new(),
            reason: "Hide the inherited fact on this branch.".into(),
            events: vec![CanonEventDraftV1 {
                subject: target.subject,
                payload: CanonEventPayloadV1::CoverageMask {
                    mask: StreamCoverageMaskV1 {
                        target: CoverageMaskTargetV1::AncestorEvent {
                            event_id: target.event_id,
                        },
                        start_position: None,
                        end_position: None,
                        tombstone: true,
                    },
                },
                effective_position: None,
                within_scene_order: None,
                in_world_time: None,
                scene_id: None,
                source_claim_ids: Vec::new(),
                evidence_sha256: evidence_sha256(&[]),
                provenance: CanonProvenanceKind::ManualAuthor,
                supersedes_event_id: None,
                withdraws_event_id: None,
                legacy_record_scope: None,
                merge_provenance: None,
            }],
        })
        .await
        .unwrap();
    let cursor = fact_cursor(1, 1, 3);
    let subject = Subject::project();
    let before = svc
        .repository()
        .get_canon_projected_subject_snapshot(&project, &child, &subject, Some(&cursor))
        .await
        .unwrap();
    assert!(
        before.canonical_facts().is_empty(),
        "fixture must enforce the tombstone before moving"
    );

    let moved = svc
        .move_scene(MoveSceneInput {
            project_id: project.clone(),
            scene_id: Some(first_scene.clone()),
            from_book_number: 1,
            from_chapter_number: 1,
            from_scene_order: 1,
            to_book_number: 1,
            to_chapter_number: 1,
            to_scene_order: 2,
        })
        .await
        .unwrap();
    assert_eq!(moved.to_scene_order, 2);
    svc.backfill_project_canon(&project).await.unwrap();
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let root_snapshot = repo
        .get_canon_projected_subject_snapshot(&project, &branch, &subject, Some(&cursor))
        .await
        .unwrap();
    assert_eq!(root_snapshot.canonical_facts().len(), 1);
    let child_snapshot = repo
        .get_canon_projected_subject_snapshot(&project, &child, &subject, Some(&cursor))
        .await
        .unwrap();
    assert!(
        child_snapshot.canonical_facts().is_empty(),
        "moving the source revived a tombstoned fact"
    );
}

#[tokio::test]
async fn review_c2_r1_bounded_child_coverage_hides_parent_evolution_from_global_gate() {
    use spindle_core::models::{
        CanonicalFactScope::{Evolving, Invariant},
        CommitContinuityGate, CreateBranchInput, SwitchBranchInput,
    };
    let (_tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) = seed_fact_audit_scenes(&svc, "spare_cells").await;
    let root = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    for (scene, value) in [(&first_scene, "3"), (&second_scene, "0")] {
        svc.commit_scene_changes(fact_audit_commit(
            &project,
            scene,
            "spare_cells",
            value,
            Evolving,
        ))
        .await
        .unwrap();
    }
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            parent_branch_id: Some(root.clone()),
            name: "bounded-child".into(),
            branch_type: "alternate".into(),
            description: None,
        })
        .await
        .unwrap()
        .branch_id;
    svc.switch_branch(SwitchBranchInput {
        project_id: project.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    let mut bounded = fact_audit_commit(&project, &first_scene, "spare_cells", "0", Evolving);
    bounded.canonical_facts[0].valid_from = Some(fact_cursor(1, 1, 1));
    bounded.canonical_facts[0].valid_until = Some(fact_cursor(1, 2, 1));
    bounded.continuity_gate = Some(CommitContinuityGate::Off);
    let bounded_id = svc
        .commit_scene_changes(bounded)
        .await
        .unwrap()
        .canonical_facts[0]
        .canonical_fact_id
        .clone()
        .unwrap();
    assert_eq!(
        svc.repository()
            .get_canonical_fact(&bounded_id)
            .await
            .unwrap()
            .branch_id,
        child
    );
    assert_eq!(
        stored_cells(svc.repository(), &project, &root, &fact_cursor(1, 1, 1)).await,
        ["3"]
    );
    for cursor in [
        fact_cursor(1, 1, 1),
        fact_cursor(1, 1, i32::MAX),
        fact_cursor(1, 2, 1),
        fact_cursor(1, 2, 2),
    ] {
        assert_eq!(
            stored_cells(svc.repository(), &project, &child, &cursor).await,
            ["0"]
        );
    }
    let outcome = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "spare_cells",
            "0",
            Invariant,
        ))
        .await;
    assert!(
        outcome.is_ok(),
        "the global invariant agrees with every child story position: {outcome:?}"
    );
}

#[tokio::test]
async fn review_c2_r2_partial_child_coverage_keeps_the_resumed_ancestor_value() {
    use spindle_core::models::{
        CanonicalFactScope::{Evolving, Invariant},
        CommitContinuityGate, CreateBranchInput, SwitchBranchInput,
    };

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "partial-history").await;
    let root = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    for (scene, value) in [(&first_scene, "3"), (&second_scene, "0")] {
        svc.commit_scene_changes(fact_audit_commit(
            &project,
            scene,
            "spare_cells",
            value,
            Evolving,
        ))
        .await
        .unwrap();
    }
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            parent_branch_id: Some(root.clone()),
            name: "bounded-child".into(),
            branch_type: "alternate".into(),
            description: None,
        })
        .await
        .unwrap()
        .branch_id;
    svc.switch_branch(SwitchBranchInput {
        project_id: project.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    let mut bounded = fact_audit_commit(&project, &first_scene, "spare_cells", "0", Evolving);
    bounded.canonical_facts[0].valid_from = Some(fact_cursor(1, 1, 1));
    bounded.canonical_facts[0].valid_until = Some(fact_cursor(1, 1, 2));
    bounded.continuity_gate = Some(CommitContinuityGate::Off);
    svc.commit_scene_changes(bounded).await.unwrap();

    let error = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "spare_cells",
            "0",
            Invariant,
        ))
        .await
        .unwrap_err();
    assert!(error.to_string().contains("spare_cells"), "{error:#}");

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert_eq!(
        repo.list_all_canonical_facts(&project).await.unwrap().len(),
        3
    );
    for (cursor, value) in [
        (fact_cursor(1, 1, 1), "0"),
        (fact_cursor(1, 1, 2), "0"),
        (fact_cursor(1, 1, 3), "3"),
        (fact_cursor(1, 2, 1), "0"),
    ] {
        assert_eq!(
            stored_cells(&repo, &project, &child, &cursor).await,
            [value]
        );
    }
}

#[tokio::test]
async fn review_c2_r2_inherited_bounded_coverage_stays_on_its_own_branch_chain() {
    use spindle_core::models::{
        CanonicalFactScope::{Evolving, Invariant},
        CommitContinuityGate, CreateBranchInput, SwitchBranchInput,
    };

    let (tmp, svc) = fresh_service_local().await;
    let (project, first_scene, second_scene) =
        seed_fact_audit_scenes(&svc, "ancestor-history").await;
    let root = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    for (scene, value) in [(&first_scene, "3"), (&second_scene, "0")] {
        svc.commit_scene_changes(fact_audit_commit(
            &project,
            scene,
            "spare_cells",
            value,
            Evolving,
        ))
        .await
        .unwrap();
    }
    let branch_input = |name: &str, parent: &str| CreateBranchInput {
        project_id: project.clone(),
        parent_branch_id: Some(parent.to_owned()),
        name: name.into(),
        branch_type: "alternate".into(),
        description: None,
    };
    let child = svc
        .create_branch(branch_input("bounded-parent", &root))
        .await
        .unwrap()
        .branch_id;
    let sibling = svc
        .create_branch(branch_input("uncovered-sibling", &root))
        .await
        .unwrap()
        .branch_id;
    let leaf = svc
        .create_branch(branch_input("inherits-window", &child))
        .await
        .unwrap()
        .branch_id;
    let activate = |branch: &str| SwitchBranchInput {
        project_id: project.clone(),
        branch_id: branch.to_owned(),
    };
    svc.switch_branch(activate(&child)).await.unwrap();

    let mut bounded = fact_audit_commit(&project, &first_scene, "spare_cells", "0", Evolving);
    bounded.canonical_facts[0].valid_from = Some(fact_cursor(1, 1, 1));
    bounded.canonical_facts[0].valid_until = Some(fact_cursor(1, 2, 0));
    bounded.continuity_gate = Some(CommitContinuityGate::Off);
    svc.commit_scene_changes(bounded).await.unwrap();

    for (branch, early_value) in [(&leaf, "0"), (&sibling, "3")] {
        assert_eq!(
            stored_cells(svc.repository(), &project, branch, &fact_cursor(1, 1, 1)).await,
            [early_value]
        );
        assert_eq!(
            stored_cells(svc.repository(), &project, branch, &fact_cursor(1, 2, 1)).await,
            ["0"]
        );
    }
    svc.switch_branch(activate(&sibling)).await.unwrap();
    assert!(
        svc.commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "spare_cells",
            "0",
            Invariant,
        ))
        .await
        .unwrap_err()
        .to_string()
        .contains("spare_cells")
    );
    svc.switch_branch(activate(&leaf)).await.unwrap();
    assert_eq!(
        stored_cells(svc.repository(), &project, &leaf, &fact_cursor(1, 2, 0)).await,
        ["0"],
    );
    let outcome = svc
        .commit_scene_changes(fact_audit_commit(
            &project,
            &second_scene,
            "spare_cells",
            "0",
            Invariant,
        ))
        .await
        .unwrap();
    let invariant = outcome.canonical_facts[0]
        .canonical_fact_id
        .as_ref()
        .unwrap();

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert_eq!(
        repo.list_all_canonical_facts(&project).await.unwrap().len(),
        4
    );
    assert_eq!(
        repo.get_canonical_fact(invariant).await.unwrap().branch_id,
        leaf
    );
    let early = fact_cursor(1, 1, 1);
    assert_eq!(stored_cells(&repo, &project, &root, &early).await, ["3"]);
    assert_eq!(stored_cells(&repo, &project, &sibling, &early).await, ["3"]);
    assert_eq!(stored_cells(&repo, &project, &leaf, &early).await, ["0"]);
}
