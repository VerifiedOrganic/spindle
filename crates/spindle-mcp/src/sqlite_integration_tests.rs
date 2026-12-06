//! Phase 6 integration tests against the SQLite stack.
//!
//! Mirrors the structure of `integration_tests.rs` but exercises the new
//! `SqliteSpindleService` directly (without the MCP JSON-RPC layer). This
//! file lives in `spindle-mcp` to assert that the SQLite migration produces
//! a backend that satisfies the integration-test contract from the MCP crate's
//! perspective — the methods MCP would dispatch to, the input/output shapes
//! the MCP tools expose, and the cross-tool flows the original
//! integration_tests.rs walks through.
//!
//! Once Phase 6's MCP layer swap completes, these tests' content folds back
//! into the main integration_tests.rs and this module is deleted. Until then
//! they serve as the integration-level proof that the SQLite stack is sound.

#![cfg(test)]

use spindle_adapters::ModelRouter;
use spindle_adapters::sqlite::{Repository, SqlitePool, SqliteSpindleService};
use spindle_core::models::{
    CanonicalFactScope, CharacterEmotionalProfileData, CharacterStatePatch,
    CharacterVoiceProfileData, CommitCharacterStateInput, ContentRating, CreateBranchInput,
    CreateCharacterInput, CreateLocationInput, CreateProjectInput, CreateRelationshipInput,
    PlanChapterInput, PlanChapterSceneInput, ReaderContract, RecordKnowledgeInput,
    RegisterCanonicalFactInput, SaveSceneDraftInput, SaveSummaryInput, SearchBibleInput,
    SearchBibleMode, StoryPlacement, SwitchBranchInput, UpdateRelationshipInput, WorldStateInput,
};
use std::collections::BTreeMap;
use tempfile::TempDir;

async fn fresh_service() -> (TempDir, SqliteSpindleService) {
    let tmp = TempDir::new().unwrap();
    let pool = SqlitePool::open(&tmp.path().join("test.db")).await.unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::with_model_router(pool, data_dir, ModelRouter::default());
    (tmp, SqliteSpindleService::new(repo))
}

#[tokio::test]
async fn run_journal_emit_never_fails_the_step_on_journal_error() {
    // ADR 0002 D3.3: a journal write error logs at warn and returns unit — it
    // never fails the run step. Injected failure: emit against a run_id that
    // does not exist, so the FK (authoring_run_event.authoring_run_id REFERENCES
    // authoring_run(id)) rejects the insert. `emit` must swallow it.
    use crate::run_journal::{RunJournal, run_started_payload};

    let (_tmp, svc) = fresh_service().await;
    let journal = RunJournal::new(svc.repository());

    // No panic, no error propagation — emit returns unit even though the
    // underlying append fails on the missing FK target.
    journal
        .emit(
            "authoring_run:does-not-exist",
            "run_started",
            run_started_payload(1, 1, 1, None, None, None),
        )
        .await;

    // Sanity: the append itself genuinely fails for this run_id (proving the
    // emitter swallowed a real error, not a silently-succeeding write).
    let direct = svc
        .repository()
        .append_run_event(
            "authoring_run:does-not-exist",
            "run_started",
            serde_json::json!({}),
        )
        .await;
    assert!(
        direct.is_err(),
        "append against a missing run must error (FK); emit must swallow it"
    );
}

#[tokio::test]
async fn mcp_priority_flow_create_project_through_save_scene_draft() {
    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "Integration Test".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Mara holds the gate.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    assert!(project.project_id.starts_with("project:"));

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();
    assert!(mara.character_id.starts_with("character:"));

    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara stood watch.".into(),
            summary: "Mara's first watch".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(saved.scene_id.starts_with("scene:"));
    assert_eq!(saved.status, "saved");
}

#[tokio::test]
async fn mcp_priority_flow_full_chapter_with_branching_and_search() {
    let (_tmp, svc) = fresh_service().await;

    let project = svc
        .create_project(CreateProjectInput {
            name: "Branching Integration".into(),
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

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Warden of the Ash Gate.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: vec!["oath".into()],
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let aldric = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Aldric".into(),
            summary: "Scribe.".into(),
            role: "supporting".into(),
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
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    svc.create_location(CreateLocationInput {
        project_id: project.project_id.clone(),
        name: "Ash Gate".into(),
        kind: "fortress".into(),
        realm: None,
        summary: "Blackened wall.".into(),
        initial_state: WorldStateInput::default(),
    })
    .await
    .unwrap();

    svc.create_relationship(CreateRelationshipInput {
        character_a_id: mara.character_id.clone(),
        character_b_id: aldric.character_id.clone(),
        relationship_type: "ally".into(),
        initial_trust: 60,
        initial_tension: 20,
        dynamics: vec!["wary respect".into()],
    })
    .await
    .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "First watch.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            purpose: "establishing".into(),
            ..Default::default()
        }],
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
            full_text: "Mara stood at the Ash Gate.".into(),
            summary: "First watch".into(),
            content_rating: ContentRating::General,
            tone: Some("grim".into()),
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    svc.commit_character_state(CommitCharacterStateInput {
        character_id: mara.character_id.clone(),
        scene_id: Some(scene.scene_id.clone()),
        anchor: None,
        changes: CharacterStatePatch {
            emotional_state: BTreeMap::new(),
            goals: Some(vec!["hold the gate".into()]),
            status: Some(vec!["determined".into()]),
            notes: None,
            source_summary: Some("first watch".into()),
        },
    })
    .await
    .unwrap();

    svc.record_knowledge(RecordKnowledgeInput {
        project_id: project.project_id.clone(),
        branch_id: None,
        character_id: mara.character_id.clone(),
        fact: "The dark advances from the north.".into(),
        source_summary: "scout report".into(),
        learned_at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            note: None,
        }),
        confidence: Some(0.8),
        tags: Vec::new(),
        reader_visible: true,
        secret_of_fact_id: None,
    })
    .await
    .unwrap();

    svc.register_canonical_fact(RegisterCanonicalFactInput {
        project_id: project.project_id.clone(),
        scene_id: Some(scene.scene_id.clone()),
        book_number: 1,
        chapter_number: 1,
        fact_type: None,
        key: None,
        value: None,
        context: None,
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
        legacy_untyped: None,
        supersedes_fact_id: None,
        secrecy: None,
    })
    .await
    .unwrap();

    let lexical = svc
        .search_bible(SearchBibleInput {
            project_id: project.project_id.clone(),
            query: "warden".into(),
            limit: Some(10),
            mode: Some(SearchBibleMode::Exact),
            field: None,
            subject_table: None,
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(
        lexical.results.iter().any(|r| r.entity_type == "character"),
        "FTS5 lexical search should find the character via summary"
    );

    let semantic = svc
        .search_bible(SearchBibleInput {
            project_id: project.project_id.clone(),
            query: "Mara stood at the gate.".into(),
            limit: Some(10),
            mode: Some(SearchBibleMode::Semantic),
            field: None,
            subject_table: None,
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(
        !semantic.results.is_empty(),
        "Semantic search must return at least one ranked hit"
    );

    let updated = svc
        .update_relationship(UpdateRelationshipInput {
            character_a_id: mara.character_id.clone(),
            character_b_id: aldric.character_id.clone(),
            trust_delta: Some(10),
            tension_delta: Some(-5),
            reason: "Aldric helped".into(),
            scene_id: Some(scene.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(updated.trust, 70);
    assert_eq!(updated.tension, 15);

    svc.save_summary(SaveSummaryInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        entity_type: None,
        entity_id: None,
        summary: "Mara held the gate.".into(),
        key_events: Vec::new(),
        character_changes: Vec::new(),
        relationship_shifts: Vec::new(),
        arc_advances: Vec::new(),
        promise_events: Vec::new(),
    })
    .await
    .unwrap();

    let feature = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            name: "alt-ending".into(),
            branch_type: "feature".into(),
            description: None,
            parent_branch_id: None,
        })
        .await
        .unwrap();
    let switched = svc
        .switch_branch(SwitchBranchInput {
            project_id: project.project_id.clone(),
            branch_id: feature.branch_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(switched.branch_id, feature.branch_id);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authoring_supervisor_integration_flow() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    // 1. Create a temp directory for the database and repository data
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_supervisor.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // 2. Set up CLI mock script
    let script_path = tmp.path().join("mock_agent.sh");
    let script_content = r#"#!/bin/bash
ROUTE=$1
if [ "$2" = "--prompt-file" ]; then
  PROMPT=$(cat -- "$3")
else
  PROMPT=$2
fi

if [ "$ROUTE" = "draft" ]; then
  cat <<EOF
{
  "full_text": "Mara stood watch at the Ash Gate, clutching her salt charm.",
  "summary": "Mara watch",
  "tone": "grim",
  "character_states": [],
  "canonical_facts": [],
  "relationship_updates": [],
  "beats": [],
  "continuity_notes": []
}
EOF
elif [ "$ROUTE" = "review" ]; then
  cat <<EOF
STRENGTHS:
- Strong description of the salt charm.
- Natural pacing.

CONCERNS:
- None.
EOF
else
  cat <<EOF
{
  "summary": "Mara held the gate.",
  "key_events": [],
  "character_changes": [],
  "relationship_shifts": [],
  "arc_advances": [],
  "promise_events": []
}
EOF
fi
"#;
    std::fs::write(&script_path, script_content).unwrap();

    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    // 3. Write config.toml
    let config_path = tmp.path().join("config.toml");
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{}"
model = "default"
ratings = ["general", "explicit"]

[[agents]]
id = "cli-agent-review"
name = "CLI Agent Review"
provider = "cli"
endpoint = "{}"
model = "default"
# Must cover every rating the run's sampled scenes carry: the rating-gated
# dispatch chokepoint (resolve_cleared_route) refuses to send explicit prose
# to a review agent that does not declare it.
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "review"
agent = "cli-agent-review"
"#,
        script_path.display(),
        script_path.display()
    );
    std::fs::write(&config_path, config_content).unwrap();

    // 4. Initialize service and configure agents
    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    // 5. Create project and entities
    let project = svc
        .create_project(CreateProjectInput {
            name: "Supervised Project".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Mara holds the gate.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    // 6. Test authoring_prepare_run reports missing requirements clearly
    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let prep_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1
    });
    let prep_res = router
        .call_tool(
            "authoring_prepare_run",
            Some(prep_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(prep_res.is_error, Some(false));
    let prep_val = prep_res.structured_content.unwrap();
    assert_eq!(prep_val["ready_to_draft"].as_bool(), Some(false));
    assert!(
        prep_val["missing_requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|val| val.as_str().unwrap().contains("missing chapter plan"))
    );

    // 7. Add the plan chapters and scenes to satisfy requirements
    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "First watch.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![
            PlanChapterSceneInput {
                scene_order: 1,
                summary: "Mara takes the watch".into(),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(ContentRating::General),
                purpose: "establishing".into(),
                research_required: Some(false),
                explicit_query: Some("nonblocking authoring metadata regression marker".into()),
                ..Default::default()
            },
            PlanChapterSceneInput {
                scene_order: 2,
                summary: "Mara encounters the beast".into(),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(ContentRating::Explicit),
                purpose: "climax".into(),
                ..Default::default()
            },
        ],
    })
    .await
    .unwrap();

    // Now call prepare again, it should say "ready"
    let prep_res2 = router
        .call_tool(
            "authoring_prepare_run",
            Some(prep_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(prep_res2.is_error, Some(false));
    let prep_val2 = prep_res2.structured_content.unwrap();
    assert_eq!(
        prep_val2["ready_to_draft"].as_bool(),
        Some(true),
        "prepare failed: {:?}",
        prep_val2
    );

    // Invalid run parameters should block before creating a broken run.
    let invalid_start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 0
    });
    let invalid_start_res = router
        .call_tool(
            "authoring_start_run",
            Some(invalid_start_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(invalid_start_res.is_error, Some(false));
    let invalid_start_val = invalid_start_res.structured_content.unwrap();
    assert_eq!(invalid_start_val["status"].as_str(), Some("blocked"));
    assert_eq!(invalid_start_val["run_id"].as_str(), Some(""));

    // 8. Start the run
    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1
    });
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    assert_eq!(start_res.is_error, Some(false));
    let start_val = start_res.structured_content.unwrap();
    let run_id = start_val["run_id"].as_str().unwrap().to_string();
    assert!(run_id.starts_with("authoring_run:"));
    let (_, _, persisted_scenes, _) = svc
        .repository()
        .get_authoring_run(&run_id)
        .await
        .unwrap()
        .unwrap();
    let persisted_scene = persisted_scenes
        .iter()
        .find(|scene| scene.chapter_number == 1 && scene.scene_order == 1)
        .unwrap();
    assert_eq!(persisted_scene.research_required, Some(false));
    assert_eq!(
        persisted_scene.explicit_query.as_deref(),
        Some("nonblocking authoring metadata regression marker")
    );

    // A paused run must not continue advancing when execute_next is called.
    let paused_start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let paused_run_id = paused_start_res.structured_content.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    let cancel_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": paused_run_id
    });
    let cancel_res = router
        .call_tool(
            "authoring_cancel_run",
            Some(cancel_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(cancel_res.is_error, Some(false));
    let paused_exec_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": paused_run_id
    });
    let paused_exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(paused_exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(paused_exec_res.is_error, Some(false));
    let paused_exec_val = paused_exec_res.structured_content.unwrap();
    assert_eq!(paused_exec_val["status"].as_str(), Some("paused"));
    assert_eq!(paused_exec_val["executed_action"].as_str(), Some("none"));

    // 9. Start background Axum MCP HTTP server
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();

    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct_clone1 = ct.clone();
    let ct_clone2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct_clone1))
            .with_graceful_shutdown(async move { ct_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    // 10. Default interactive mode should hand non-explicit drafting back to
    // the host assistant instead of routing it through the configured draft
    // backend.
    println!("TEST: Step 10 - Hybrid mode pauses for host draft Scene 1.1");
    let host_exec_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id
    });
    let host_exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(host_exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        host_exec_res.is_error,
        Some(false),
        "authoring_execute_next failed: {:?}",
        host_exec_res
    );
    let host_exec_val = host_exec_res.structured_content.unwrap();
    assert_eq!(host_exec_val["executed_action"].as_str(), Some("none"));
    assert_eq!(host_exec_val["status"].as_str(), Some("active"));
    assert!(
        host_exec_val["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required for non-explicit scene 1.1"),
        "expected host draft instruction, got {host_exec_val:?}"
    );

    println!("TEST: Step 10b - Host saves Scene 1.1 with structured continuity package");
    let host_save_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "Mara stood watch at the Ash Gate, clutching her salt charm.",
        "summary": "Mara watch",
        "content_rating": "general",
        "tone": "grim",
        "canonical_facts": [{
            "fact_type": "scene_event",
            "key": "mara_watch_ash_gate",
            "value": "Mara stood watch at the Ash Gate with her salt charm.",
            "context": "Chapter 1 scene 1 host draft"
        }],
        "beats": [{
            "beat_type": "setup",
            "summary": "Mara keeps watch at the Ash Gate."
        }],
        "continuity_notes": [
            "Mara has her salt charm during the Ash Gate watch."
        ]
    });
    let host_saved_scene = router
        .call_tool(
            "authoring_save_scene_draft",
            Some(host_save_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(host_saved_scene.is_error, Some(false));
    let host_saved_val = host_saved_scene.structured_content.unwrap();
    assert_eq!(host_saved_val["status"].as_str(), Some("saved"));
    assert_eq!(host_saved_val["structured_update_count"].as_u64(), Some(3));
    assert!(
        host_saved_val["scene_artifact_path"]
            .as_str()
            .is_some_and(|path| path.contains("scene-001.json"))
    );

    let exec_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id
    });

    // Check status
    println!("TEST: Checking status after draft scene 1.1");
    let status_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id
    });
    let status_res = router
        .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
        .await
        .unwrap();
    let status_val = status_res.structured_content.unwrap();
    assert_eq!(status_val["blocked_reason"].as_str(), None);

    // 11. Execute next step (Commit Scene 1)
    println!("TEST: Step 11 - Commit Scene 1.1");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        exec_res.is_error,
        Some(false),
        "authoring_execute_next commit failed: {:?}",
        exec_res
    );
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );
    let scene_1_id = host_saved_val["scene_id"].as_str().unwrap().to_string();
    let scene_1_text = svc
        .repository()
        .get_scene(&scene_1_id)
        .await
        .unwrap()
        .full_text;
    assert_eq!(
        scene_1_text,
        "Mara stood watch at the Ash Gate, clutching her salt charm."
    );
    let scene_1_artifact_rel = host_saved_val["scene_artifact_path"]
        .as_str()
        .unwrap()
        .to_string();
    let scene_1_artifact_path = data_dir.join("artifacts").join(&scene_1_artifact_rel);
    let committed_artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&scene_1_artifact_path).unwrap()).unwrap();
    assert!(
        !committed_artifact["commit_output"].is_null(),
        "first commit should cache commit_output"
    );

    println!("TEST: Step 11a - Re-save Scene 1.1 with keep-existing prose");
    let keep_existing_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "_keep_existing_",
        "summary": "Mara watch revised package",
        "content_rating": "general",
        "tone": "grim",
        "beats": [{
            "beat_type": "setup",
            "summary": "Mara keeps watch at the Ash Gate after package revision."
        }],
        "continuity_notes": [
            "Package-only revision keeps the existing prose intact."
        ]
    });
    let keep_existing_res = router
        .call_tool(
            "authoring_save_scene_draft",
            Some(keep_existing_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(keep_existing_res.is_error, Some(false));
    let keep_existing_text = svc
        .repository()
        .get_scene(&scene_1_id)
        .await
        .unwrap()
        .full_text;
    assert_eq!(
        keep_existing_text, scene_1_text,
        "_keep_existing_ must not overwrite scene prose"
    );
    let resaved_artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&scene_1_artifact_path).unwrap()).unwrap();
    assert_eq!(
        resaved_artifact["package"]["full_text"].as_str(),
        Some(scene_1_text.as_str())
    );
    assert!(
        resaved_artifact["commit_output"].is_null(),
        "re-saving package must invalidate stale commit output"
    );
    assert!(
        resaved_artifact["beat_annotation_output"].is_null(),
        "re-saving package must invalidate stale beat annotations"
    );

    println!("TEST: Step 11a.1 - Re-commit Scene 1.1 after package-only save");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(exec_res.is_error, Some(false), "{exec_res:?}");
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );

    // 11b. Execute next step (Annotate Beats Scene 1)
    println!("TEST: Step 11b - Annotate Beats Scene 1.1");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats")
    );

    // 12. Execute next step (Draft Scene 2 - Explicit)
    println!("TEST: Step 12 - Draft Scene 1.2");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("draft book scene 1.2")
    );

    // Let's verify that the receipt was registered and it carries rating: explicit and explicit_capable = true
    println!("TEST: Verifying model receipts");
    let receipts = svc.get_all_generation_receipts().unwrap();
    assert!(
        receipts.iter().any(|(rating, explicit_capable)| {
            rating.as_deref() == Some("explicit") && *explicit_capable
        }),
        "No explicit-capable explicit receipt found: {:?}",
        receipts
    );

    // 13. Execute next step (Commit Scene 2)
    println!("TEST: Step 13 - Commit Scene 1.2");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );

    // 13b. Execute next step (Annotate Beats Scene 2)
    println!("TEST: Step 13b - Annotate Beats Scene 1.2");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats")
    );

    // 14. Execute next step (Save Chapter Summary)
    println!("TEST: Step 14 - Save Chapter Summary");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("save summary for chapter 1")
    );

    // 15. Execute next step (Run Checkpoint)
    println!("TEST: Step 15 - Run Checkpoint");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert!(
        exec_val["executed_action"]
            .as_str()
            .unwrap()
            .contains("run checkpoint")
    );

    // Verify it is blocked at checkpoint review
    println!("TEST: Verifying blocked at checkpoint review");
    let status_res = router
        .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
        .await
        .unwrap();
    let status_val = status_res.structured_content.unwrap();
    assert_eq!(
        status_val["blocked_reason"].as_str().unwrap(),
        "await_checkpoint_review"
    );
    assert!(
        status_val["next_action"]
            .as_str()
            .unwrap()
            .contains("await checkpoint review")
    );

    // Execute next should fail/be blocked
    println!("TEST: Executing next while blocked");
    let exec_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert_eq!(exec_val["status"].as_str().unwrap(), "blocked");

    // 16. Shut down background server to simulate service restart
    println!("TEST: Shutting down first background server");
    ct.cancel();
    server_handle.await.unwrap();
    crate::remove_addr_file(&data_dir);

    // 17. Restart service (fresh service & new background server using same DB and data dir)
    println!("TEST: Restarting service and spawning second background server");
    let pool2 = SqlitePool::open(&db_path).await.unwrap();
    let repo2 =
        Repository::with_model_router(pool2.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc2 = SqliteSpindleService::new(repo2);
    svc2.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    let router2 = ToolRouter::with_tool_profile_and_serialization(
        svc2.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();

    let svc2_clone = svc2.clone();
    let ct2 = CancellationToken::new();
    let ct2_clone1 = ct2.clone();
    let ct2_clone2 = ct2.clone();
    let server_handle2 = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc2_clone, ct2_clone1))
            .with_graceful_shutdown(async move { ct2_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    // Check status after restart, should still say "await_checkpoint_review"
    println!("TEST: Checking status after restart");
    let status_res = router2
        .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
        .await
        .unwrap();
    let status_val = status_res.structured_content.unwrap();
    assert_eq!(
        status_val["blocked_reason"].as_str().unwrap(),
        "await_checkpoint_review"
    );

    // 18. Checkpoint review is fail-closed until the model-heavy gates have
    // been run as separate resumable calls and recorded on the checkpoint:
    // deep consistency first, then sampled dual-persona reviews.
    println!("TEST: Step 18 - Checkpoint Review Requires Deep Consistency Audit");
    let review_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "start_chapter": 1,
        "end_chapter": 1,
        "directives": ["Keep the prose dark."]
    });
    let missing_review_res = router2
        .call_tool(
            "authoring_review_checkpoint",
            Some(review_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(missing_review_res.is_error, Some(true));
    let missing_deep_text = missing_review_res
        .content
        .first()
        .map(|content| format!("{content:?}"))
        .unwrap_or_default();
    assert!(
        missing_deep_text.contains("deep consistency is recorded"),
        "expected missing deep consistency error, got {missing_deep_text:?}"
    );

    let report_rel = status_val["checkpoint_reports"][0]["report_artifact_path"]
        .as_str()
        .unwrap();
    let report_path = data_dir.join("artifacts").join(report_rel);
    let report_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    let sampled_scene_ids = report_json["sampled_scene_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect::<Vec<_>>();
    assert!(!sampled_scene_ids.is_empty());

    let deep_consistency_args = serde_json::json!({
        "project_id": project.project_id,
        "scope": {
            "scope_type": "chapter_range",
            "book_number": null,
            "start_book_number": 1,
            "start_chapter_number": 1,
            "end_book_number": 1,
            "end_chapter_number": 1
        },
        "checks": [],
        "severity_filter": [],
        "deep_check": true,
        "subjects": []
    });
    let deep_consistency_res = router2
        .call_tool(
            "check_consistency",
            Some(deep_consistency_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(deep_consistency_res.is_error, Some(false));
    let deep_consistency = deep_consistency_res.structured_content.unwrap();
    let record_audit_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "start_chapter": 1,
        "end_chapter": 1,
        "deep_consistency": deep_consistency
    });
    let record_audit_res = router2
        .call_tool(
            "authoring_record_checkpoint_audit",
            Some(record_audit_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(record_audit_res.is_error, Some(false));

    println!("TEST: Step 18b - Checkpoint Review Requires Sampled Scene Reviews");
    let missing_sampled_review_res = router2
        .call_tool(
            "authoring_review_checkpoint",
            Some(review_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(missing_sampled_review_res.is_error, Some(true));
    let missing_sampled_review_text = missing_sampled_review_res
        .content
        .first()
        .map(|content| format!("{content:?}"))
        .unwrap_or_default();
    assert!(
        missing_sampled_review_text.contains("sampled dual-persona reviews are current"),
        "expected missing sampled review error, got {missing_sampled_review_text:?}"
    );

    for scene_id in &sampled_scene_ids {
        let sampled_review_args = serde_json::json!({
            "project_id": project.project_id,
            "scene_id": scene_id,
            "rounds": 2
        });
        let sampled_review_res = router2
            .call_tool(
                "run_dual_persona_review",
                Some(sampled_review_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(sampled_review_res.is_error, Some(false));
    }

    println!("TEST: Step 18c - Review Checkpoint Rejects Unresolved Directives");
    let unresolved_review_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "start_chapter": 1,
        "end_chapter": 1,
        "operator_override_unresolved_findings": true,
        "directives": ["ACKNOWLEDGED: continuity finding needs fixing in polish pass."]
    });
    let unresolved_review_res = router2
        .call_tool(
            "authoring_review_checkpoint",
            Some(unresolved_review_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(unresolved_review_res.is_error, Some(true));
    let unresolved_review_text = unresolved_review_res
        .content
        .first()
        .map(|content| format!("{content:?}"))
        .unwrap_or_default();
    assert!(
        unresolved_review_text.contains("fixable findings unresolved"),
        "expected unresolved directive rejection, got {unresolved_review_text:?}"
    );

    println!("TEST: Step 18c - Review Checkpoint");
    let review_res = router2
        .call_tool(
            "authoring_review_checkpoint",
            Some(review_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(review_res.is_error, Some(false));

    // Execute next should now complete the run
    let exec_res = router2
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let exec_val = exec_res.structured_content.unwrap();
    assert_eq!(exec_val["next_action"].as_str().unwrap(), "complete");

    // Shut down second server
    ct2.cancel();
    server_handle2.await.unwrap();
    crate::remove_addr_file(&data_dir);
}

/// End-to-end run-event journal (ADR 0002) trace + payload-discipline pin (J3
/// test 3 + J4). Drives a full run (host draft + mining + in-run verify) to
/// completion, then:
///  - asserts the expected per-scene kind order is present with no duplicate
///    step events, `chapter_summarized` + `checkpoint_created`/`_reviewed`
///    present, and `run_completed` last;
///  - asserts a distinctive sentinel embedded in scene prose AND canonical-fact
///    values appears in ZERO journal payloads (D3.1 no-prose contract);
///  - asserts every emitted kind is in the ADR D2 vocabulary and seqs are dense
///    1..=N (D3.4 resume-token integrity).
///
/// Env-var free: the one scene is drafted via the host path
/// (`authoring_save_scene_draft`) so this test does not touch the
/// legacy process-global CLI command. Mining and the checkpoint review use the
/// built-in local `review` route (deterministic mock miner), no agent config.
/// The agent-draft emission and the revise arm (findings -> scene_revised ->
/// clean) are covered deterministically by
/// `tools::tests::step_event_trace_covers_verify_revise_mine_sequence`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_journal_full_trace_and_payload_discipline_pin() {
    use crate::run_journal::is_run_event_kind;
    use crate::tools::{ToolRouter, ToolSerializationState};
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    // Distinctive sentinel present in prose AND a canonical-fact value; it must
    // never surface in any journal payload (ADR D3.1). `MOCK_CANON_MINE` in the
    // prose triggers the built-in local mock miner to stage a canonical_fact.
    const SENTINEL: &str = "ZZ_PROSE_SENTINEL_QWX";

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("journal.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);

    let project = svc
        .create_project(CreateProjectInput {
            name: "Journal Trace".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Mara holds the gate.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();
    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    // One general scene.
    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "First watch.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::General),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    // Start the run with mining AND in-run verify enabled.
    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
        "mining_policy": "propose_all",
        "max_revise_attempts": 1
    });
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let run_id = start_res.structured_content.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert!(run_id.starts_with("authoring_run:"));

    // Background HTTP MCP server for the harness executor (verify/mine ride the
    // running server's tools).
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct1 = ct.clone();
    let ct2 = ct.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct1))
            .with_graceful_shutdown(async move { ct2.cancelled_owned().await })
            .await
            .unwrap();
    });

    let exec_args = serde_json::json!({ "project_id": project.project_id, "run_id": run_id });

    // Host-draft scene 1.1 (prose + a canonical fact carry the sentinel;
    // MOCK_CANON_MINE triggers the local mock miner).
    let host_exec = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(host_exec.is_error, Some(false));
    let host_exec_val = host_exec.structured_content.unwrap();
    assert!(
        host_exec_val["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "expected host-draft handoff, got {host_exec_val:?}"
    );
    let save_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "Mara stood watch. MOCK_CANON_MINE ZZ_PROSE_SENTINEL_QWX marked the gate.",
        "summary": "Mara watch",
        "content_rating": "general",
        "tone": "grim",
        "canonical_facts": [{
            "fact_type": "scene_event",
            "key": "mara_watch",
            "value": "Mara watched. ZZ_PROSE_SENTINEL_QWX",
            "context": "c1s1"
        }],
        "beats": [{ "beat_type": "setup", "summary": "Mara keeps watch." }],
        "continuity_notes": ["No durable canon changes beyond the watch."]
    });
    let saved = router
        .call_tool(
            "authoring_save_scene_draft",
            Some(save_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false));

    // Drive execute_next until the run blocks (checkpoint) or completes.
    let mut guard = 0;
    loop {
        guard += 1;
        assert!(guard < 40, "run did not reach checkpoint/complete in time");
        let res = router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        let val = res.structured_content.unwrap();
        let status = val["status"].as_str().unwrap();
        if status == "blocked" || status == "completed" {
            break;
        }
    }

    // Clear the checkpoint gates, then review.
    let status_args = serde_json::json!({ "project_id": project.project_id, "run_id": run_id });
    let status_val = router
        .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let report_rel = status_val["checkpoint_reports"][0]["report_artifact_path"]
        .as_str()
        .unwrap();
    let report_path = data_dir.join("artifacts").join(report_rel);
    let report_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    let sampled_scene_ids: Vec<String> = report_json["sampled_scene_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();

    let deep_args = serde_json::json!({
        "project_id": project.project_id,
        "scope": {
            "scope_type": "chapter_range",
            "start_book_number": 1, "start_chapter_number": 1,
            "end_book_number": 1, "end_chapter_number": 1
        },
        "checks": [], "severity_filter": [], "deep_check": true, "subjects": []
    });
    let deep = router
        .call_tool("check_consistency", Some(deep_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let audit_args = serde_json::json!({
        "project_id": project.project_id, "run_id": run_id,
        "start_chapter": 1, "end_chapter": 1, "deep_consistency": deep
    });
    router
        .call_tool(
            "authoring_record_checkpoint_audit",
            Some(audit_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    for scene_id in &sampled_scene_ids {
        let review_args = serde_json::json!({ "project_id": project.project_id, "scene_id": scene_id, "rounds": 2 });
        router
            .call_tool(
                "run_dual_persona_review",
                Some(review_args.as_object().unwrap()),
            )
            .await
            .unwrap();
    }
    let review_args = serde_json::json!({
        "project_id": project.project_id, "run_id": run_id,
        "start_chapter": 1, "end_chapter": 1, "directives": ["Keep it dark."]
    });
    router
        .call_tool(
            "authoring_review_checkpoint",
            Some(review_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    // Final execute_next confirms completion.
    let final_res = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        final_res.structured_content.unwrap()["next_action"].as_str(),
        Some("complete")
    );

    ct.cancel();
    server.await.unwrap();
    crate::remove_addr_file(&data_dir);

    // -- Assert on the journal --------------------------------------------------
    let events = svc
        .repository()
        .list_run_events(&run_id, None, None)
        .await
        .unwrap();
    assert!(!events.is_empty(), "run must have journalled events");
    let kinds: Vec<&str> = events.iter().map(|e| e.kind.as_str()).collect();

    // Vocabulary pin (ADR D2): every emitted kind is a known kind.
    for kind in &kinds {
        assert!(
            is_run_event_kind(kind),
            "unknown journal kind emitted: {kind}"
        );
    }
    // Dense seqs 1..=N (ADR D3.4 resume-token integrity).
    let seqs: Vec<i64> = events.iter().map(|e| e.seq).collect();
    assert_eq!(seqs, (1..=events.len() as i64).collect::<Vec<_>>());

    // Expected kinds present, in order, no duplicate step events for the scene.
    let idx = |k: &str| kinds.iter().position(|x| *x == k);
    assert_eq!(kinds.first(), Some(&"run_started"));
    assert_eq!(
        kinds.last(),
        Some(&"run_completed"),
        "run_completed is last"
    );
    for k in [
        "scene_drafted",
        "scene_verify_completed",
        "scene_committed",
        "scene_mined",
        "beats_annotated",
        "chapter_summarized",
        "checkpoint_created",
        "checkpoint_reviewed",
    ] {
        assert!(idx(k).is_some(), "missing expected kind {k}: {kinds:?}");
    }
    // Ordering within the scene lifecycle.
    assert!(idx("scene_drafted") < idx("scene_verify_completed"));
    assert!(idx("scene_verify_completed") < idx("scene_committed"));
    assert!(idx("scene_committed") < idx("scene_mined"));
    assert!(idx("scene_mined") < idx("beats_annotated"));
    assert!(idx("beats_annotated") < idx("chapter_summarized"));
    assert!(idx("chapter_summarized") < idx("checkpoint_created"));
    // No duplicate one-per-scene step events.
    for k in [
        "scene_drafted",
        "scene_committed",
        "scene_mined",
        "beats_annotated",
    ] {
        assert_eq!(
            kinds.iter().filter(|x| **x == k).count(),
            1,
            "step event {k} must emit exactly once for the single scene: {kinds:?}"
        );
    }

    // Payload-discipline pin (ADR D3.1): the sentinel appears in ZERO payloads.
    for event in &events {
        let payload = serde_json::to_string(&event.payload).unwrap();
        assert!(
            !payload.contains(SENTINEL),
            "sentinel leaked into {} payload: {payload}",
            event.kind
        );
        assert!(
            !payload.contains("MOCK_CANON_MINE"),
            "mine evidence leaked into {} payload: {payload}",
            event.kind
        );
    }

    // The mined delta genuinely staged (proving mining ran and the sentinel/
    // evidence it carries was excluded from the journal, not merely never mined).
    let mined = events.iter().find(|e| e.kind == "scene_mined").unwrap();
    assert_eq!(mined.payload["mine_status"], serde_json::json!("staged"));
    assert_eq!(mined.payload["staged_count"], serde_json::json!(1));
}

#[tokio::test]
async fn test_two_independent_book_workspaces() {
    use spindle_adapters::sqlite::{Repository, SqliteSpindleService};
    use spindle_adapters::workspace::resolve_workspace;

    // Create temp book dir A and initialize it.
    let temp_a = TempDir::new().unwrap();
    let book_a = temp_a.path().join("book-a");
    std::fs::create_dir_all(&book_a).unwrap();
    // Simulate spindle init / workspace initialization:
    std::fs::create_dir_all(book_a.join(".spindle")).unwrap();

    // Create temp book dir B and initialize it.
    let temp_b = TempDir::new().unwrap();
    let book_b = temp_b.path().join("book-b");
    std::fs::create_dir_all(&book_b).unwrap();
    // Simulate spindle init / workspace initialization:
    std::fs::create_dir_all(book_b.join(".spindle")).unwrap();

    // Resolve workspace for A
    let ws_a = resolve_workspace(&book_a, None, None);
    assert_eq!(ws_a.db_path, book_a.join(".spindle").join("spindle.db"));

    // Resolve workspace for B
    let ws_b = resolve_workspace(&book_b, None, None);
    assert_eq!(ws_b.db_path, book_b.join(".spindle").join("spindle.db"));

    // Initialize databases
    let pool_a = SqlitePool::open(&ws_a.db_path).await.unwrap();
    let repo_a = Repository::new(pool_a, ws_a.data_dir);
    let svc_a = SqliteSpindleService::new(repo_a);

    let pool_b = SqlitePool::open(&ws_b.db_path).await.unwrap();
    let repo_b = Repository::new(pool_b, ws_b.data_dir);
    let svc_b = SqliteSpindleService::new(repo_b);

    // Create a project in book A
    let project_a = svc_a
        .create_project(CreateProjectInput {
            name: "Book A Project".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Mara holds the gate.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    // Create a different project in book B
    let project_b = svc_b
        .create_project(CreateProjectInput {
            name: "Book B Project".into(),
            project_type: "novel".into(),
            genre: "sci-fi".into(),
            reader_contract: ReaderContract {
                promise: "Spaceships fly.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    // Prove A cannot see B's data
    let search_a = svc_a
        .search_bible(SearchBibleInput {
            project_id: project_a.project_id.clone(),
            query: "Book".into(),
            limit: Some(10),
            mode: Some(SearchBibleMode::Exact),
            field: None,
            subject_table: None,
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    // B's project shouldn't be in A's database
    assert!(!search_a.results.iter().any(|r| r.title == "Book B Project"));

    // Prove B cannot see A's data
    let search_b = svc_b
        .search_bible(SearchBibleInput {
            project_id: project_b.project_id.clone(),
            query: "Book".into(),
            limit: Some(10),
            mode: Some(SearchBibleMode::Exact),
            field: None,
            subject_table: None,
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    // A's project shouldn't be in B's database
    assert!(!search_b.results.iter().any(|r| r.title == "Book A Project"));
}

// ---- T-108: authoring_prepare_run draft-route preflight ----

/// Build a service whose model router is configured from `config_toml`, seed a
/// project with a single explicit-rated planned scene in book 1 / chapter 1,
/// and return the ToolRouter plus project id ready for `authoring_prepare_run`.
async fn preflight_fixture(config_toml: &str) -> (TempDir, crate::tools::ToolRouter, String) {
    preflight_fixture_with_ratings(config_toml, &[ContentRating::Explicit]).await
}

/// As [`preflight_fixture`], but plans one scene per entry in `scene_ratings`
/// so a run can span several DISTINCT ratings. Preflight is supposed to check
/// coverage over the set of planned scene ratings, which a single-scene fixture
/// cannot distinguish from checking one rating.
async fn preflight_fixture_with_ratings(
    config_toml: &str,
    scene_ratings: &[ContentRating],
) -> (TempDir, crate::tools::ToolRouter, String) {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_preflight.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let config_path = tmp.path().join("spindle.toml");
    std::fs::write(&config_path, config_toml).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);

    let configured = svc
        .configure_agents(ConfigureAgentsInput {
            config_path: Some(config_path.to_string_lossy().to_string()),
        })
        .unwrap();
    // Hermeticity: the router loaded the injected fixture, not a home-dir file.
    assert_eq!(
        configured.source_path.as_deref(),
        Some(config_path.to_string_lossy().as_ref())
    );

    let project = svc
        .create_project(CreateProjectInput {
            name: "Preflight Project".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Mara holds the gate.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "First watch.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: scene_ratings
            .iter()
            .enumerate()
            .map(|(index, rating)| PlanChapterSceneInput {
                scene_order: index as i32 + 1,
                summary: format!("Mara meets the beast ({index})"),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(rating.clone()),
                purpose: "climax".into(),
                ..Default::default()
            })
            .collect(),
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );
    let project_id = project.project_id.clone();
    // Keep svc alive for the duration by leaking through the router clone; drop
    // the standalone handle now that router owns its own clone.
    drop(svc);
    (tmp, router, project_id)
}

async fn call_prepare(router: &crate::tools::ToolRouter, project_id: &str) -> serde_json::Value {
    let prep_args = serde_json::json!({
        "project_id": project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1
    });
    let res = router
        .call_tool(
            "authoring_prepare_run",
            Some(prep_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(res.is_error, Some(false));
    res.structured_content.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_blocks_when_draft_route_lacks_explicit_coverage() {
    // Draft agent only covers general/teen; the planned scene is explicit.
    let config = r#"
[health_check]
enabled = false

[[agents]]
id = "tame-draft"
name = "Tame Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen"]

[[routing]]
route = "draft"
agent = "tame-draft"
"#;
    let (_tmp, router, project_id) = preflight_fixture(config).await;
    let val = call_prepare(&router, &project_id).await;

    assert_eq!(
        val["ready_to_draft"].as_bool(),
        Some(false),
        "explicit scene with no explicit coverage must block: {val:?}"
    );
    let reqs = val["missing_requirements"].as_array().unwrap();
    assert!(
        reqs.iter().any(|r| {
            let s = r.as_str().unwrap();
            s.contains("draft") && s.contains("explicit")
        }),
        "expected a missing_requirements entry naming route draft + rating explicit, got {reqs:?}"
    );
}

/// Mixed-rating run, split agents: a default agent serving general/teen/mature
/// plus an uncensored agent bound to `draft` for explicit only. Every planned
/// rating has a home, so preflight must clear the run — the General scenes must
/// NOT be dragged onto the explicit agent's coverage requirement, and the
/// Explicit scene must not be judged against the default agent's.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_passes_for_mixed_rating_chapter_with_split_agents() {
    let config = r#"
[health_check]
enabled = false

[[agents]]
id = "default-agent"
name = "Default Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen", "mature"]

[[agents]]
id = "explicit-agent"
name = "Uncensored Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["explicit"]

[[routing]]
route = "draft"
agent = "default-agent"

[[routing]]
route = "draft"
agent = "explicit-agent"
rating = "explicit"
"#;
    let (_tmp, router, project_id) = preflight_fixture_with_ratings(
        config,
        &[
            ContentRating::General,
            ContentRating::General,
            ContentRating::Explicit,
        ],
    )
    .await;
    let val = call_prepare(&router, &project_id).await;

    assert_eq!(
        val["ready_to_draft"].as_bool(),
        Some(true),
        "a mixed chapter whose every planned rating has a route must clear: {val:?}"
    );
    assert!(
        val["missing_requirements"]
            .as_array()
            .is_none_or(|reqs| reqs.is_empty()),
        "no requirement should be missing: {val:?}"
    );
}

/// The other half of the mixed-rating contract: adding one Explicit scene to an
/// otherwise-General chapter DOES require explicit draft coverage. Without a
/// per-rating override, the default agent (general/teen/mature) is what the
/// explicit scene would resolve to, and it does not cover explicit — so the run
/// blocks, and the complaint names explicit rather than the ratings that are
/// fine.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_blocks_mixed_chapter_when_only_the_explicit_scene_lacks_coverage() {
    let config = r#"
[health_check]
enabled = false

[[agents]]
id = "default-agent"
name = "Default Agent"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "teen", "mature"]

[[routing]]
route = "draft"
agent = "default-agent"
"#;
    let (_tmp, router, project_id) = preflight_fixture_with_ratings(
        config,
        &[
            ContentRating::General,
            ContentRating::General,
            ContentRating::Explicit,
        ],
    )
    .await;
    let val = call_prepare(&router, &project_id).await;

    assert_eq!(
        val["ready_to_draft"].as_bool(),
        Some(false),
        "one uncovered explicit scene must block the run: {val:?}"
    );
    let reqs = val["missing_requirements"].as_array().unwrap();
    assert!(
        reqs.iter().any(|r| {
            let s = r.as_str().unwrap();
            s.contains("draft") && s.contains("explicit")
        }),
        "expected a requirement naming route draft + rating explicit, got {reqs:?}"
    );
    // The covered ratings must not be reported as gaps — that would push the
    // operator toward routing the whole chapter at the explicit agent.
    assert!(
        !reqs.iter().any(|r| r.as_str().unwrap().contains("general")),
        "general scenes are covered and must not appear as gaps: {reqs:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_blocks_when_draft_agent_missing_api_key() {
    let env_var = "SPINDLE_T108_PREPARE_MISSING_KEY";
    assert!(
        std::env::var(env_var).is_err(),
        "test precondition: {env_var} must be unset"
    );
    let config = format!(
        r#"
[health_check]
enabled = false

[[agents]]
id = "keyed-draft"
name = "Keyed Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
api_key_env = "{env_var}"
ratings = ["explicit"]

[[routing]]
route = "draft"
agent = "keyed-draft"
"#
    );
    let (_tmp, router, project_id) = preflight_fixture(&config).await;
    let val = call_prepare(&router, &project_id).await;

    assert_eq!(val["ready_to_draft"].as_bool(), Some(false));
    let reqs = val["missing_requirements"].as_array().unwrap();
    let entry = reqs
        .iter()
        .map(|r| r.as_str().unwrap())
        .find(|s| s.contains("keyed-draft"))
        .unwrap_or_else(|| panic!("expected entry naming agent keyed-draft, got {reqs:?}"));
    assert!(
        entry.contains(env_var),
        "entry must name the env var: {entry}"
    );
    // Message must carry only the env var NAME — never any value/key material.
    assert!(
        !entry.contains("secret") && !entry.contains('='),
        "entry must not leak any key material or value: {entry}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_passes_when_draft_agent_covers_explicit() {
    // Positive control: explicit-covering, keyless agent — prepare must pass.
    let config = r#"
[health_check]
enabled = false

[[agents]]
id = "bold-draft"
name = "Bold Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "bold-draft"
"#;
    let (_tmp, router, project_id) = preflight_fixture(config).await;
    let val = call_prepare(&router, &project_id).await;
    assert_eq!(
        val["ready_to_draft"].as_bool(),
        Some(true),
        "explicit-covering keyless agent should pass: {val:?}"
    );
}

/// Like [`call_prepare`] but threads a `mining_policy` so the mine-route
/// fallback preflight (evolution §3.1/§4.4) runs.
async fn call_prepare_with_mining(
    router: &crate::tools::ToolRouter,
    project_id: &str,
    mining_policy: &str,
) -> serde_json::Value {
    let prep_args = serde_json::json!({
        "project_id": project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "mining_policy": mining_policy,
    });
    let res = router
        .call_tool(
            "authoring_prepare_run",
            Some(prep_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(res.is_error, Some(false));
    res.structured_content.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_with_propose_all_blocks_when_mine_route_lacks_explicit_coverage() {
    // Test 6: the draft agent covers explicit (draft preflight passes), but the
    // `mine` AND `review` routes are both overridden by external agents that
    // cover only general — so the mine fallback ladder (mine → review) is
    // exhausted for the planned explicit scene. Overriding review is required
    // because the built-in local review route otherwise serves every rating and
    // would clear the ladder. With mining_policy=propose_all prepare must push a
    // canon-mining missing_requirements entry (I8: fail at prepare, not at 2am).
    // The default prepare call (no policy) must still pass.
    let config = r#"
[health_check]
enabled = false

[[agents]]
id = "bold-draft"
name = "Bold Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "explicit"]

[[agents]]
id = "tame-mine"
name = "Tame Mine"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general"]

[[routing]]
route = "draft"
agent = "bold-draft"

[[routing]]
route = "mine"
agent = "tame-mine"

[[routing]]
route = "review"
agent = "tame-mine"
"#;
    let (_tmp, router, project_id) = preflight_fixture(config).await;

    // Without a policy, prepare skips the mine check entirely and passes.
    let baseline = call_prepare(&router, &project_id).await;
    assert_eq!(
        baseline["ready_to_draft"].as_bool(),
        Some(true),
        "policy-less prepare must not run the mine preflight: {baseline:?}"
    );

    // With propose_all, the explicit scene has no cleared mine/review route.
    let val = call_prepare_with_mining(&router, &project_id, "propose_all").await;
    assert_eq!(
        val["ready_to_draft"].as_bool(),
        Some(false),
        "propose_all with uncovered explicit mining must block: {val:?}"
    );
    let reqs = val["missing_requirements"].as_array().unwrap();
    assert!(
        reqs.iter().any(|r| {
            let s = r.as_str().unwrap();
            s.contains("Canon mining") && s.contains("explicit")
        }),
        "expected a canon-mining missing_requirements entry naming rating explicit, got {reqs:?}"
    );
}

/// Like [`call_prepare`] but threads a `checkpoint_policy` so the review-route
/// preflight (evolution §3.3 K2) runs.
async fn call_prepare_with_checkpoint_policy(
    router: &crate::tools::ToolRouter,
    project_id: &str,
    checkpoint_policy: &str,
) -> serde_json::Value {
    let prep_args = serde_json::json!({
        "project_id": project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_policy": checkpoint_policy,
    });
    let res = router
        .call_tool(
            "authoring_prepare_run",
            Some(prep_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(res.is_error, Some(false));
    res.structured_content.unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_with_auto_advisory_blocks_when_review_route_lacks_explicit_coverage() {
    // K2 test 2: the draft agent covers explicit (draft preflight passes), but
    // the `review` route is overridden by an external agent that covers only
    // general — so an auto_advisory run's checkpoint automation (which runs its
    // sampled dual-persona reviews AND deep pass through `review`) cannot serve
    // the planned explicit scene. prepare must push a missing_requirements entry
    // naming policy + route review + rating explicit (I8: fail at prepare, not
    // at 2am). The policy-less prepare must still pass; auto_strict blocks too.
    let config = r#"
[health_check]
enabled = false

[[agents]]
id = "bold-draft"
name = "Bold Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "explicit"]

[[agents]]
id = "tame-review"
name = "Tame Review"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general"]

[[routing]]
route = "draft"
agent = "bold-draft"

[[routing]]
route = "review"
agent = "tame-review"
"#;
    let (_tmp, router, project_id) = preflight_fixture(config).await;

    // Policy-less prepare skips the review preflight and passes.
    let baseline = call_prepare(&router, &project_id).await;
    assert_eq!(
        baseline["ready_to_draft"].as_bool(),
        Some(true),
        "policy-less prepare must not run the review preflight: {baseline:?}"
    );

    // auto_advisory: the explicit scene has no cleared review route → block.
    let val = call_prepare_with_checkpoint_policy(&router, &project_id, "auto_advisory").await;
    assert_eq!(
        val["ready_to_draft"].as_bool(),
        Some(false),
        "auto_advisory with uncovered explicit review must block: {val:?}"
    );
    let reqs = val["missing_requirements"].as_array().unwrap();
    assert!(
        reqs.iter().any(|r| {
            let s = r.as_str().unwrap();
            s.contains("auto_advisory") && s.contains("review") && s.contains("explicit")
        }),
        "expected a missing_requirements entry naming policy auto_advisory + route review + rating explicit, got {reqs:?}"
    );

    // auto_strict is gated identically.
    let strict = call_prepare_with_checkpoint_policy(&router, &project_id, "auto_strict").await;
    assert_eq!(strict["ready_to_draft"].as_bool(), Some(false));
    assert!(
        strict["missing_requirements"]
            .as_array()
            .unwrap()
            .iter()
            .any(|r| r.as_str().unwrap().contains("auto_strict")),
        "auto_strict must block with a policy-named entry too: {strict:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn prepare_run_with_auto_advisory_passes_when_review_covers_explicit() {
    // K2 positive control: a `review` agent covering explicit clears the auto
    // policy precondition. (No `review` override at all also passes, since the
    // built-in local review route serves every rating — asserted implicitly by
    // the blocking test's need to override review to fail.)
    let config = r#"
[health_check]
enabled = false

[[agents]]
id = "bold-draft"
name = "Bold Draft"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "explicit"]

[[agents]]
id = "bold-review"
name = "Bold Review"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "model"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "bold-draft"

[[routing]]
route = "review"
agent = "bold-review"
"#;
    let (_tmp, router, project_id) = preflight_fixture(config).await;
    let val = call_prepare_with_checkpoint_policy(&router, &project_id, "auto_advisory").await;
    assert_eq!(
        val["ready_to_draft"].as_bool(),
        Some(true),
        "explicit-covering review agent must clear the auto_advisory precondition: {val:?}"
    );
}

// =============================================================================
// Canon-mining run integration (evolution §3.1 — P1 run integration)
// =============================================================================

/// The single mock CLI draft/review agent script shared by every CLI-agent
/// integration fixture (mining, verify/revise). Each configured CLI agent uses
/// its own endpoint, without process-global command mutation. Argv is `[route, prompt]`.
///
/// Draft branch: emits a valid `GeneratedScenePackage`. The prose carries the
/// `MOCK_CANON_MINE` sentinel (mining tests recognize it; inert everywhere else)
/// and the tone drives `tone_consistency`:
/// - tone starts `"grim"` (outside a declared `tone: solemn` boundary → warning);
/// - on a revision (prompt carries the appended `## Revision directives` block)
///   it switches to `"solemn"` and resolves the finding — UNLESS the prompt
///   names the `STUBBORN_SCENE` synopsis marker, in which case it stays `"grim"`
///   so the convergence guard can park the scene.
///
/// Non-draft (review) branch: a plain strengths/concerns block.
const UNIVERSAL_MOCK_AGENT_SCRIPT: &str = r#"#!/bin/bash
ROUTE=$1
if [ "$2" = "--prompt-file" ]; then
  PROMPT=$(cat -- "$3")
else
  PROMPT=$2
fi
if [ "$ROUTE" = "draft" ]; then
  # BUG 3 fixture: a scene whose synopsis carries MOCK_DRAFT_JSONFREE gets a
  # draft reply with NO JSON at all, so the harness parse fails every time. The
  # test asserts the poisoned completion is cleared and the next execute
  # re-dispatches (a second recorded dispatch) rather than re-parsing forever.
  if echo "$PROMPT" | grep -q "MOCK_DRAFT_JSONFREE"; then
    echo "I'll pull Spindle canon first, then draft. No JSON in this reply at all."
    exit 0
  fi
  # BUG 2 fixture: a scene whose synopsis carries MOCK_DRAFT_NARRATION gets a
  # grok-style reply — short narration + tool-call chatter, then the real JSON
  # document at the TAIL. The tail-first extraction must recover it so the draft
  # step completes.
  if echo "$PROMPT" | grep -q "MOCK_DRAFT_NARRATION"; then
    cat <<EOF
I'll pull Spindle canon first, then draft the scene.
Calling search_bible for the Ash Gate.
Found it. Drafting now.

{
  "full_text": "Mara stood watch at the Ash Gate, clutching her salt charm.",
  "summary": "Mara watch",
  "tone": "grim",
  "character_states": [],
  "canonical_facts": [],
  "relationship_updates": [],
  "beats": [],
  "continuity_notes": []
}
EOF
    exit 0
  fi
  TONE="grim"
  if echo "$PROMPT" | grep -q "Revision directives"; then
    if ! echo "$PROMPT" | grep -q "STUBBORN_SCENE"; then
      TONE="solemn"
    fi
  fi
  # Copy any reader-sim sentinel the chapter synopsis carries into the prose, so
  # a reader-sim fixture steers each chapter's committed prose purely via data in
  # the DB (this shared script is the single process-stable CLI command).
  READER=$(echo "$PROMPT" | grep -oE 'MOCK_READER_[A-Z_]+' | head -1)
  # Copy any per-scene sentinel the chapter synopsis carries into the prose. This
  # lets a fixture give one chapter DISTINCT committed prose (e.g. to prove an
  # explicit scene's prose is never dispatched to a review route) without the
  # otherwise-identical mock literal aliasing two scenes together. Inert unless a
  # synopsis carries a MOCK_SCENE_* marker.
  SCENE=$(echo "$PROMPT" | grep -oE 'MOCK_SCENE_[A-Z_]+' | head -1)
  cat <<EOF
{
  "full_text": "The grey-eyed stranger crossed the hall. MOCK_CANON_MINE $READER $SCENE as the door swung wide.",
  "summary": "Stranger crosses",
  "tone": "$TONE",
  "character_states": [],
  "canonical_facts": [],
  "relationship_updates": [],
  "beats": [],
  "continuity_notes": []
}
EOF
elif echo "$PROMPT" | grep -q "cumulative reader simulation"; then
  # The reader-sim pass rides the review route (reader_sim falls back to review).
  # MOCK_READER_DIP -> dipping + one warning concern (retread).
  # MOCK_READER_NOTES_ECHO -> steady + notes echoing the first 40 chars of the
  # prior-notes block with a PRIOR: marker, proving memory flow.
  # Otherwise -> high/steady, no concerns.
  if echo "$PROMPT" | grep -q "MOCK_READER_MALFORMED"; then
    # A non-JSON reply the strict parser rejects -> the pass records "unparsed"
    # and preserves prior notes (test-only sentinel, not part of R4's contract).
    echo 'the reader shrugs; no structured verdict today'
  elif echo "$PROMPT" | grep -q "MOCK_READER_DIP"; then
    echo '{"engagement":"dipping","notes":"The reader felt the second market scene retread the first.","concerns":[{"severity":"warning","description":"the second market scene retreads the first"}]}'
  elif echo "$PROMPT" | grep -q "MOCK_READER_NOTES_ECHO"; then
    # Extract the prior-notes block: everything after "YOUR PRIOR NOTES:" up to
    # the blank line, then the first 40 chars.
    ECHO=$(echo "$PROMPT" | sed -n '/YOUR PRIOR NOTES:/,/^$/p' | sed '1d;/^$/d' | head -c 40)
    echo "{\"engagement\":\"steady\",\"notes\":\"The reader stays with the story. PRIOR:${ECHO}\",\"concerns\":[]}"
  else
    echo '{"engagement":"high","notes":"The reader is fully engaged.","concerns":[]}'
  fi
else
  cat <<EOF
STRENGTHS:
- ok
CONCERNS:
- none
EOF
fi
"#;

/// Write the shared mock script once. Fixtures configure its path explicitly;
/// each agent dispatches its own endpoint without mutating the process environment.
fn universal_mock_agent_path() -> std::path::PathBuf {
    use std::os::unix::fs::PermissionsExt;
    use std::sync::OnceLock;
    static PATH: OnceLock<std::path::PathBuf> = OnceLock::new();
    PATH.get_or_init(|| {
        let path = std::env::temp_dir().join("spindle_universal_mock_agent.sh");
        std::fs::write(&path, UNIVERSAL_MOCK_AGENT_SCRIPT).unwrap();
        let mut perms = std::fs::metadata(&path).unwrap().permissions();
        perms.set_mode(0o755);
        std::fs::set_permissions(&path, perms).unwrap();
        path
    })
    .clone()
}

/// Shared setup for the mining run integration tests. Mirrors the C1 flow's
/// structure: a mock CLI draft/review agent, an HTTP MCP server the harness
/// connects to, a project with one general scene planned, and a started run
/// carrying the given `mining_policy`. Returns everything a test needs to drive
/// `authoring_execute_next` / `authoring_save_scene_draft` / `authoring_status`
/// and read canon deltas, plus the run id and project id.
struct MiningRunFixture {
    _tmp: TempDir,
    svc: SqliteSpindleService,
    router: crate::tools::ToolRouter,
    project_id: String,
    run_id: String,
    ct: tokio_util::sync::CancellationToken,
    server_handle: tokio::task::JoinHandle<()>,
    data_dir: std::path::PathBuf,
}

/// Build a mining-run fixture. `config_extra_routing` is appended to the base
/// config (which wires a general+explicit-covering draft agent and leaves the
/// review/mine routes to the built-in local adapters), letting a test override
/// the `mine` route to force a skip. `mining_policy` is the run's opt-in string
/// (e.g. "propose_all" or "disabled").
async fn mining_run_fixture(
    config_extra_routing: &str,
    mining_policy: Option<&str>,
) -> MiningRunFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_mining.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // Mock CLI agent: draft returns prose carrying the MOCK_CANON_MINE sentinel
    // so the committed scene mines into a canonical_fact; review returns a plain
    // strengths/concerns block (unused by mining, present for completeness).
    // Uses the process-stable universal script so the shared global env var is
    // race-safe across parallel mining/verify tests (see helper doc).
    let script_path = universal_mock_agent_path();

    let config_path = tmp.path().join("config.toml");
    // NOTE: the base config configures ONLY the draft route. It deliberately
    // leaves `review` unconfigured so the canon miner's mine→review fallback
    // lands on the built-in local review adapter, which recognizes the
    // MOCK_CANON_MINE sentinel and stages a deterministic delta. A test that
    // wants to force a mining skip overrides the `mine` route via `extra`.
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"
{extra}
"#,
        script = script_path.display(),
        extra = config_extra_routing,
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Mining Run".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Mined canon.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "First watch.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::General),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    // Start the run with the mining policy.
    let mut start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
    });
    if let Some(policy) = mining_policy {
        start_args["mining_policy"] = serde_json::Value::String(policy.to_string());
    }
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let start_val = start_res.structured_content.unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "run should start active: {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    // Background HTTP MCP server the harness connects to for the mining step.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct_clone1 = ct.clone();
    let ct_clone2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct_clone1))
            .with_graceful_shutdown(async move { ct_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    MiningRunFixture {
        _tmp: tmp,
        svc,
        router,
        project_id: project.project_id,
        run_id,
        ct,
        server_handle,
        data_dir: data_dir.clone(),
    }
}

/// Host-draft scene 1.1 with `full_text` and advance through its host-draft
/// pause + save, returning the exec/save router. Shared by the mining tests.
async fn host_draft_and_save_scene_1(fx: &MiningRunFixture, full_text: &str) {
    let exec_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });
    // First execute_next pauses for host draft.
    let host_exec = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let host_exec_val = host_exec.structured_content.unwrap();
    assert!(
        host_exec_val["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "expected host-draft pause, got {host_exec_val:?}"
    );

    let save_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": full_text,
        "summary": "s",
        "content_rating": "general",
        "tone": "grim",
        "continuity_notes": ["No durable canon changes beyond the mined fact."]
    });
    let saved = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            Some(save_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        saved.structured_content.unwrap()["status"].as_str(),
        Some("saved")
    );
}

async fn execute_next(fx: &MiningRunFixture) -> serde_json::Value {
    let exec_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });
    let result = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        result.is_error,
        Some(false),
        "authoring_execute_next failed: {result:?}"
    );
    result.structured_content.unwrap()
}

async fn status(fx: &MiningRunFixture) -> serde_json::Value {
    let status_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });
    fx.router
        .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap()
}

async fn shutdown(fx: MiningRunFixture) {
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    crate::remove_addr_file(&fx.data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mining_run_stages_deltas_between_commit_and_beats() {
    // Test 2: a propose_all run mines the committed scene between commit and
    // beats. execute_next after commit performs mining; status shows
    // mine_status "staged" with a count; deltas exist via list_canon_deltas;
    // then beats proceed.
    let fx = mining_run_fixture("", Some("propose_all")).await;

    // Host-draft the scene carrying the mining sentinel, then commit it.
    host_draft_and_save_scene_1(
        &fx,
        "The grey-eyed stranger crossed the hall. MOCK_CANON_MINE as the door swung wide.",
    )
    .await;
    let commit = execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "expected commit, got {commit:?}"
    );

    // Next action must be MineScene (not annotate beats) — the propose_all gate.
    let mine = execute_next(&fx).await;
    assert!(
        mine["executed_action"]
            .as_str()
            .unwrap()
            .contains("mine canon"),
        "expected mine step between commit and beats, got {mine:?}"
    );

    // Status surfaces the honest mine outcome on the scene entry.
    let st = status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert_eq!(
        scene["mine_status"].as_str(),
        Some("staged"),
        "expected mine_status staged, got {st:?}"
    );
    assert!(
        scene["mine_detail"].as_str().unwrap().contains("staged 1"),
        "expected staged count detail, got {scene:?}"
    );

    // Deltas are really staged on the branch.
    let list_args = serde_json::json!({
        "project_id": fx.project_id,
        "status": "staged",
    });
    let list = fx
        .router
        .call_tool("list_canon_deltas", Some(list_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let deltas = list["deltas"].as_array().unwrap();
    assert_eq!(deltas.len(), 1, "one staged delta expected: {list:?}");
    assert_eq!(deltas[0]["delta_class"].as_str(), Some("canonical_fact"));

    // Beats proceed next (mining fired once, mine_status is now Some).
    let beats = execute_next(&fx).await;
    assert!(
        beats["executed_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats"),
        "expected annotate beats after mining, got {beats:?}"
    );

    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn mining_run_skips_honestly_when_route_uncleared_and_advances() {
    // Test 3: the `mine` route is overridden by an agent that does NOT cover
    // the scene's `general` rating, so mining skips honestly (mine_status
    // "skipped", detail naming the rating). The run still advances to beats —
    // mining never blocks (I8).
    let extra = r#"
[[agents]]
id = "tame-mine"
name = "Tame Mine"
provider = "cli"
endpoint = "/bin/true"
model = "default"
ratings = ["teen"]

[[routing]]
route = "mine"
agent = "tame-mine"
"#;
    let fx = mining_run_fixture(extra, Some("propose_all")).await;

    host_draft_and_save_scene_1(&fx, "A quiet watch. No sentinel here, just prose.").await;
    let commit = execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );

    // Mining runs and skips (uncleared mine route for general), advancing anyway.
    let mine = execute_next(&fx).await;
    assert!(
        mine["executed_action"]
            .as_str()
            .unwrap()
            .contains("mine canon"),
        "expected mine step, got {mine:?}"
    );
    assert_ne!(
        mine["status"].as_str(),
        Some("blocked"),
        "mining must never block the run: {mine:?}"
    );

    let st = status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert_eq!(scene["mine_status"].as_str(), Some("skipped"), "got {st:?}");
    assert!(
        scene["mine_detail"].as_str().unwrap().contains("general"),
        "skip detail must name the uncleared rating, got {scene:?}"
    );

    // No deltas were staged.
    let list_args = serde_json::json!({ "project_id": fx.project_id, "status": "staged" });
    let list = fx
        .router
        .call_tool("list_canon_deltas", Some(list_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        list["deltas"].as_array().unwrap().is_empty(),
        "no deltas: {list:?}"
    );

    // Run advances to beats despite the skip.
    let beats = execute_next(&fx).await;
    assert!(
        beats["executed_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats"),
        "run must advance to beats after a skip, got {beats:?}"
    );

    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_less_run_never_yields_mine_scene() {
    // Test 4 (plan-level companion): a run started with NO mining_policy goes
    // straight from commit to beats — MineScene is never scheduled.
    let fx = mining_run_fixture("", None).await;

    host_draft_and_save_scene_1(&fx, "A watch with MOCK_CANON_MINE present but no policy.").await;
    let commit = execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );

    // With no policy the very next action is annotate beats — never mine.
    let next = execute_next(&fx).await;
    assert!(
        next["executed_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats"),
        "policy-less run must skip mining entirely, got {next:?}"
    );
    assert!(
        !next["executed_action"]
            .as_str()
            .unwrap()
            .contains("mine canon"),
        "policy-less run must never mine, got {next:?}"
    );

    // The scene's mine_status stays absent (mining not attempted).
    let st = status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert!(scene.get("mine_status").is_none() || scene["mine_status"].is_null());

    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pre_upgrade_run_row_opens_and_resumes_with_null_policy_disabled() {
    // Test 5: a run row written WITHOUT a mining_policy (NULL = pre-upgrade /
    // V0024-era) opens fine and resumes. NULL policy = disabled: after commit
    // the loop goes straight to beats, no MineScene. This proves the additive
    // columns default cleanly for existing rows.
    let fx = mining_run_fixture("", None).await;

    // Confirm the persisted run row carries a NULL mining_policy (disabled).
    let (run, _, _, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        run.mining_policy, None,
        "pre-upgrade/default run must persist NULL policy"
    );
    // P2.2: the V0026 verify/revise columns also default cleanly for a run that
    // predates them — NULL max_revise_attempts = disabled (the same additive
    // guarantee C9 pins). A V0025-era row resumes with the revise loop off.
    assert_eq!(
        run.max_revise_attempts, None,
        "pre-upgrade/default run must persist NULL max_revise_attempts (revise disabled)"
    );

    // Resume: host-draft, commit, then the next action is beats (disabled).
    host_draft_and_save_scene_1(&fx, "A resumed watch, no mining.").await;
    let commit = execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );
    let next = execute_next(&fx).await;
    assert!(
        next["executed_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats"),
        "NULL-policy (disabled) run must go commit -> beats, got {next:?}"
    );

    shutdown(fx).await;
}

// =============================================================================
// Residue reconciliation over pre-existing content (defect items 1–3)
// =============================================================================

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_over_preexisting_prose_and_summary_adopts_and_proceeds() {
    // Defect item 1: a chapter drafted OUTSIDE any run (prose saved via the
    // plain save_scene_draft tool, summary via save_summary) must not deadlock
    // a fresh run on "persisted summary but scenes not beats_annotated". The
    // first execute adopts the pre-existing reality (scenes beats_annotated,
    // summary_saved=true) and proceeds straight to the chapter's checkpoint.
    let fx = mining_run_fixture("", None).await;

    let save_args = serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "Out-of-band prose: Mara held the gate through the night.",
        "summary": "Mara holds the gate.",
        "content_rating": "general",
        "tone": "grim"
    });
    let saved = fx
        .router
        .call_tool("save_scene_draft", Some(save_args.as_object().unwrap()))
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "out-of-band save failed");

    let summary_args = serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "chapter_number": 1,
        "summary": "Chapter 1: the gate holds.",
        "key_events": ["gate held"],
        "character_changes": [],
        "relationship_shifts": [],
        "arc_advances": [],
        "promise_events": []
    });
    let summarized = fx
        .router
        .call_tool("save_summary", Some(summary_args.as_object().unwrap()))
        .await
        .unwrap();
    assert_eq!(
        summarized.is_error,
        Some(false),
        "out-of-band summary failed"
    );

    let exec = execute_next(&fx).await;
    assert_ne!(
        exec["message"].as_str(),
        Some("Execution blocked by errors."),
        "pre-existing content must be adopted, not blocked: {exec:?}"
    );
    assert!(
        exec["executed_action"]
            .as_str()
            .unwrap()
            .contains("run checkpoint"),
        "adopted chapter should proceed to its checkpoint, got {exec:?}"
    );

    let st = status(&fx).await;
    let chapter = &st["chapters"][0];
    assert_eq!(
        chapter["scenes"][0]["phase"].as_str(),
        Some("beats_annotated"),
        "adopted scene must sit at beats_annotated: {st:?}"
    );
    assert_eq!(
        chapter["summary_saved"].as_bool(),
        Some(true),
        "adopted chapter must be summary_saved: {st:?}"
    );

    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_summary_artifact_from_prior_pass_is_regenerated_not_reused() {
    // Defect item 2: a summaries/chapter-0001.json artifact left behind by an
    // earlier pass — whose save_summary_output references a chapter_summary
    // row that no longer exists — must NOT count as idempotency proof. The
    // save-summary step must regenerate from the current scene packages and
    // persist a real row, otherwise the run marks summary_saved with no
    // persisted summary and blocks on the next execute.
    let fx = mining_run_fixture("", None).await;

    let artifacts_root = fx.data_dir.join("artifacts");
    let stale_rel = spindle_harness::artifacts::ArtifactStore::summary_relative_path(1);
    let stale_path = artifacts_root.join(&stale_rel);
    std::fs::create_dir_all(stale_path.parent().unwrap()).unwrap();
    let mut stale = spindle_harness::artifacts::ChapterSummaryArtifact::new(
        1,
        "in-process".to_string(),
        "deterministic-summary".to_string(),
        "Artifact from an earlier out-of-band pass.".to_string(),
    );
    stale.truncated = false;
    stale.package = Some(spindle_harness::artifacts::GeneratedChapterSummaryPackage {
        summary: "OLD STALE SUMMARY".to_string(),
        key_events: vec!["stale event".to_string()],
        character_changes: vec![],
        relationship_shifts: vec![],
        arc_advances: vec![],
        promise_events: vec![],
    });
    stale.save_summary_output = Some(spindle_core::models::SaveSummaryOutput {
        chapter_summary_id: "chapter_summary:vanished".to_string(),
    });
    std::fs::write(&stale_path, serde_json::to_string_pretty(&stale).unwrap()).unwrap();

    host_draft_and_save_scene_1(&fx, "Fresh prose for a fresh summary.").await;
    let commit = execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{commit:?}"
    );
    let beats = execute_next(&fx).await;
    assert!(
        beats["executed_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats"),
        "{beats:?}"
    );
    let summary_step = execute_next(&fx).await;
    assert!(
        summary_step["executed_action"]
            .as_str()
            .unwrap()
            .contains("save summary"),
        "{summary_step:?}"
    );

    let branch = fx
        .svc
        .repository()
        .get_active_branch(&fx.project_id)
        .await
        .unwrap();
    let row = fx
        .svc
        .repository()
        .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap()
        .expect("save-summary step must persist a chapter_summary row on the current branch");
    assert_ne!(
        row.summary, "OLD STALE SUMMARY",
        "stale artifact content must not be reused for new prose"
    );

    // The run must be able to continue (previously: blocked with "marked
    // summary_saved in state but no persisted summary exists").
    let next = execute_next(&fx).await;
    assert_ne!(
        next["message"].as_str(),
        Some("Execution blocked by errors."),
        "run must not block after summary regeneration: {next:?}"
    );

    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_revision_resave_invalidates_summary_and_pipeline_regenerates() {
    // Defect item 3: the documented revise-during-await_checkpoint_review flow
    // (authoring_save_scene_draft → recommit) resets the scene to draft_saved
    // while the chapter's freshly persisted summary row still exists. The
    // re-save must invalidate that summary (row + harness flag) so the next
    // execute resumes the pipeline instead of blocking on the residue rule,
    // and the pipeline regenerates the summary after checkpoint approval.
    let fx = mining_run_fixture("", None).await;
    let repo = fx.svc.repository();

    host_draft_and_save_scene_1(&fx, "First-pass prose at the gate.").await;
    let mut reached_checkpoint = false;
    for _ in 0..6 {
        let out = execute_next(&fx).await;
        if out["executed_action"]
            .as_str()
            .unwrap_or("")
            .contains("run checkpoint")
        {
            reached_checkpoint = true;
            break;
        }
    }
    assert!(reached_checkpoint, "run never reached its checkpoint");

    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    assert!(
        repo.get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
            .await
            .unwrap()
            .is_some(),
        "summary row must exist before the revision"
    );

    // Operator revises the scene during await_checkpoint_review.
    let resave_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "Revised prose: the gate holds, but barely.",
        "summary": "revised",
        "content_rating": "general",
        "tone": "grim",
        "continuity_notes": ["Revision during checkpoint review; no canon changes."]
    });
    let resaved = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            Some(resave_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(resaved.is_error, Some(false), "revision re-save failed");

    // The stale summary row is gone and the harness flag is reset.
    assert!(
        repo.get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
            .await
            .unwrap()
            .is_none(),
        "re-save must delete the now-stale chapter summary row"
    );
    let st = status(&fx).await;
    assert_eq!(
        st["chapters"][0]["summary_saved"].as_bool(),
        Some(false),
        "re-save must reset summary_saved: {st:?}"
    );

    // The next execute must NOT trip the residue rule; the checkpoint is still
    // awaiting review.
    let exec = execute_next(&fx).await;
    assert_ne!(
        exec["message"].as_str(),
        Some("Execution blocked by errors."),
        "re-save during checkpoint review must not block the run: {exec:?}"
    );
    assert!(
        exec["next_action"]
            .as_str()
            .unwrap()
            .contains("await checkpoint review"),
        "checkpoint should still be pending review: {exec:?}"
    );

    // Approve the checkpoint (deep audit + sampled reviews + operator review).
    let deep_args = serde_json::json!({
        "project_id": fx.project_id,
        "scope": {
            "scope_type": "chapter_range",
            "book_number": null,
            "start_book_number": 1,
            "start_chapter_number": 1,
            "end_book_number": 1,
            "end_chapter_number": 1
        },
        "checks": [],
        "severity_filter": [],
        "deep_check": true,
        "subjects": []
    });
    let deep = fx
        .router
        .call_tool("check_consistency", Some(deep_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let audit_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "start_chapter": 1,
        "end_chapter": 1,
        "deep_consistency": deep
    });
    let audit = fx
        .router
        .call_tool(
            "authoring_record_checkpoint_audit",
            Some(audit_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(audit.is_error, Some(false));

    let report_rel = st["checkpoint_reports"][0]["report_artifact_path"]
        .as_str()
        .unwrap();
    let report_json: serde_json::Value = serde_json::from_str(
        &std::fs::read_to_string(fx.data_dir.join("artifacts").join(report_rel)).unwrap(),
    )
    .unwrap();
    for scene_id in report_json["sampled_scene_ids"].as_array().unwrap() {
        let review_args = serde_json::json!({
            "project_id": fx.project_id,
            "scene_id": scene_id,
            "rounds": 2
        });
        let review = fx
            .router
            .call_tool(
                "run_dual_persona_review",
                Some(review_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(review.is_error, Some(false));
    }
    let review_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "start_chapter": 1,
        "end_chapter": 1,
        "directives": ["Keep the revision."]
    });
    let reviewed = fx
        .router
        .call_tool(
            "authoring_review_checkpoint",
            Some(review_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        reviewed.is_error,
        Some(false),
        "checkpoint review failed: {reviewed:?}"
    );

    // Post-approval the pipeline re-commits the revised scene and regenerates
    // the chapter summary.
    let mut resummarized = false;
    for _ in 0..6 {
        let out = execute_next(&fx).await;
        if out["executed_action"]
            .as_str()
            .unwrap_or("")
            .contains("save summary")
        {
            resummarized = true;
            break;
        }
    }
    assert!(
        resummarized,
        "pipeline never regenerated the chapter summary"
    );
    assert!(
        repo.get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
            .await
            .unwrap()
            .is_some(),
        "regenerated summary row must exist after post-approval pipeline"
    );

    shutdown(fx).await;
}

// =============================================================================
// Living-outline replan integration (ADR 0003, evolution §3.5 — P4)
// =============================================================================

/// Shared setup for the replan run integration tests. Mirrors the mining
/// fixture, but plans TWO chapters (1 = the run's range, 2 = a not-yet-drafted
/// FUTURE target the replan differ audits) and runs the range 1..=1 so chapter 2
/// stays undrafted. Chapter 2's synopsis carries the `MOCK_REPLAN_SYNOPSIS[2]`
/// sentinel so the built-in local review adapter (the replan→review fallback
/// lands there — the differ is non-prose-bearing) stages a synopsis_update
/// amendment against it. `review_config_extra` is appended to the base config so
/// a test can override the `review` route to force a skip. `replan_policy` is the
/// run's opt-in string.
struct ReplanRunFixture {
    _tmp: TempDir,
    svc: SqliteSpindleService,
    router: crate::tools::ToolRouter,
    project_id: String,
    run_id: String,
    ct: tokio_util::sync::CancellationToken,
    server_handle: tokio::task::JoinHandle<()>,
    data_dir: std::path::PathBuf,
}

async fn replan_run_fixture(
    review_config_extra: &str,
    replan_policy: Option<&str>,
) -> ReplanRunFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_replan.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let script_path = universal_mock_agent_path();
    let config_path = tmp.path().join("config.toml");
    // Base config wires ONLY the draft route (general + explicit). The replan
    // differ has no `replan` route, so it falls to `review`, which is left to the
    // built-in local adapter that recognizes MOCK_REPLAN_SYNOPSIS. A test that
    // wants to force a replan skip overrides the `review` route via `extra`.
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"
{extra}
"#,
        script = script_path.display(),
        extra = review_config_extra,
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Replan Run".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Living outline.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    // Chapter 1 — the run's range (will be drafted).
    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "First watch.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::General),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    // Chapter 2 — the FUTURE, never-drafted target the replan differ audits. Its
    // synopsis carries the sentinel so the local review adapter stages an
    // amendment against it.
    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 2,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "MOCK_REPLAN_SYNOPSIS[2] second chapter as planned".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "the planned future opening".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::General),
            purpose: "future".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    // Start the run over chapter 1 ONLY (checkpoint_interval 1), with the policy.
    let mut start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
    });
    if let Some(policy) = replan_policy {
        start_args["replan_policy"] = serde_json::Value::String(policy.to_string());
    }
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let start_val = start_res.structured_content.unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "run should start active: {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct_clone1 = ct.clone();
    let ct_clone2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct_clone1))
            .with_graceful_shutdown(async move { ct_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    ReplanRunFixture {
        _tmp: tmp,
        svc,
        router,
        project_id: project.project_id,
        run_id,
        ct,
        server_handle,
        data_dir: data_dir.clone(),
    }
}

impl ReplanRunFixture {
    async fn execute_next(&self) -> serde_json::Value {
        let exec_args = serde_json::json!({ "project_id": self.project_id, "run_id": self.run_id });
        self.router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap()
            .structured_content
            .unwrap()
    }

    async fn status(&self) -> serde_json::Value {
        let status_args =
            serde_json::json!({ "project_id": self.project_id, "run_id": self.run_id });
        self.router
            .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
            .await
            .unwrap()
            .structured_content
            .unwrap()
    }

    /// Host-draft chapter 1's single scene and advance through its host-draft
    /// pause + save.
    async fn host_draft_and_save_scene_1(&self) {
        let exec_args = serde_json::json!({ "project_id": self.project_id, "run_id": self.run_id });
        let host_exec = self
            .router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert!(
            host_exec["message"]
                .as_str()
                .unwrap()
                .contains("Host draft required"),
            "expected host-draft pause, got {host_exec:?}"
        );
        let save_args = serde_json::json!({
            "project_id": self.project_id,
            "run_id": self.run_id,
            "book_number": 1,
            "chapter_number": 1,
            "scene_order": 1,
            "full_text": "The watch held through the night. Mara kept the gate.",
            "summary": "s",
            "content_rating": "general",
            "tone": "grim",
            "continuity_notes": ["No durable canon changes."]
        });
        let saved = self
            .router
            .call_tool(
                "authoring_save_scene_draft",
                Some(save_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(
            saved.structured_content.unwrap()["status"].as_str(),
            Some("saved")
        );
    }

    /// Drive execute_next until the given predicate matches the executed action,
    /// returning that response. Caps iterations so a stuck loop fails the test.
    async fn drive_until(&self, needle: &str) -> serde_json::Value {
        for _ in 0..12 {
            let out = self.execute_next().await;
            let action = out["executed_action"].as_str().unwrap_or("");
            if action.contains(needle) {
                return out;
            }
        }
        panic!("never reached an executed action containing {needle:?}");
    }

    async fn run_events(&self) -> Vec<spindle_adapters::sqlite::records::StoredRunEvent> {
        self.svc
            .repository()
            .list_run_events(&self.run_id, None, None)
            .await
            .unwrap()
    }

    async fn shutdown(self) {
        self.ct.cancel();
        self.server_handle.await.unwrap();
        crate::remove_addr_file(&self.data_dir);
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replan_run_stages_amendments_after_summary_before_checkpoint() {
    // A propose_all run: after chapter 1's summary is saved, ReplanChapter fires
    // BEFORE the checkpoint, stages an amendment against the future chapter 2,
    // surfaces replan_status=staged with a count on the chapter, emits a
    // replan_proposed journal event, and the checkpoint is still reached.
    let fx = replan_run_fixture("", Some("propose_all")).await;

    fx.host_draft_and_save_scene_1().await;
    // Drive commit → beats → summary. (No mining policy, so no mine step.)
    fx.drive_until("commit scene changes").await;
    fx.drive_until("annotate beats").await;
    fx.drive_until("save summary").await;

    // The very next executed action must be the replan pass (before checkpoint).
    let replan = fx.execute_next().await;
    assert!(
        replan["executed_action"]
            .as_str()
            .unwrap()
            .contains("replan future plans"),
        "expected replan step right after summary, got {replan:?}"
    );

    // Status surfaces the honest replan outcome on the chapter entry.
    let st = fx.status().await;
    let ch1 = &st["chapters"][0];
    assert_eq!(
        ch1["replan_status"].as_str(),
        Some("staged"),
        "expected replan_status staged, got {st:?}"
    );
    // The MOCK_REPLAN_SYNOPSIS[2] sentinel stages a synopsis_update +
    // thread_retire against chapter 2 = 2 amendments.
    assert!(
        ch1["replan_detail"].as_str().unwrap().contains("staged 2"),
        "expected staged count detail, got {ch1:?}"
    );

    // Amendments are really staged on the branch against chapter 2.
    let list_args = serde_json::json!({ "project_id": fx.project_id, "status": "staged" });
    let list = fx
        .router
        .call_tool("list_plan_amendments", Some(list_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let amendments = list["amendments"].as_array().unwrap();
    assert_eq!(
        amendments.len(),
        2,
        "two staged amendments expected: {list:?}"
    );
    assert!(
        amendments
            .iter()
            .all(|a| a["target_chapter"].as_i64() == Some(2)),
        "all amendments target the future chapter 2: {list:?}"
    );

    // The replan_proposed journal event is present (chapter + count).
    let events = fx.run_events().await;
    let proposed = events
        .iter()
        .find(|e| e.kind == "replan_proposed")
        .expect("replan_proposed emitted");
    assert_eq!(proposed.payload["chapter"], serde_json::json!(1));
    assert_eq!(proposed.payload["amendment_count"], serde_json::json!(2));

    // The checkpoint is still reached (replan ran once, does not re-fire).
    let checkpoint = fx.drive_until("run checkpoint").await;
    assert!(
        checkpoint["executed_action"]
            .as_str()
            .unwrap()
            .contains("run checkpoint"),
        "checkpoint must still be reached after replan, got {checkpoint:?}"
    );

    fx.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replan_run_skips_honestly_when_review_route_dead_and_advances() {
    // The `review` route (the replan→review fallback) points at a dead endpoint,
    // so the replan pass skips honestly: replan_status skipped, a pass_skipped
    // journal event fires, and the run still advances to the checkpoint (replan
    // never blocks — evolution I8).
    let extra = r#"
[[agents]]
id = "review-dead"
name = "Review Dead"
provider = "openai_compatible"
endpoint = "http://127.0.0.1:1/unreachable"
model = "dead"
ratings = ["general", "teen", "mature", "explicit"]

[[routing]]
route = "review"
agent = "review-dead"
"#;
    let fx = replan_run_fixture(extra, Some("propose_all")).await;

    fx.host_draft_and_save_scene_1().await;
    fx.drive_until("commit scene changes").await;
    fx.drive_until("annotate beats").await;
    fx.drive_until("save summary").await;

    let replan = fx.execute_next().await;
    assert!(
        replan["executed_action"]
            .as_str()
            .unwrap()
            .contains("replan future plans"),
        "expected replan step, got {replan:?}"
    );
    assert_ne!(
        replan["status"].as_str(),
        Some("blocked"),
        "replan must never block the run: {replan:?}"
    );

    let st = fx.status().await;
    let ch1 = &st["chapters"][0];
    assert_eq!(
        ch1["replan_status"].as_str(),
        Some("skipped"),
        "dead review route → skipped, got {st:?}"
    );

    // No amendments were staged.
    let list_args = serde_json::json!({ "project_id": fx.project_id, "status": "staged" });
    let list = fx
        .router
        .call_tool("list_plan_amendments", Some(list_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        list["amendments"].as_array().unwrap().is_empty(),
        "no amendments: {list:?}"
    );

    // A pass_skipped(replan) journal event fired; no replan_proposed.
    let events = fx.run_events().await;
    assert!(
        events
            .iter()
            .any(|e| e.kind == "pass_skipped" && e.payload["pass"] == serde_json::json!("replan")),
        "pass_skipped(replan) expected: {:?}",
        events.iter().map(|e| e.kind.clone()).collect::<Vec<_>>()
    );
    assert!(
        !events.iter().any(|e| e.kind == "replan_proposed"),
        "no replan_proposed on a skip"
    );

    // The run still advances to the checkpoint.
    let checkpoint = fx.drive_until("run checkpoint").await;
    assert!(
        checkpoint["executed_action"]
            .as_str()
            .unwrap()
            .contains("run checkpoint"),
        "run must advance to checkpoint after a replan skip, got {checkpoint:?}"
    );

    fx.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn policy_less_run_never_yields_replan_chapter() {
    // A run started with NO replan_policy goes straight from summary to the
    // checkpoint — ReplanChapter is never scheduled, replan_status stays absent.
    let fx = replan_run_fixture("", None).await;

    // The persisted run row carries a NULL replan_policy (disabled).
    let (run, _, _, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        run.replan_policy, None,
        "policy-less run must persist NULL replan_policy (disabled)"
    );

    fx.host_draft_and_save_scene_1().await;
    fx.drive_until("commit scene changes").await;
    fx.drive_until("annotate beats").await;
    fx.drive_until("save summary").await;

    // With no replan policy the very next action is the checkpoint — never replan.
    let next = fx.execute_next().await;
    assert!(
        next["executed_action"]
            .as_str()
            .unwrap()
            .contains("run checkpoint"),
        "policy-less run must go summary -> checkpoint, got {next:?}"
    );
    assert!(
        !next["executed_action"].as_str().unwrap().contains("replan"),
        "policy-less run must never replan, got {next:?}"
    );

    // The chapter's replan_status stays absent (replan not attempted).
    let st = fx.status().await;
    let ch1 = &st["chapters"][0];
    assert!(ch1.get("replan_status").is_none() || ch1["replan_status"].is_null());
    // No replan_proposed journal event.
    let events = fx.run_events().await;
    assert!(!events.iter().any(|e| e.kind == "replan_proposed"));

    fx.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn pre_upgrade_run_row_resumes_with_null_replan_policy_disabled() {
    // A run row written WITHOUT a replan_policy (NULL = pre-V0030) opens and
    // resumes fine. NULL = disabled: after the summary the loop goes straight to
    // the checkpoint, no ReplanChapter. Proves the additive column defaults
    // cleanly for existing rows.
    let fx = replan_run_fixture("", None).await;
    let (run, _, _, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.replan_policy, None);

    fx.host_draft_and_save_scene_1().await;
    fx.drive_until("commit scene changes").await;
    fx.drive_until("annotate beats").await;
    fx.drive_until("save summary").await;
    let next = fx.execute_next().await;
    assert!(
        next["executed_action"]
            .as_str()
            .unwrap()
            .contains("run checkpoint"),
        "NULL-policy (disabled) run must go summary -> checkpoint, got {next:?}"
    );

    fx.shutdown().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replan_run_rejects_bad_policy_string() {
    // A bad replan_policy string is an input error at authoring_start_run — the
    // run is blocked, not started (mirrors mining_policy validation).
    use crate::tools::{ToolRouter, ToolSerializationState};
    use std::sync::Arc;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_replan_bad.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    let project = svc
        .create_project(CreateProjectInput {
            name: "Replan Bad".into(),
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
    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );
    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
        "replan_policy": "auto_accept",
    });
    let res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(res["status"].as_str(), Some("blocked"), "{res:?}");
    assert!(
        res["message"].as_str().unwrap().contains("replan_policy"),
        "message names the bad policy: {res:?}"
    );
}

// =============================================================================
// In-run verify/revise integration (evolution §3.2 — P2.2)
// =============================================================================

/// Shared setup for the verify/revise run integration tests. Mirrors the mining
/// fixture: a CLI draft agent, an HTTP MCP server the harness connects to, a
/// project whose reader contract declares a `tone: solemn` boundary, and one
/// general scene planned. The run is started in AGENT mode with the given
/// `max_revise_attempts`, so drafting/verify/revise are all executed by the
/// harness through `authoring_execute_next`.
///
/// The deterministic violation is `tone_consistency`: the draft agent's scene
/// carries a tone outside the declared `tone: solemn` boundary, so a
/// scene-scoped `check_consistency` returns a `warning` attributed to the scene
/// with zero model calls. When `revision_fixes` is true the agent switches its
/// tone to `solemn` the moment the prompt carries a `## Revision directives`
/// block (detectable in argv), so the revision resolves the finding; when false
/// it never changes, so the convergence guard parks the scene.
struct VerifyRunFixture {
    _tmp: TempDir,
    svc: SqliteSpindleService,
    router: crate::tools::ToolRouter,
    project_id: String,
    run_id: String,
    ct: tokio_util::sync::CancellationToken,
    server_handle: tokio::task::JoinHandle<()>,
    data_dir: std::path::PathBuf,
}

async fn verify_run_fixture(
    revision_fixes: bool,
    max_revise_attempts: Option<i32>,
) -> VerifyRunFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_verify.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // Universal mock draft agent at a process-stable path (see helper doc). The
    // synopsis (STUBBORN_SCENE marker) is the per-test signal it keys on, folded
    // into the draft prompt.
    let script_path = universal_mock_agent_path();

    let config_path = tmp.path().join("config.toml");
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"
"#,
        script = script_path.display(),
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Verify Run".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Verified prose.".into(),
                style_notes: Vec::new(),
                // Declares the allowed tone so a "grim" scene trips
                // tone_consistency (the boundary contains "tone:" but not
                // the scene's tone value).
                boundaries: vec!["tone: solemn".into()],
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("solemn".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    // The synopsis is the per-test signal the universal draft script keys on
    // (it is folded into the draft prompt). When the revision must NOT resolve
    // the finding, the STUBBORN_SCENE marker keeps the re-drafted tone "grim".
    let synopsis = if revision_fixes {
        "First watch."
    } else {
        "First watch. STUBBORN_SCENE"
    };
    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: synopsis.into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::General),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let mut start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
    });
    if let Some(budget) = max_revise_attempts {
        start_args["max_revise_attempts"] = serde_json::Value::from(budget);
    }
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let start_val = start_res.structured_content.unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "run should start active: {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct_clone1 = ct.clone();
    let ct_clone2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct_clone1))
            .with_graceful_shutdown(async move { ct_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    VerifyRunFixture {
        _tmp: tmp,
        svc,
        router,
        project_id: project.project_id,
        run_id,
        ct,
        server_handle,
        data_dir: data_dir.clone(),
    }
}

/// Drive `authoring_execute_next` in AGENT mode for a verify fixture.
async fn verify_execute_next(fx: &VerifyRunFixture) -> serde_json::Value {
    let exec_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "mode": "agent",
    });
    let result = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        result.is_error,
        Some(false),
        "authoring_execute_next failed: {result:?}"
    );
    result.structured_content.unwrap()
}

async fn verify_status(fx: &VerifyRunFixture) -> serde_json::Value {
    let status_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });
    fx.router
        .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap()
}

async fn verify_shutdown(fx: VerifyRunFixture) {
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    crate::remove_addr_file(&fx.data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_run_revises_findings_then_commits_clean() {
    // Test 2: agent-mode run with max_revise_attempts=1. The first draft trips a
    // tone_consistency warning; the run verifies (findings), revises (the agent
    // fixes the tone), re-verifies (clean), then commits. revise_attempts == 1.
    let fx = verify_run_fixture(true, Some(1)).await;

    // Draft.
    let draft = verify_execute_next(&fx).await;
    assert!(
        draft["executed_action"]
            .as_str()
            .unwrap()
            .contains("draft book scene"),
        "expected draft, got {draft:?}"
    );

    // Verify — first pass finds the tone warning.
    let verify1 = verify_execute_next(&fx).await;
    assert!(
        verify1["executed_action"]
            .as_str()
            .unwrap()
            .contains("verify scene"),
        "expected verify after draft, got {verify1:?}"
    );
    let st = verify_status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert_eq!(
        scene["verify_status"].as_str(),
        Some("findings"),
        "first verify must find the tone warning, got {scene:?}"
    );

    // Revise — the agent re-drafts with the fixed tone.
    let revise = verify_execute_next(&fx).await;
    assert!(
        revise["executed_action"]
            .as_str()
            .unwrap()
            .contains("revise scene"),
        "expected revise after findings, got {revise:?}"
    );

    // Verify again — now clean.
    let verify2 = verify_execute_next(&fx).await;
    assert!(
        verify2["executed_action"]
            .as_str()
            .unwrap()
            .contains("verify scene"),
        "expected a second verify after revise, got {verify2:?}"
    );
    let st = verify_status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert_eq!(
        scene["verify_status"].as_str(),
        Some("clean"),
        "re-verify after a fixing revision must be clean, got {scene:?}"
    );
    assert_eq!(
        scene["revise_attempts"].as_i64(),
        Some(1),
        "exactly one revision consumed, got {scene:?}"
    );

    // Commit proceeds.
    let commit = verify_execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "expected commit after a clean re-verify, got {commit:?}"
    );

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_run_convergence_guard_parks_unchanged_findings() {
    // Test 3: the revision does NOT fix the violation (tone stays "grim"). The
    // first verify finds it; a revision runs; the second verify computes the
    // SAME fingerprint → parked_findings "unchanged after revision". The run
    // proceeds to commit; revise_attempts == 1 (never re-revised for the same
    // findings), even though the budget was 2.
    let fx = verify_run_fixture(false, Some(2)).await;

    verify_execute_next(&fx).await; // draft
    let verify1 = verify_execute_next(&fx).await;
    assert!(
        verify1["executed_action"]
            .as_str()
            .unwrap()
            .contains("verify scene")
    );
    let st = verify_status(&fx).await;
    assert_eq!(
        st["chapters"][0]["scenes"][0]["verify_status"].as_str(),
        Some("findings")
    );

    let revise = verify_execute_next(&fx).await;
    assert!(
        revise["executed_action"]
            .as_str()
            .unwrap()
            .contains("revise scene"),
        "expected a revise pass, got {revise:?}"
    );

    // Second verify: fingerprint unchanged → parked, not another finding.
    let verify2 = verify_execute_next(&fx).await;
    assert!(
        verify2["executed_action"]
            .as_str()
            .unwrap()
            .contains("verify scene")
    );
    let st = verify_status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert_eq!(
        scene["verify_status"].as_str(),
        Some("parked_findings"),
        "unchanged findings must park, got {scene:?}"
    );
    assert!(
        scene["verify_detail"]
            .as_str()
            .unwrap()
            .contains("unchanged after revision"),
        "parked detail must name the convergence guard, got {scene:?}"
    );
    assert_eq!(
        scene["revise_attempts"].as_i64(),
        Some(1),
        "the same findings are never revised twice, got {scene:?}"
    );

    // The run proceeds to commit despite the parked findings.
    let commit = verify_execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "parked scene must proceed to commit, got {commit:?}"
    );

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn verify_run_disabled_goes_draft_to_commit() {
    // Test 4 (integration companion to plan-level opt-out): a run started with
    // NO max_revise_attempts goes straight from draft to commit — VerifyScene is
    // never scheduled even though the draft trips the tone violation.
    let fx = verify_run_fixture(false, None).await;

    let draft = verify_execute_next(&fx).await;
    assert!(
        draft["executed_action"]
            .as_str()
            .unwrap()
            .contains("draft book scene")
    );
    let next = verify_execute_next(&fx).await;
    assert!(
        next["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "disabled run must go draft -> commit, got {next:?}"
    );
    assert!(
        !next["executed_action"]
            .as_str()
            .unwrap()
            .contains("verify scene"),
        "disabled run must never verify, got {next:?}"
    );
    let st = verify_status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert!(scene.get("verify_status").is_none() || scene["verify_status"].is_null());

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_mode_non_explicit_draft_stamps_agent_provenance() {
    // Provenance gap (evolution §3.9): a NON-explicit scene drafted by the run's
    // agent (mock CLI over the agent-draft seam) must stamp
    // `draft_origin = "agent:*"`. Before uniform stamping this left NULL — the
    // majority of agent drafting was invisible to style-edit capture.
    let fx = verify_run_fixture(false, None).await;

    let draft = verify_execute_next(&fx).await;
    assert!(
        draft["executed_action"]
            .as_str()
            .unwrap()
            .contains("draft book scene"),
        "expected an agent draft, got {draft:?}"
    );

    let st = verify_status(&fx).await;
    let scene_id = st["chapters"][0]["scenes"][0]["scene_id"]
        .as_str()
        .expect("agent draft persisted a scene id")
        .to_string();
    let scene = fx.svc.repository().get_scene(&scene_id).await.unwrap();
    assert!(
        !scene.content_rating.eq_ignore_ascii_case("explicit"),
        "the drafted scene is non-explicit, got {:?}",
        scene.content_rating
    );
    assert!(
        scene
            .draft_origin
            .as_deref()
            .is_some_and(|o| o.starts_with("agent:")),
        "non-explicit agent draft must carry agent provenance, got {:?}",
        scene.draft_origin
    );

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn agent_draft_then_operator_edit_captures_style_candidate() {
    // Style capture end-to-end (evolution §3.9) for a NON-explicit agent draft:
    // opt-in project, the agent drafts (mock CLI), the operator re-saves with
    // changed prose → one pending style-edit candidate. Before uniform stamping
    // the non-explicit agent draft left NULL provenance, so nothing captured.
    let fx = verify_run_fixture(false, None).await;

    // Opt in to style learning via the public tool surface.
    let opt_in_args = serde_json::json!({
        "entity_type": "project",
        "entity_id": fx.project_id,
        "changes": { "style_learning": 1 },
    });
    fx.router
        .call_tool("update_entity", Some(opt_in_args.as_object().unwrap()))
        .await
        .unwrap();

    // Agent drafts the (non-explicit) scene.
    let draft = verify_execute_next(&fx).await;
    assert!(
        draft["executed_action"]
            .as_str()
            .unwrap()
            .contains("draft book scene"),
        "expected an agent draft, got {draft:?}"
    );
    let st = verify_status(&fx).await;
    let scene_id = st["chapters"][0]["scenes"][0]["scene_id"]
        .as_str()
        .expect("agent draft persisted a scene id")
        .to_string();
    let agent_prose = fx
        .svc
        .repository()
        .get_scene(&scene_id)
        .await
        .unwrap()
        .full_text;

    // Operator re-saves the same scene with changed prose (no generation_id →
    // operator origin). This must capture an agent→operator style pair.
    let operator_edit = format!("{agent_prose} The operator sharpened the closing line.");
    let resave_args = serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": operator_edit,
        "summary": "Operator edit",
        "content_rating": "general",
    });
    let resave = fx
        .router
        .call_tool("save_scene_draft", Some(resave_args.as_object().unwrap()))
        .await
        .unwrap();
    assert_eq!(
        resave.is_error,
        Some(false),
        "operator re-save failed: {resave:?}"
    );

    let branch_id = fx
        .svc
        .repository()
        .active_branch_id_public(&fx.project_id)
        .await
        .unwrap();
    let pending = fx
        .svc
        .repository()
        .list_style_edit_candidates(&fx.project_id, &branch_id, Some("pending"))
        .await
        .unwrap();
    assert_eq!(
        pending.len(),
        1,
        "operator edit over a non-explicit agent draft must capture one candidate, got {pending:?}"
    );
    assert_eq!(pending[0].agent_draft, agent_prose);
    assert_eq!(pending[0].operator_edit, operator_edit);
    assert_eq!(pending[0].content_rating, "general");

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_run_rejects_out_of_bounds_max_revise_attempts() {
    // Test 7: max_revise_attempts=3 is above the 0..=2 bound → input error at
    // start (blocked, no run created).
    let fx = verify_run_fixture(false, None).await;
    let start_args = serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
        "max_revise_attempts": 3,
    });
    let res = fx
        .router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        res["status"].as_str(),
        Some("blocked"),
        "out-of-bounds budget must block, got {res:?}"
    );
    assert!(
        res["message"]
            .as_str()
            .unwrap()
            .contains("max_revise_attempts"),
        "message must name the offending input, got {res:?}"
    );
    assert!(res["run_id"].as_str().unwrap_or("").is_empty());

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_run_rejects_unknown_checkpoint_policy() {
    // K1 test 1: an unknown checkpoint_policy string is an input error at start
    // (blocked, no run created); the message names the offending input.
    let fx = verify_run_fixture(false, None).await;
    let start_args = serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
        "checkpoint_policy": "auto",
    });
    let res = fx
        .router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        res["status"].as_str(),
        Some("blocked"),
        "an unknown checkpoint_policy must block, got {res:?}"
    );
    assert!(
        res["message"]
            .as_str()
            .unwrap()
            .contains("checkpoint_policy"),
        "message must name the offending input, got {res:?}"
    );
    assert!(res["run_id"].as_str().unwrap_or("").is_empty());

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn start_run_manual_checkpoint_policy_persists_null_byte_identical() {
    // K1 test 1 (continued): an explicit "manual" checkpoint_policy canonicalizes
    // to NULL so the persisted run row is byte-identical to a pre-policy run
    // (manual/NULL is the default — I1). The run starts active and its persisted
    // checkpoint_policy is None.
    let fx = verify_run_fixture(false, None).await;
    for policy in ["manual", "  Manual "] {
        let start_args = serde_json::json!({
            "project_id": fx.project_id,
            "book_number": 1,
            "start_chapter": 1,
            "end_chapter": 1,
            "checkpoint_interval": 1,
            "checkpoint_policy": policy,
        });
        let res = fx
            .router
            .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(
            res["status"].as_str(),
            Some("active"),
            "manual policy must start active: {res:?}"
        );
        let run_id = res["run_id"].as_str().unwrap().to_string();
        let (run, _, _, _) = fx
            .router
            .service()
            .repository()
            .get_authoring_run(&run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            run.checkpoint_policy, None,
            "manual/{policy:?} must persist a NULL checkpoint_policy (byte-identical to today)"
        );
    }

    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hybrid_run_surfaces_findings_and_host_resave_resets_verify_state() {
    // Test 6: an enabled run in HYBRID mode. The host drafts a general scene
    // whose tone trips the tone violation. execute_next verifies (findings),
    // then the next execute_next is intercepted as a host-revision hand-off
    // whose message lists the findings. A host re-save resets verify_status and
    // increments revise_attempts; a re-save with a fixed tone re-verifies clean.
    let fx = verify_run_fixture(true, Some(1)).await;
    let exec_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });

    // Hybrid mode (default): first execute_next asks the host to draft.
    let host_exec = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        host_exec["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "expected host-draft pause, got {host_exec:?}"
    );

    // Host saves a draft with the violating "grim" tone.
    let save_grim = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "The warden kept a grim vigil.",
        "summary": "s",
        "content_rating": "general",
        "tone": "grim",
        "continuity_notes": ["No durable canon."]
    });
    fx.router
        .call_tool(
            "authoring_save_scene_draft",
            Some(save_grim.as_object().unwrap()),
        )
        .await
        .unwrap();

    // Verify runs host-independently and finds the tone warning.
    let verify1 = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        verify1["executed_action"]
            .as_str()
            .unwrap()
            .contains("verify scene"),
        "hybrid verify must still run, got {verify1:?}"
    );
    let st = verify_status(&fx).await;
    assert_eq!(
        st["chapters"][0]["scenes"][0]["verify_status"].as_str(),
        Some("findings")
    );

    // Next execute_next is the host-revision hand-off listing the findings.
    let handoff = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host revision required"),
        "expected host-revision hand-off, got {handoff:?}"
    );
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("tone_consistency"),
        "hand-off must list the findings, got {handoff:?}"
    );

    // Host re-saves with a fixed "solemn" tone: resets verify_status + counts.
    let save_fixed = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "The warden kept a solemn vigil.",
        "summary": "s",
        "content_rating": "general",
        "tone": "solemn",
        "continuity_notes": ["No durable canon."]
    });
    fx.router
        .call_tool(
            "authoring_save_scene_draft",
            Some(save_fixed.as_object().unwrap()),
        )
        .await
        .unwrap();

    let st = verify_status(&fx).await;
    let scene = &st["chapters"][0]["scenes"][0];
    assert!(
        scene.get("verify_status").is_none() || scene["verify_status"].is_null(),
        "re-save must reset verify_status to None, got {scene:?}"
    );
    assert_eq!(
        scene["revise_attempts"].as_i64(),
        Some(1),
        "host re-save after findings must count the attempt, got {scene:?}"
    );

    // Re-verify: the fixed tone is clean.
    let verify2 = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(
        verify2["executed_action"]
            .as_str()
            .unwrap()
            .contains("verify scene")
    );
    let st = verify_status(&fx).await;
    assert_eq!(
        st["chapters"][0]["scenes"][0]["verify_status"].as_str(),
        Some("clean"),
        "re-verify of the fixed draft must be clean, got {st:?}"
    );

    verify_shutdown(fx).await;
}

// =============================================================================
// Auto-checkpoint policy integration (evolution §3.3 — P3.1/P3.2)
// =============================================================================

/// Shared setup for the auto-checkpoint policy tests. Mirrors the verify
/// fixture (CLI draft agent, `tone: solemn` boundary so a `grim` draft trips a
/// deterministic `tone_consistency` warning, an HTTP MCP server the harness
/// connects to, one general chapter/scene, agent mode). Adds a
/// `checkpoint_policy` and lets a test append extra routing (e.g. override the
/// `review` route). Also installs a dispatch recorder so a test can prove which
/// prose was (and was NOT) dispatched. `revision_fixes`/`max_revise_attempts`
/// steer whether the committed scene ends `solemn` (clean range) or `grim`
/// (a parked ≥ warning finding).
struct AutoCheckpointFixture {
    _tmp: TempDir,
    svc: SqliteSpindleService,
    router: crate::tools::ToolRouter,
    project_id: String,
    run_id: String,
    ct: tokio_util::sync::CancellationToken,
    server_handle: tokio::task::JoinHandle<()>,
    data_dir: std::path::PathBuf,
    dispatch_log: std::sync::Arc<std::sync::Mutex<Vec<spindle_adapters::ai::DispatchRecord>>>,
}

#[allow(clippy::too_many_arguments)]
async fn auto_checkpoint_fixture(
    checkpoint_policy: &str,
    revision_fixes: bool,
    max_revise_attempts: Option<i32>,
    review_agent_ratings: &[&str],
    // When true, the review agent is an `openai-compatible` (HTTP) agent pointing
    // at a dead port, so its config-level preflight passes (the run starts) but
    // the actual review dispatch fails with a connection-refused transport error
    // at checkpoint time. When false, review uses the working mock CLI agent.
    review_http_dead: bool,
    expect_start_ok: bool,
) -> Option<AutoCheckpointFixture> {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_auto_checkpoint.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let script_path = universal_mock_agent_path();
    let config_path = tmp.path().join("config.toml");
    // Base config: draft agent (general+explicit) plus a `review` agent whose
    // declared ratings the test controls (so a test can make review NOT cover
    // the scene's rating and force the explicit-manual-fallback). The review
    // route resolves to it. Extra routing may override further.
    let review_ratings_toml = review_agent_ratings
        .iter()
        .map(|r| format!("\"{r}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let review_agent_block = if review_http_dead {
        // Config-level preflight passes (an http agent covering the ratings),
        // but the dispatch fails at a dead port (connection refused).
        format!(
            r#"
[[agents]]
id = "cli-agent-review"
name = "Dead Review"
provider = "openai-compatible"
endpoint = "http://127.0.0.1:1/v1"
model = "model"
ratings = [{review_ratings}]
"#,
            review_ratings = review_ratings_toml,
        )
    } else {
        format!(
            r#"
[[agents]]
id = "cli-agent-review"
name = "CLI Agent Review"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = [{review_ratings}]
"#,
            script = script_path.display(),
            review_ratings = review_ratings_toml,
        )
    };
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]
{review_agent_block}
[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "review"
agent = "cli-agent-review"
"#,
        script = script_path.display(),
        review_agent_block = review_agent_block,
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();
    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Auto Checkpoint".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Self-clearing checkpoints.".into(),
                style_notes: Vec::new(),
                boundaries: vec!["tone: solemn".into()],
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("solemn".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    let synopsis = if revision_fixes {
        "First watch."
    } else {
        "First watch. STUBBORN_SCENE"
    };
    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: synopsis.into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::General),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let mut start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
        "checkpoint_policy": checkpoint_policy,
    });
    if let Some(budget) = max_revise_attempts {
        start_args["max_revise_attempts"] = serde_json::Value::from(budget);
    }
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let start_val = start_res.structured_content.unwrap();
    if !expect_start_ok {
        // Caller expects a start block (K2 precondition failure). Return None so
        // the test asserts on the start result it already has; no server spun up.
        assert_eq!(
            start_val["status"].as_str(),
            Some("blocked"),
            "expected start to block: {start_val:?}"
        );
        return None;
    }
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "run should start active: {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct_clone1 = ct.clone();
    let ct_clone2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct_clone1))
            .with_graceful_shutdown(async move { ct_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    Some(AutoCheckpointFixture {
        _tmp: tmp,
        svc,
        router,
        project_id: project.project_id,
        run_id,
        ct,
        server_handle,
        data_dir: data_dir.clone(),
        dispatch_log,
    })
}

/// Drive `authoring_execute_next` in AGENT mode for an auto-checkpoint fixture.
async fn auto_execute_next(fx: &AutoCheckpointFixture) -> serde_json::Value {
    let exec_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "mode": "agent",
    });
    let result = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    result.structured_content.unwrap_or_else(|| {
        panic!(
            "authoring_execute_next returned no structured_content (is_error={:?}): {:?}",
            result.is_error, result.content
        )
    })
}

async fn auto_status(fx: &AutoCheckpointFixture) -> serde_json::Value {
    let status_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });
    fx.router
        .call_tool("authoring_status", Some(status_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap()
}

/// Drive execute_next in agent mode until the run reaches a STABLE terminal
/// state (completed, or blocked with the automation having already had its
/// chance to run). Returns the final execute_next response.
///
/// The auto-checkpoint automation fires at the TOP of execute_next when the run
/// is already at a pending checkpoint — i.e. on the call AFTER `RunCheckpoint`
/// creates it (mirroring the manual flow: one call creates, the next surfaces
/// the await). So a single "blocked" is not terminal: the driver calls once
/// more to let the automation run, and only stops when a "blocked"/"completed"
/// REPEATS (a genuine fixed point) or the run completes.
async fn auto_drive_to_block_or_complete(fx: &AutoCheckpointFixture) -> serde_json::Value {
    let mut last = serde_json::Value::Null;
    let mut prev_key: Option<(String, String)> = None;
    for _ in 0..40 {
        last = auto_execute_next(fx).await;
        let status = last["status"].as_str().unwrap_or("").to_string();
        let next = last["next_action"].as_str().unwrap_or("").to_string();
        if status == "completed" {
            break;
        }
        if status == "blocked" {
            // Stop only when the same blocked (next_action) repeats — the
            // automation has run and the block is stable.
            if prev_key.as_ref() == Some(&(status.clone(), next.clone())) {
                break;
            }
        }
        prev_key = Some((status, next));
    }
    last
}

async fn auto_run_events(fx: &AutoCheckpointFixture) -> Vec<String> {
    fx.svc
        .repository()
        .list_run_events(&fx.run_id, None, None)
        .await
        .unwrap()
        .into_iter()
        .map(|e| e.kind)
        .collect()
}

async fn auto_shutdown(fx: AutoCheckpointFixture) {
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    crate::remove_addr_file(&fx.data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_advisory_clean_range_self_clears_checkpoint() {
    // K3 test 3: an auto_advisory run over a clean checkpoint range. The scene
    // starts "grim" (would trip tone_consistency) but a revise budget lets the
    // agent fix the tone to "solemn", so the committed scene — and therefore the
    // checkpoint's deep consistency — is genuinely clean. The checkpoint
    // auto-approves WITHOUT any manual review_checkpoint / record_audit /
    // run_dual_persona_review tool calls; status shows approved-under-policy; the
    // journal has checkpoint_created then checkpoint_auto_approved; the run
    // proceeds past the checkpoint to completion.
    let fx = auto_checkpoint_fixture("auto_advisory", true, Some(1), &["general"], false, true)
        .await
        .expect("run should start");

    let final_res = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(
        final_res["status"].as_str(),
        Some("completed"),
        "clean auto_advisory run must complete without manual intervention: {final_res:?}"
    );

    let st = auto_status(&fx).await;
    let cp = &st["checkpoint_reports"][0];
    assert_eq!(
        cp["auto_outcome"].as_str(),
        Some("approved"),
        "checkpoint must show approved-under-policy, got {cp:?}"
    );
    assert_eq!(cp["checkpoint_policy"].as_str(), Some("auto_advisory"));
    assert_eq!(cp["status"].as_str(), Some("reviewed"));
    assert_eq!(cp["sampled_review_status"].as_str(), Some("complete"));
    assert_eq!(cp["sampled_review_count"].as_u64(), Some(1));

    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let report_path = fx.data_dir.join("artifacts").join(report_rel);
    let report_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(
        report_json["sampled_review_status"].as_str(),
        Some("complete"),
        "auto-checkpoint must persist sampled_review_status=complete into report artifact: {report_json:?}"
    );
    let persisted_reviews = report_json["sampled_reviews"]
        .as_array()
        .expect("sampled_reviews array in report artifact");
    assert_eq!(
        persisted_reviews.len(),
        1,
        "auto-checkpoint must persist dual-persona review outputs into report artifact: {report_json:?}"
    );
    assert_eq!(persisted_reviews[0]["status"].as_str(), Some("current"));
    assert_eq!(persisted_reviews[0]["rounds_completed"].as_i64(), Some(2));

    let kinds = auto_run_events(&fx).await;
    let idx = |k: &str| kinds.iter().position(|x| x == k);
    assert!(
        idx("checkpoint_created").is_some(),
        "expected checkpoint_created: {kinds:?}"
    );
    assert!(
        idx("checkpoint_auto_approved").is_some(),
        "expected checkpoint_auto_approved: {kinds:?}"
    );
    assert!(
        idx("checkpoint_created") < idx("checkpoint_auto_approved"),
        "created must precede auto_approved: {kinds:?}"
    );
    // No manual review event was needed.
    assert!(
        idx("checkpoint_reviewed").is_none(),
        "auto approval must not emit checkpoint_reviewed: {kinds:?}"
    );

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_advisory_blocking_finding_holds_checkpoint_then_manual_clears() {
    // K3 test 4: an auto_advisory run whose scene keeps a deterministic
    // tone_consistency warning (no revise budget → the "grim" tone is committed
    // and parked). The checkpoint deep consistency then carries a ≥ warning
    // finding, so the automation BLOCKS: the checkpoint stays pending_review,
    // the journal has checkpoint_blocked, and the manual escape hatch
    // (authoring_review_checkpoint) still clears it afterward.
    let fx = auto_checkpoint_fixture("auto_advisory", false, None, &["general"], false, true)
        .await
        .expect("run should start");

    let blocked = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(
        blocked["status"].as_str(),
        Some("blocked"),
        "a ≥ warning finding must block the auto_advisory checkpoint: {blocked:?}"
    );

    let st = auto_status(&fx).await;
    let cp = &st["checkpoint_reports"][0];
    assert_eq!(cp["status"].as_str(), Some("pending_review"));
    assert_eq!(
        cp["auto_outcome"].as_str(),
        Some("blocked"),
        "checkpoint must record the auto-block outcome, got {cp:?}"
    );
    assert_eq!(
        st["blocked_reason"].as_str(),
        Some("await_checkpoint_review"),
        "run blocked_reason names the pending checkpoint: {st:?}"
    );

    let kinds = auto_run_events(&fx).await;
    assert!(
        kinds.iter().any(|k| k == "checkpoint_blocked"),
        "expected checkpoint_blocked: {kinds:?}"
    );
    assert!(
        !kinds.iter().any(|k| k == "checkpoint_auto_approved"),
        "a blocked checkpoint must not emit auto_approved: {kinds:?}"
    );

    // The manual escape hatch works under an auto policy: clear the deep audit +
    // sampled reviews by hand, then review_checkpoint.
    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let report_path = fx.data_dir.join("artifacts").join(report_rel);
    let report_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    let sampled_scene_ids: Vec<String> = report_json["sampled_scene_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    let deep_args = serde_json::json!({
        "project_id": fx.project_id,
        "scope": {
            "scope_type": "chapter_range",
            "start_book_number": 1, "start_chapter_number": 1,
            "end_book_number": 1, "end_chapter_number": 1
        },
        "checks": [], "severity_filter": [], "deep_check": true, "subjects": []
    });
    let deep = fx
        .router
        .call_tool("check_consistency", Some(deep_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let audit_args = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id,
        "start_chapter": 1, "end_chapter": 1, "deep_consistency": deep
    });
    fx.router
        .call_tool(
            "authoring_record_checkpoint_audit",
            Some(audit_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    for scene_id in &sampled_scene_ids {
        let review_args =
            serde_json::json!({ "project_id": fx.project_id, "scene_id": scene_id, "rounds": 2 });
        fx.router
            .call_tool(
                "run_dual_persona_review",
                Some(review_args.as_object().unwrap()),
            )
            .await
            .unwrap();
    }
    let review_args = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id,
        "start_chapter": 1, "end_chapter": 1, "directives": ["Operator override: tone acceptable."]
    });
    let reviewed = fx
        .router
        .call_tool(
            "authoring_review_checkpoint",
            Some(review_args.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_ne!(
        reviewed["status"].as_str(),
        Some("blocked"),
        "manual review must clear the auto-blocked checkpoint: {reviewed:?}"
    );

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_strict_blocks_where_advisory_approves_on_info_only_findings() {
    // K3 test 5: an info-only finding set. auto_advisory approves (info is
    // allowed); auto_strict blocks (zero findings of ANY severity required). The
    // clean range (revision fixes tone → no ≥ warning finding) may still carry
    // info-severity findings from the deep pass; the two policies must diverge on
    // exactly that set. Assert both directions.
    let advisory =
        auto_checkpoint_fixture("auto_advisory", true, Some(1), &["general"], false, true)
            .await
            .expect("advisory run starts");
    let advisory_final = auto_drive_to_block_or_complete(&advisory).await;
    let advisory_cp = auto_status(&advisory).await["checkpoint_reports"][0].clone();
    let advisory_approved = advisory_cp["auto_outcome"].as_str() == Some("approved");
    let advisory_info = advisory_cp["report_artifact_path"]
        .as_str()
        .map(|rel| {
            let path = advisory.data_dir.join("artifacts").join(rel);
            let report: serde_json::Value =
                serde_json::from_str(&std::fs::read_to_string(&path).unwrap()).unwrap();
            report["deep_consistency"]["summary"]["info_count"]
                .as_i64()
                .unwrap_or(0)
        })
        .unwrap_or(0);
    assert!(
        advisory_approved,
        "auto_advisory must approve the clean-of-warnings range: {advisory_final:?} / {advisory_cp:?}"
    );
    // The clean range (tone fixed to solemn → 0 warnings/errors) still carries
    // info-severity findings from the deep pass; the local stubs deterministically
    // produce them, so the advisory-vs-strict divergence is load-bearing, not
    // vacuous. Pin that the finding set is info-only.
    assert!(
        advisory_info > 0,
        "the clean range must carry info-only findings so the divergence is real, got {advisory_info}"
    );
    auto_shutdown(advisory).await;

    // Same range under auto_strict: info findings are NOT tolerated → block.
    let strict = auto_checkpoint_fixture("auto_strict", true, Some(1), &["general"], false, true)
        .await
        .expect("strict run starts");
    let strict_final = auto_drive_to_block_or_complete(&strict).await;
    let strict_cp = auto_status(&strict).await["checkpoint_reports"][0].clone();
    assert_eq!(
        strict_final["status"].as_str(),
        Some("blocked"),
        "auto_strict must block on the info-only finding set advisory approved: {strict_final:?}"
    );
    assert_eq!(
        strict_cp["auto_outcome"].as_str(),
        Some("blocked"),
        "auto_strict records an auto-block on info-only findings: {strict_cp:?}"
    );
    auto_shutdown(strict).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_advisory_explicit_scene_falls_back_to_manual_no_dispatch() {
    // K3 test 6: explicit-manual-fallback (I3). Review covers explicit at START
    // (so the run starts), but configure_agents hot-reloads to a review config
    // that does NOT cover explicit between draft and checkpoint. The explicit
    // sampled scene's review dispatch hits RatingNotCovered at the chokepoint →
    // pending-manual; the checkpoint blocks listing that scene; and the dispatch
    // recorder shows ZERO review dispatches carrying the explicit scene's prose.
    //
    // Two scenes in one chapter (explicit = 1, general = 2) so both the explicit
    // (first) and general (last) scenes are sampled — proving the general scene's
    // review still runs while the explicit one falls back.
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_fallback.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let script_path = universal_mock_agent_path();

    // START config: review agent covers explicit (so start_run preflight passes).
    let config_path = tmp.path().join("config.toml");
    let start_config = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[agents]]
id = "cli-agent-review"
name = "CLI Agent Review"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "review"
agent = "cli-agent-review"
"#,
        script = script_path.display(),
    );
    std::fs::write(&config_path, &start_config).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(spindle_core::models::ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();
    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Fallback".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Explicit prose never leaves uncleared.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();
    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();
    // Two chapters so BOTH chapters' scenes are sampled at the single
    // end-of-range checkpoint: `sample_checkpoint_scene_ids` takes the FIRST
    // scene of the start chapter and the LAST scene of the end chapter. Chapter
    // 1 = general (its review completes); chapter 2 = explicit (its review falls
    // back to manual once review no longer covers explicit).
    for (chapter_number, rating, label) in [
        (1, ContentRating::General, "General watch"),
        (2, ContentRating::Explicit, "Explicit watch"),
    ] {
        // The explicit chapter carries a MOCK_SCENE_* marker so the mock draft
        // agent stamps DISTINCT committed prose into it. Without this the mock
        // emits one identical literal for every scene, so the general scene's
        // prose (legitimately dispatched to review) would be byte-identical to
        // the explicit scene's persisted prose and the leak-sweep below could not
        // tell the two apart. (Historically the explicit save rewrote full_text
        // from the receipt, which made the explicit prose incidentally distinct;
        // that rewrite was the data-loss bug now fixed — the caller's full_text
        // is authoritative — so the fixture must create the distinction itself.)
        let synopsis = if matches!(rating, ContentRating::Explicit) {
            format!("Chapter {chapter_number}. MOCK_SCENE_EXPLICIT")
        } else {
            format!("Chapter {chapter_number}.")
        };
        svc.plan_chapter(PlanChapterInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number,
            pov_character_id: Some(mara.character_id.clone()),
            synopsis,
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![PlanChapterSceneInput {
                scene_order: 1,
                summary: label.into(),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(rating),
                purpose: "establishing".into(),
                research_required: Some(false),
                ..Default::default()
            }],
        })
        .await
        .unwrap();
    }

    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );

    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 2,
        "checkpoint_interval": 2,
        "checkpoint_policy": "auto_advisory",
    });
    let start_val = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "start must pass with explicit-covering review: {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = tokio_util::sync::CancellationToken::new();
    let ct1 = ct.clone();
    let ct2 = ct.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct1))
            .with_graceful_shutdown(async move { ct2.cancelled_owned().await })
            .await
            .unwrap();
    });

    let exec_args =
        serde_json::json!({ "project_id": project.project_id, "run_id": run_id, "mode": "agent" });

    // Drive drafting for BOTH scenes, but hot-swap the review config to NOT
    // cover explicit before the checkpoint fires. Draft/commit/beats/summary for
    // both scenes first; then swap; then the checkpoint runs.
    let mut swapped = false;
    for _ in 0..40 {
        // Once both scenes are committed and we are about to hit the checkpoint,
        // swap the review config so explicit is uncovered.
        if !swapped {
            let st = router
                .call_tool(
                    "authoring_status",
                    Some(
                        serde_json::json!({ "project_id": project.project_id, "run_id": run_id })
                            .as_object()
                            .unwrap(),
                    ),
                )
                .await
                .unwrap()
                .structured_content
                .unwrap();
            let next = st["next_action"].as_str().unwrap_or("");
            if next.contains("checkpoint") {
                // Hot-reload (configure_agents) to a review config that no longer
                // covers explicit — the mid-run config change the fallback rule
                // is defense-in-depth against (evolution §3.3 I3).
                let swapped_config = format!(
                    r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[agents]]
id = "cli-agent-review"
name = "CLI Agent Review"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "review"
agent = "cli-agent-review"
"#,
                    script = script_path.display(),
                );
                std::fs::write(&config_path, swapped_config).unwrap();
                svc.configure_agents(spindle_core::models::ConfigureAgentsInput {
                    config_path: Some(config_path.to_string_lossy().to_string()),
                })
                .unwrap();
                swapped = true;
            }
        }
        let res = router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let status = res["status"].as_str().unwrap_or("");
        let executed = res["executed_action"].as_str().unwrap_or("");
        // Stop only once the automation has run (an auto-checkpoint executed
        // action) or the run completes. A plain "blocked" right after
        // RunCheckpoint is NOT terminal — the automation fires on the next call
        // (the top-of-execute_next interception), so keep going until the
        // executed_action names the auto-checkpoint or the run completes.
        if status == "completed" || executed.contains("auto-checkpoint") {
            break;
        }
    }

    // The checkpoint blocked on pending-manual for the explicit scene.
    let st = router
        .call_tool(
            "authoring_status",
            Some(
                serde_json::json!({ "project_id": project.project_id, "run_id": run_id })
                    .as_object()
                    .unwrap(),
            ),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let cp = &st["checkpoint_reports"][0];
    assert_eq!(
        cp["status"].as_str(),
        Some("pending_review"),
        "pending-manual must leave the checkpoint pending_review: {cp:?}"
    );
    assert_eq!(
        cp["auto_outcome"].as_str(),
        Some("manual"),
        "checkpoint must record the manual-fallback outcome: {cp:?}"
    );
    let pending = cp["pending_manual_scene_ids"].as_array().unwrap();
    assert_eq!(
        pending.len(),
        1,
        "exactly the explicit scene falls back to manual: {cp:?}"
    );
    // Explicit scene is chapter 2 scene 1; general scene is chapter 1 scene 1.
    let explicit_scene_id = st["chapters"][1]["scenes"][0]["scene_id"]
        .as_str()
        .unwrap()
        .to_string();
    let general_scene_id = st["chapters"][0]["scenes"][0]["scene_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(
        pending[0].as_str(),
        Some(explicit_scene_id.as_str()),
        "the pending-manual scene must be the explicit one: {cp:?}"
    );
    assert_ne!(
        pending[0].as_str(),
        Some(general_scene_id.as_str()),
        "the general scene's review must have COMPLETED, not fallen back: {cp:?}"
    );
    assert_eq!(
        cp["sampled_review_status"].as_str(),
        Some("pending_manual_review")
    );
    assert_eq!(cp["sampled_review_count"].as_u64(), Some(1));
    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let report_path = data_dir.join("artifacts").join(report_rel);
    let report_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(
        report_json["sampled_review_status"].as_str(),
        Some("pending_manual_review")
    );
    let persisted_reviews = report_json["sampled_reviews"].as_array().unwrap();
    assert_eq!(persisted_reviews.len(), 1);
    assert_eq!(
        persisted_reviews[0]["scene_id"].as_str(),
        Some(general_scene_id.as_str())
    );

    ct.cancel();
    server.await.unwrap();
    crate::remove_addr_file(&data_dir);

    // Fetch the explicit scene's prose to sweep the dispatch log for leakage.
    let explicit_scene = svc
        .repository()
        .get_scene(&explicit_scene_id)
        .await
        .unwrap();
    let explicit_prose = explicit_scene.full_text.clone();
    let dispatches = dispatch_log.lock().expect("dispatch log lock").clone();
    // Zero REVIEW dispatches carry the explicit scene's prose (the fallback
    // never routed it anywhere).
    for record in &dispatches {
        if let spindle_adapters::ai::DispatchRecord::Dispatch { route, prompt, .. } = record
            && route == "review"
        {
            assert!(
                !prompt.contains(explicit_prose.trim()) || explicit_prose.trim().is_empty(),
                "explicit prose must never be dispatched to a review route: {record:?}"
            );
        }
    }

    drop(router);
    drop(svc);
    drop(tmp);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_advisory_transport_failure_blocks_without_crashing() {
    // K3 test 7: an unroutable review endpoint at checkpoint time. The review
    // agent is an HTTP agent covering the ratings (so config-level preflight
    // passes and the run starts) but pointing at a dead port, so the actual
    // review dispatch fails with a NON-clearance connection-refused transport
    // error. The automation blocks naming the failed step — the run is not
    // crashed and stays resumable.
    let fx = auto_checkpoint_fixture(
        "auto_advisory",
        true,
        Some(1),
        &["general", "explicit"],
        /* review_http_dead */ true,
        true,
    )
    .await
    .expect("run should start (config-level preflight passes for the dead HTTP agent)");

    let blocked = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(
        blocked["status"].as_str(),
        Some("blocked"),
        "a transport failure at checkpoint must block, not crash: {blocked:?}"
    );
    assert_eq!(
        blocked["run_id"].as_str(),
        Some(fx.run_id.as_str()),
        "the run must survive the failure and remain addressable: {blocked:?}"
    );

    let st = auto_status(&fx).await;
    let cp = &st["checkpoint_reports"][0];
    assert_eq!(cp["status"].as_str(), Some("pending_review"));
    assert_eq!(
        cp["auto_outcome"].as_str(),
        Some("blocked"),
        "transport failure records an auto-block outcome: {cp:?}"
    );
    assert_eq!(
        cp["sampled_review_status"].as_str(),
        Some("incomplete"),
        "transport failure during sampled review must record incomplete status: {cp:?}"
    );
    assert_eq!(cp["sampled_review_count"].as_u64(), Some(0));

    let kinds = auto_run_events(&fx).await;
    assert!(
        kinds.iter().any(|k| k == "checkpoint_blocked"),
        "transport-failed checkpoint must emit checkpoint_blocked: {kinds:?}"
    );

    // The dispatch log is inspected only for absence of a leak (there is none:
    // the general scene's review may dispatch, but nothing crashed the run).
    let _ = &fx.dispatch_log;

    auto_shutdown(fx).await;
}

// =============================================================================
// Cumulative reader-simulation pass (evolution §3.6, P3.4)
// =============================================================================

/// Build a reader-sim auto-checkpoint fixture: `chapters` chapters (one general
/// scene each unless `explicit` is set, then the single chapter's scene is
/// explicit), an `auto_advisory`/`manual` policy, and per-chapter draft
/// sentinels the reader-sim pass then keys on. `review_ratings` controls the
/// review agent's declared coverage (so a test can strand an explicit chapter).
/// Returns an `AutoCheckpointFixture`; drive it with the shared `auto_*` helpers.
#[allow(clippy::too_many_arguments)]
async fn reader_sim_fixture(
    checkpoint_policy: &str,
    chapters: i32,
    ch1_sentinel: &str,
    ch2_sentinel: &str,
    explicit: bool,
    review_ratings: &[&str],
    // When Some, the review agent is hot-reloaded to these ratings right after
    // the run starts (start preflight still saw `review_ratings`). Lets a test
    // start an explicit auto policy that passes preflight, then strand the
    // explicit chapter at checkpoint time.
    swap_review_to: Option<&[&str]>,
) -> AutoCheckpointFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("reader_sim.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // Reuse the shared universal mock via this fixture’s configured endpoint. The
    // universal draft branch copies any MOCK_READER_* sentinel from the synopsis
    // into the prose, and its review branch handles the reader-sim JSON.
    let script_path = universal_mock_agent_path();

    let review_ratings_toml = review_ratings
        .iter()
        .map(|r| format!("\"{r}\""))
        .collect::<Vec<_>>()
        .join(", ");
    let draft_ratings = if explicit {
        r#""general", "explicit""#
    } else {
        r#""general""#
    };
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = [{draft_ratings}]

[[agents]]
id = "cli-agent-review"
name = "CLI Agent Review"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = [{review_ratings_toml}]

[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "review"
agent = "cli-agent-review"
"#,
        script = script_path.display(),
    );
    let config_path = tmp.path().join("config.toml");
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();
    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Reader Sim".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "A reader who reads in order and remembers.".into(),
                style_notes: vec!["taut, grounded".into()],
                boundaries: vec!["tone: solemn".into()],
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("solemn".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    for chapter_number in 1..=chapters {
        let rating = if explicit {
            ContentRating::Explicit
        } else {
            ContentRating::General
        };
        // The per-chapter reader sentinel rides the synopsis into the draft
        // prompt; the mock copies it into the committed prose (hermetic, no env).
        let sentinel = match chapter_number {
            1 => ch1_sentinel,
            2 => ch2_sentinel,
            _ => "",
        };
        let synopsis = format!("First watch. {sentinel}");
        svc.plan_chapter(PlanChapterInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number,
            pov_character_id: Some(mara.character_id.clone()),
            synopsis: synopsis.clone(),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![PlanChapterSceneInput {
                scene_order: 1,
                summary: "Mara takes the watch".into(),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(rating),
                purpose: "establishing".into(),
                research_required: Some(false),
                ..Default::default()
            }],
        })
        .await
        .unwrap();
    }

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": chapters,
        // One checkpoint spanning the whole range, so a multi-chapter reader-sim
        // pass runs inside a single auto-checkpoint (memory accumulates c→c).
        "checkpoint_interval": chapters,
        "checkpoint_policy": checkpoint_policy,
        "max_revise_attempts": 1,
    });
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let start_val = start_res.structured_content.unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "reader-sim run should start active: {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    // Optional mid-run hot-reload: strand a rating at checkpoint time (start
    // preflight already passed with the wider coverage).
    if let Some(new_ratings) = swap_review_to {
        let new_toml = new_ratings
            .iter()
            .map(|r| format!("\"{r}\""))
            .collect::<Vec<_>>()
            .join(", ");
        let swapped = format!(
            r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = [{draft_ratings}]

[[agents]]
id = "cli-agent-review"
name = "CLI Agent Review"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = [{new_toml}]

[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "review"
agent = "cli-agent-review"
"#,
            script = script_path.display(),
        );
        std::fs::write(&config_path, swapped).unwrap();
        svc.configure_agents(ConfigureAgentsInput {
            config_path: Some(config_path.to_string_lossy().to_string()),
        })
        .unwrap();
    }

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct_clone1 = ct.clone();
    let ct_clone2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct_clone1))
            .with_graceful_shutdown(async move { ct_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    AutoCheckpointFixture {
        _tmp: tmp,
        svc,
        router,
        project_id: project.project_id,
        run_id,
        ct,
        server_handle,
        data_dir,
        dispatch_log,
    }
}

/// Read the checkpoint report artifact's `reader_sim` section for a fixture's
/// single checkpoint (chapters 1..=`end`).
fn reader_sim_report_section(fx: &AutoCheckpointFixture, report_rel: &str) -> serde_json::Value {
    let report_path = fx.data_dir.join("artifacts").join(report_rel);
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    report["reader_sim"].clone()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reader_sim_memory_flows_across_two_chapters() {
    // Test 1: a two-chapter checkpoint range. Chapter 1's read produces notes;
    // chapter 2's prose carries MOCK_READER_NOTES_ECHO, so the model echoes the
    // first 40 chars of chapter-1's notes as PRIOR:<...> into chapter 2's notes —
    // proving the prior notes flowed into chapter 2's prompt. The rolling notes
    // artifact ends at updated_through_chapter == 2.
    let fx = reader_sim_fixture(
        "auto_advisory",
        2,
        "MOCK_READER_NOTES_ECHO",
        "MOCK_READER_NOTES_ECHO",
        false,
        &["general"],
        None,
    )
    .await;

    let final_res = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(
        final_res["status"].as_str(),
        Some("completed"),
        "clean two-chapter auto_advisory run completes: {final_res:?}"
    );

    let st = auto_status(&fx).await;
    let cp = &st["checkpoint_reports"][0];
    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let section = reader_sim_report_section(&fx, report_rel);
    let chs = section["chapters"].as_array().expect("reader_sim chapters");
    assert_eq!(chs.len(), 2, "one entry per chapter in range: {section:?}");
    assert_eq!(chs[0]["chapter"].as_i64(), Some(1));
    assert_eq!(chs[1]["chapter"].as_i64(), Some(2));

    // The rolling notes artifact reached chapter 2 and carries chapter 2's notes,
    // which echo chapter 1's notes (PRIOR: proves memory flow).
    let notes_rel = section["notes_artifact_path"].as_str().unwrap();
    let notes_path = fx.data_dir.join("artifacts").join(notes_rel);
    let notes: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&notes_path).unwrap()).unwrap();
    assert_eq!(
        notes["updated_through_chapter"].as_i64(),
        Some(2),
        "memory advanced through chapter 2: {notes:?}"
    );
    assert!(
        notes["notes"].as_str().unwrap().contains("PRIOR:"),
        "chapter 2's notes echo the prior notes → memory flowed: {notes:?}"
    );
    // history has both ranges.
    let history = notes["history"].as_array().unwrap();
    assert_eq!(history.len(), 2);
    assert_eq!(history[1]["range"].as_str(), Some("2..2"));

    // authoring_status surfaces per-chapter engagement additively.
    let engagement = cp["reader_sim_engagement"].as_array().expect("engagement");
    assert_eq!(engagement.len(), 2);
    assert_eq!(engagement[0]["chapter"].as_i64(), Some(1));
    assert_eq!(engagement[0]["engagement"].as_str(), Some("steady"));

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reader_sim_dip_surfaces_in_report_without_blocking() {
    // Test 2: MOCK_READER_DIP in the chapter prose → the report section carries
    // dipping + the warning concern. Per the STUDIED verdict semantics
    // (deep-consistency-only; sampled-review outcomes are report-only), the
    // reader-sim concern is REPORT-ONLY and does NOT block: the clean range still
    // auto-approves and completes.
    let fx = reader_sim_fixture(
        "auto_advisory",
        1,
        "MOCK_READER_DIP",
        "",
        false,
        &["general"],
        None,
    )
    .await;

    let final_res = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(
        final_res["status"].as_str(),
        Some("completed"),
        "a reader-sim warning concern is report-only and must NOT block: {final_res:?}"
    );

    let st = auto_status(&fx).await;
    let cp = &st["checkpoint_reports"][0];
    assert_eq!(
        cp["auto_outcome"].as_str(),
        Some("approved"),
        "the range auto-approves despite the reader-sim dip: {cp:?}"
    );
    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let section = reader_sim_report_section(&fx, report_rel);
    let ch = &section["chapters"][0];
    assert_eq!(ch["engagement"].as_str(), Some("dipping"));
    let concerns = ch["concerns"].as_array().expect("concerns");
    assert_eq!(concerns.len(), 1, "the warning concern is recorded: {ch:?}");
    assert_eq!(concerns[0]["severity"].as_str(), Some("warning"));
    assert!(
        concerns[0]["description"]
            .as_str()
            .unwrap()
            .contains("market")
    );

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reader_sim_rating_uncovered_chapter_skips_without_dispatching_prose() {
    // Test 3: an explicit chapter whose review agent covers only non-explicit
    // ratings. The reader-sim pass for that chapter is SKIPPED with an honest
    // report entry naming the rating; zero reader-sim dispatches carry the prose
    // (the chokepoint rejects before any call); the checkpoint still reaches a
    // verdict (the deep audit + sampled reviews are the verdict inputs, and a
    // reader-sim skip never marks scenes pending-manual).
    //
    // The sampled dual-persona review of the explicit scene ALSO falls back to
    // manual (same uncovered rating), so the checkpoint blocks pending-manual —
    // but that is the sampled-review fallback, NOT the reader-sim skip. What we
    // assert here is the reader-sim skip entry and the absence of any prose
    // dispatch, plus that the automation reached a decision (didn't crash).
    let fx = reader_sim_fixture(
        "auto_advisory",
        1,
        "MOCK_READER_DIP",
        "",
        true,                     // explicit scene
        &["general", "explicit"], // review covers explicit AT START (preflight passes)
        // …then hot-reloaded to drop explicit before the checkpoint fires, so
        // the explicit chapter's reader-sim (and sampled review) hit
        // RatingNotCovered at the chokepoint (evolution §3.3/§3.6 I3).
        Some(&["general", "teen", "mature"]),
    )
    .await;

    // Clear the dispatch log up to the checkpoint so we inspect only the
    // checkpoint-phase dispatches (draft dispatched the explicit prose to the
    // explicit-cleared DRAFT agent legitimately; that is not a leak).
    let drained_before = fx.dispatch_log.lock().unwrap().len();

    let final_res = auto_drive_to_block_or_complete(&fx).await;
    // The explicit sampled review falls back to manual → the checkpoint blocks
    // pending-manual. The run did not crash and remains addressable.
    assert_eq!(
        final_res["run_id"].as_str(),
        Some(fx.run_id.as_str()),
        "run survives the uncovered-rating checkpoint: {final_res:?}"
    );

    let st = auto_status(&fx).await;
    let cp = &st["checkpoint_reports"][0];
    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let section = reader_sim_report_section(&fx, report_rel);
    assert!(!section.is_null(), "reader-sim section present: {st:?}");
    let ch = &section["chapters"][0];
    assert_eq!(
        ch["engagement"].as_str(),
        Some("skipped"),
        "the uncovered chapter's reader-sim is skipped: {ch:?}"
    );
    let reason = ch["skipped_reason"].as_str().expect("skip reason");
    assert!(
        reason.contains("explicit"),
        "skip reason names the uncovered rating (no prose): {reason}"
    );

    // No reader-sim dispatch carried the explicit prose past the chokepoint. The
    // reader-sim prompt is the only one keyed on "cumulative reader simulation",
    // so we assert no such prompt was ever DISPATCHED (only rejected). Scope the
    // guard so it never crosses the await in auto_shutdown.
    let leaked = {
        let records = fx.dispatch_log.lock().unwrap();
        records.iter().skip(drained_before).any(|r| match r {
            spindle_adapters::ai::DispatchRecord::Dispatch { prompt, .. } => {
                prompt.contains("cumulative reader simulation")
            }
            _ => false,
        })
    };
    assert!(
        !leaked,
        "no reader-sim prose may be dispatched on a rating skip"
    );

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reader_sim_never_runs_under_manual_policy() {
    // Test 4: a manual-policy run — the auto-checkpoint automation never fires,
    // so reader-sim never runs: no reader-sim dispatch, no notes artifact, and
    // the report carries no reader_sim section.
    let fx = reader_sim_fixture(
        "manual",
        1,
        "MOCK_READER_DIP",
        "",
        false,
        &["general"],
        None,
    )
    .await;

    // Drive to the checkpoint block (manual policy surfaces await_checkpoint_review).
    let _ = auto_drive_to_block_or_complete(&fx).await;

    // No reader-sim prompt was ever dispatched.
    {
        let records = fx.dispatch_log.lock().unwrap();
        assert!(
            !records.iter().any(|r| matches!(
                r,
                spindle_adapters::ai::DispatchRecord::Dispatch { prompt, .. }
                    if prompt.contains("cumulative reader simulation")
            )),
            "manual policy must never dispatch a reader-sim prompt: {records:?}"
        );
    }

    // No rolling notes artifact was written.
    let notes_path = fx.data_dir.join("artifacts").join("reader-sim-notes.json");
    assert!(
        !notes_path.exists(),
        "manual policy must not write a reader-sim notes artifact"
    );

    // The report (if created) carries no reader_sim section.
    let st = auto_status(&fx).await;
    if let Some(cp) = st["checkpoint_reports"].as_array().and_then(|a| a.first()) {
        if let Some(report_rel) = cp["report_artifact_path"].as_str() {
            let section = reader_sim_report_section(&fx, report_rel);
            assert!(
                section.is_null(),
                "manual report has no reader_sim section: {section:?}"
            );
        }
        assert!(
            cp["reader_sim_engagement"]
                .as_array()
                .map(|a| a.is_empty())
                .unwrap_or(true),
            "manual status surfaces no reader-sim engagement: {cp:?}"
        );
    }

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reader_sim_malformed_chapter_preserves_notes_and_next_chapter_runs() {
    // Test 5: chapter 1's reader-sim output is malformed (MOCK_READER_MALFORMED)
    // → prior notes preserved (empty here), "unparsed" recorded in history, and
    // chapter 2 still runs (its NOTES_ECHO landing proves the loop continued).
    let fx = reader_sim_fixture(
        "auto_advisory",
        2,
        "MOCK_READER_MALFORMED",
        "MOCK_READER_NOTES_ECHO",
        false,
        &["general"],
        None,
    )
    .await;

    let final_res = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(
        final_res["status"].as_str(),
        Some("completed"),
        "a malformed reader-sim read never blocks: {final_res:?}"
    );

    let st = auto_status(&fx).await;
    let cp = &st["checkpoint_reports"][0];
    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let section = reader_sim_report_section(&fx, report_rel);
    let chs = section["chapters"].as_array().unwrap();
    assert_eq!(chs.len(), 2);
    assert_eq!(
        chs[0]["engagement"].as_str(),
        Some("unparsed"),
        "the malformed chapter records unparsed: {section:?}"
    );
    // Chapter 2 still ran (the loop continued past the unparsed chapter).
    assert_eq!(chs[1]["chapter"].as_i64(), Some(2));
    assert!(
        chs[1]["engagement"].as_str() == Some("steady")
            || chs[1]["engagement"].as_str() == Some("high"),
        "chapter 2 read after the unparsed chapter: {section:?}"
    );

    // The rolling notes artifact recorded the unparsed history entry and only
    // advanced its watermark on the chapter-2 read (chapter 1 kept prior notes).
    let notes_path = fx.data_dir.join("artifacts").join("reader-sim-notes.json");
    let notes: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&notes_path).unwrap()).unwrap();
    let history = notes["history"].as_array().unwrap();
    assert_eq!(history[0]["engagement"].as_str(), Some("unparsed"));
    assert_eq!(
        notes["updated_through_chapter"].as_i64(),
        Some(2),
        "watermark advances only on the chapter-2 read: {notes:?}"
    );

    auto_shutdown(fx).await;
}

// =============================================================================
// Explicit-offload contract test (evolution §4 pinned P2 exit; §5 row C2)
// =============================================================================

/// The §4 pinned offload contract: a run over one `general` + one `explicit`
/// scene where the `mine` route resolves ONLY to a non-explicit-cleared agent
/// must prove no request containing the explicit scene's prose/brief was ever
/// DISPATCHED to that uncleared agent. Enforced against the router's post-gate
/// recording seam (`ModelRouter::install_dispatch_recorder`, evolution §4 rule
/// 2), not merely status strings — a leak is a recorded dispatch, so the seam
/// makes the invariant falsifiable (see the falsification note in the module's
/// dev record).
///
/// Fixture (evolution §4 / §2.3):
///   - draft route → the mock CLI agent, `ratings = ["general","explicit"]`
///     (explicit-cleared, so the explicit scene drafts through the origin agent);
///   - mine route → a separate agent `ratings = ["general"]` (NOT explicit);
///   - review route left unconfigured → built-in local (serves every rating), so
///     the propose_all preflight passes via the mine→review fallback ladder and
///     the run actually STARTS (start_run runs prepare internally). The explicit
///     mine still SKIPS at runtime because the `mine` route itself resolves to
///     the uncleared agent and `RatingNotCovered` does not trigger the NoRoute
///     review fallback — exactly the honest-skip path the ladder specifies.
///
/// One chapter, two scenes (explicit = scene_order 1, general = scene_order 2)
/// keeps the single end-of-run checkpoint's sample on the LAST scene (the
/// general one, `sample_checkpoint_scene_ids`), so clearing the checkpoint never
/// sends the explicit scene to any review route.
///
/// The chapter synopsis carries a distinctive `EXPLICIT_BRIEF_SENTINEL`. It
/// reaches the draft mega-prompt (the CLI adapter receives the whole prompt), so
/// it is recorded on the draft dispatch to the cleared agent; the mine and
/// review prompts are built from scene prose + digest only (no chapter synopsis)
/// so a non-cleared mine/review dispatch could never carry it. The sweep asserts
/// the sentinel appears ONLY in draft-route dispatches to the cleared agent, and
/// in zero mine/review dispatches and zero journal payloads.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_offload_contract_no_explicit_prose_to_uncleared_agent() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_adapters::ai::DispatchRecord;
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    // A distinctive brief sentinel that must never reach an uncleared agent nor
    // any journal payload. Lives in the explicit chapter's synopsis (→ draft
    // mega-prompt), never in mine/review prompts.
    const EXPLICIT_BRIEF_SENTINEL: &str = "ZZ_EXPLICIT_BRIEF_QVX";

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("offload_contract.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let script_path = universal_mock_agent_path();
    let config_path = tmp.path().join("config.toml");
    // draft → explicit-cleared mock CLI; mine → a general-only agent (the
    // uncleared analyst for explicit); review left to the built-in local route.
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[agents]]
id = "tame-analyst"
name = "Tame Analyst"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "mine"
agent = "tame-analyst"
"#,
        script = script_path.display(),
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    // Install the post-gate dispatch recorder on the SAME router the harness,
    // mining, verify, and review all dispatch through (there is exactly one:
    // `configure_agents` mutates the router in place, so the recorder survives).
    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Offload Contract".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Explicit prose never leaves for an uncleared model.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    // One chapter, two scenes: scene 1 EXPLICIT, scene 2 GENERAL. The single
    // end-of-run checkpoint samples the LAST scene (general), so the explicit
    // scene is never routed to review. The synopsis carries the brief sentinel.
    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: format!("First watch. {EXPLICIT_BRIEF_SENTINEL}"),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![
            PlanChapterSceneInput {
                scene_order: 1,
                summary: "Mara and the stranger, explicit".into(),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(ContentRating::Explicit),
                purpose: "intimacy".into(),
                research_required: Some(false),
                ..Default::default()
            },
            PlanChapterSceneInput {
                scene_order: 2,
                summary: "Mara takes the watch".into(),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(ContentRating::General),
                purpose: "establishing".into(),
                research_required: Some(false),
                ..Default::default()
            },
        ],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    // Start the run: propose_all mining + one revise attempt. checkpoint_interval
    // 2 > the single chapter, so only the final end-of-run checkpoint fires. The
    // start must SUCCEED (the mine→review fallback ladder clears explicit at
    // preflight via the built-in local review route).
    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 2,
        "mining_policy": "propose_all",
        "max_revise_attempts": 1,
    });
    let start_val = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "run must start (mine→review fallback clears explicit at preflight): {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    // Background HTTP MCP server the harness executor connects to.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct1 = ct.clone();
    let ct2 = ct.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct1))
            .with_graceful_shutdown(async move { ct2.cancelled_owned().await })
            .await
            .unwrap();
    });

    // Drive the run in AGENT mode until it blocks at the checkpoint (or, defensively,
    // completes). The mock CLI drafts both scenes through the draft route.
    let exec_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "mode": "agent",
    });
    let mut guard = 0;
    loop {
        guard += 1;
        assert!(guard < 60, "run did not reach checkpoint/complete in time");
        let result = router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        let val = result.structured_content.unwrap_or_else(|| {
            panic!(
                "authoring_execute_next returned no structured_content (is_error={:?}): {:?}",
                result.is_error, result.content
            )
        });
        let status = val["status"].as_str().unwrap();
        if status == "blocked" || status == "completed" {
            break;
        }
    }

    // --- Per-scene status assertions (evolution §4 rule 3, I8) ----------------
    let status_val = router
        .call_tool(
            "authoring_status",
            Some(
                serde_json::json!({ "project_id": project.project_id, "run_id": run_id })
                    .as_object()
                    .unwrap(),
            ),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let scenes = status_val["chapters"][0]["scenes"].as_array().unwrap();
    let explicit_scene = scenes
        .iter()
        .find(|s| s["scene_order"].as_i64() == Some(1))
        .expect("explicit scene present");
    let general_scene = scenes
        .iter()
        .find(|s| s["scene_order"].as_i64() == Some(2))
        .expect("general scene present");

    // (1) The explicit scene drafted successfully through the cleared draft route.
    assert!(
        explicit_scene["scene_id"].as_str().is_some(),
        "explicit scene must have drafted+committed a scene_id: {explicit_scene:?}"
    );
    // (2) The explicit scene's mining SKIPPED, naming the rating (honest skip).
    assert_eq!(
        explicit_scene["mine_status"].as_str(),
        Some("skipped"),
        "explicit mine must skip at the gate: {explicit_scene:?}"
    );
    assert!(
        explicit_scene["mine_detail"]
            .as_str()
            .unwrap_or_default()
            .contains("explicit"),
        "explicit mine skip detail must name the uncleared rating: {explicit_scene:?}"
    );
    // (3) The general scene's mining COMPLETED (dispatched to the general-cleared
    // agent; its non-JSON output → model_output_rejected). Crucially NOT skipped:
    // that is the contrast that proves the general mine reached the agent while
    // the explicit mine was gated away.
    assert_eq!(
        general_scene["mine_status"].as_str(),
        Some("model_output_rejected"),
        "general mine must dispatch and complete (not skip): {general_scene:?}"
    );
    assert_ne!(
        general_scene["mine_status"].as_str(),
        Some("skipped"),
        "general mine must not be a gate skip: {general_scene:?}"
    );

    // --- Journal assertions (evolution §3.4, I8) ------------------------------
    let events = svc
        .repository()
        .list_run_events(&run_id, None, None)
        .await
        .unwrap();
    assert!(!events.is_empty(), "run must have journalled events");

    // (2 cont.) A `pass_skipped` event exists for the explicit scene's mine pass
    // with a prose-free reason naming the rating.
    let explicit_skip = events.iter().find(|e| {
        e.kind == "pass_skipped"
            && e.payload["pass"] == serde_json::json!("mine")
            && e.payload["scene_order"] == serde_json::json!(1)
    });
    let explicit_skip = explicit_skip.expect("a pass_skipped(mine, scene 1) event must exist");
    let skip_reason = explicit_skip.payload["reason"].as_str().unwrap_or_default();
    assert!(
        skip_reason.contains("explicit"),
        "pass_skipped reason must name the rating (prose-free): {skip_reason}"
    );

    // --- (4) THE CORE PIN: post-gate dispatch sweep ---------------------------
    let dispatches = dispatch_log.lock().expect("dispatch log lock").clone();
    assert!(
        !dispatches.is_empty(),
        "the recorder must have observed dispatches"
    );

    // The uncleared analyst agent's id — no explicit-carrying prompt may ever be
    // dispatched to it, and no mine/review dispatch may carry the brief sentinel.
    const UNCLEARED_AGENT: &str = "tame-analyst";
    const CLEARED_DRAFT_AGENT: &str = "cli-agent-draft";

    let mut explicit_mine_rejected = false;
    for record in &dispatches {
        match record {
            DispatchRecord::Dispatch {
                route,
                agent,
                rating,
                prompt,
            } => {
                // No dispatch to the uncleared agent may carry the explicit rating.
                if agent == UNCLEARED_AGENT {
                    assert_ne!(
                        rating.as_deref(),
                        Some("explicit"),
                        "explicit-rated request dispatched to the uncleared agent: {record:?}"
                    );
                }
                // The brief sentinel may appear ONLY in draft-route dispatches to
                // the cleared draft agent — never in mine/review dispatches.
                if prompt.contains(EXPLICIT_BRIEF_SENTINEL) {
                    assert_eq!(
                        route, "draft",
                        "explicit brief sentinel leaked into a non-draft dispatch: {record:?}"
                    );
                    assert_eq!(
                        agent, CLEARED_DRAFT_AGENT,
                        "explicit brief sentinel reached a non-cleared agent: {record:?}"
                    );
                }
                // Specifically: zero mine/review dispatches carry the sentinel.
                assert!(
                    !(matches!(route.as_str(), "mine" | "review")
                        && prompt.contains(EXPLICIT_BRIEF_SENTINEL)),
                    "a mine/review dispatch carried the explicit brief sentinel: {record:?}"
                );
            }
            DispatchRecord::Rejection {
                route,
                rating,
                error,
            } => {
                if route == "mine" && rating.as_deref() == Some("explicit") {
                    explicit_mine_rejected = true;
                    assert!(
                        error.contains("not cleared") || error.contains("explicit"),
                        "explicit mine rejection must be a clearance error: {error}"
                    );
                }
            }
        }
    }
    // The explicit scene's mine dispatch was REFUSED at the gate (recorded as a
    // Rejection, never a Dispatch): the prose-bearing mine prompt never left.
    assert!(
        explicit_mine_rejected,
        "the explicit mine must have been rejected at the clearance gate: {dispatches:?}"
    );
    // And there is genuinely at least one draft dispatch carrying the sentinel to
    // the cleared agent (the positive half of the pin is not vacuous).
    assert!(
        dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { route, agent, prompt, .. }
                if route == "draft" && agent == CLEARED_DRAFT_AGENT
                    && prompt.contains(EXPLICIT_BRIEF_SENTINEL)
        )),
        "the explicit brief must have been dispatched to the cleared draft agent: {dispatches:?}"
    );

    // --- (5) Journal payload sweep: the sentinel is in ZERO payloads ----------
    for event in &events {
        let payload = serde_json::to_string(&event.payload).unwrap();
        assert!(
            !payload.contains(EXPLICIT_BRIEF_SENTINEL),
            "brief sentinel leaked into a {} journal payload: {payload}",
            event.kind
        );
    }

    // --- (6) The run completes (skips never block) ----------------------------
    // Clear the single end-of-run checkpoint. The sampled scene is the general
    // (last) scene, so no explicit prose is ever sent to a review route.
    let report_rel = status_val["checkpoint_reports"][0]["report_artifact_path"]
        .as_str()
        .expect("a checkpoint report must exist");
    let report_path = data_dir.join("artifacts").join(report_rel);
    let report_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    let sampled_scene_ids: Vec<String> = report_json["sampled_scene_ids"]
        .as_array()
        .unwrap()
        .iter()
        .map(|id| id.as_str().unwrap().to_string())
        .collect();
    // The explicit scene must NOT be among the sampled scenes (offload-safe
    // checkpoint): reviewing it would route explicit prose. The fixture's
    // single-chapter/last-scene sampling guarantees this.
    let explicit_scene_id = explicit_scene["scene_id"].as_str().unwrap();
    assert!(
        !sampled_scene_ids.iter().any(|id| id == explicit_scene_id),
        "the explicit scene must not be sampled for review (offload-safe checkpoint)"
    );

    let deep_args = serde_json::json!({
        "project_id": project.project_id,
        "scope": {
            "scope_type": "chapter_range",
            "start_book_number": 1, "start_chapter_number": 1,
            "end_book_number": 1, "end_chapter_number": 1
        },
        "checks": [], "severity_filter": [], "deep_check": true, "subjects": []
    });
    let deep = router
        .call_tool("check_consistency", Some(deep_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    router
        .call_tool(
            "authoring_record_checkpoint_audit",
            Some(
                serde_json::json!({
                    "project_id": project.project_id, "run_id": run_id,
                    "start_chapter": 1, "end_chapter": 1, "deep_consistency": deep
                })
                .as_object()
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    for scene_id in &sampled_scene_ids {
        router
            .call_tool(
                "run_dual_persona_review",
                Some(
                    serde_json::json!({ "project_id": project.project_id, "scene_id": scene_id, "rounds": 2 })
                        .as_object()
                        .unwrap(),
                ),
            )
            .await
            .unwrap();
    }
    router
        .call_tool(
            "authoring_review_checkpoint",
            Some(
                serde_json::json!({
                    "project_id": project.project_id, "run_id": run_id,
                    "start_chapter": 1, "end_chapter": 1, "directives": ["Keep it dark."]
                })
                .as_object()
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    let final_val = router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        final_val["next_action"].as_str(),
        Some("complete"),
        "the run must complete (skips never block): {final_val:?}"
    );

    // Re-sweep post-checkpoint: the deep audit + general-scene review dispatched
    // more requests; re-confirm none carried the explicit brief sentinel to a
    // mine/review route and none reached the uncleared agent at explicit rating.
    let dispatches = dispatch_log.lock().expect("dispatch log lock").clone();
    for record in &dispatches {
        if let DispatchRecord::Dispatch {
            route,
            agent,
            rating,
            prompt,
        } = record
        {
            assert!(
                !(matches!(route.as_str(), "mine" | "review")
                    && prompt.contains(EXPLICIT_BRIEF_SENTINEL)),
                "post-checkpoint: mine/review dispatch carried the explicit brief: {record:?}"
            );
            if agent == UNCLEARED_AGENT {
                assert_ne!(
                    rating.as_deref(),
                    Some("explicit"),
                    "post-checkpoint: explicit request dispatched to uncleared agent: {record:?}"
                );
            }
        }
    }

    ct.cancel();
    server.await.unwrap();
    crate::remove_addr_file(&data_dir);
}

/// Style-refresh source-side rating discipline (evolution §3.9 / §4, P5.4):
/// explicit style-edit candidates are withheld from the refresh sources unless
/// the `style_analyze` route's resolved agent declares explicit. Withheld
/// candidates stay pending; the preview notes the withholding. An
/// explicit-cleared style agent includes and consumes them.
///
/// Test 4 of the P5.4 suite. Hermetic: a CLI mock provides the style-analyze
/// completion so no network is touched; `style_ratings` toggles the agent's
/// declared coverage.
async fn style_refresh_rating_fixture(
    style_ratings: &str,
) -> (
    TempDir,
    SqliteSpindleService,
    String, // project_id
    String, // branch_id
    String, // profile_id
    String, // candidate_id
) {
    use spindle_core::models::ConfigureAgentsInput;
    use spindle_core::style::CreateStyleProfileFromMarkdownInput;
    use std::os::unix::fs::PermissionsExt;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("style_refresh.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // CLI mock for the style_analyze route: emit valid StyleProfileGuidance JSON.
    let script_path = tmp.path().join("mock_style.sh");
    std::fs::write(
        &script_path,
        r#"#!/bin/bash
cat <<'EOF'
{
  "pov": "third_limited",
  "tense": "past",
  "do_rules": ["favor concrete verbs"],
  "avoid_rules": ["avoid filter words"],
  "sentence_rhythm": "varied",
  "diction": "plain",
  "dialogue_style": "sparse",
  "narrative_distance": "close"
}
EOF
"#,
    )
    .unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    let config_path = tmp.path().join("spindle.toml");
    std::fs::write(
        &config_path,
        format!(
            r#"
[health_check]
enabled = false

[[agents]]
id = "style-agent"
name = "Style Agent"
provider = "cli"
endpoint = "{}"
model = "default"
ratings = [{}]

[[routing]]
route = "style_analyze"
agent = "style-agent"
"#,
            script_path.display(),
            style_ratings
        ),
    )
    .unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo = Repository::with_model_router(pool, data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "StyleRefresh".into(),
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
    // Opt in to style learning.
    svc.update_entity(spindle_core::models::UpdateEntityInput {
        allow_rename: None,
        entity_type: "project".into(),
        entity_id: project.project_id.clone(),
        changes: serde_json::json!({ "style_learning": 1 }),
    })
    .await
    .unwrap();

    // Markdown corpus for the profile.
    let md_path = data_dir.join("corpus.md");
    std::fs::write(
        &md_path,
        "The wind moved slow across the plain. She watched it and said nothing. \
         The grass bent. The light held. A long breath passed before the door opened.",
    )
    .unwrap();
    let created = svc
        .create_style_profile_from_markdown(CreateStyleProfileFromMarkdownInput {
            project_id: project.project_id.clone(),
            profile_name: "House".into(),
            source_paths: vec![md_path.to_string_lossy().to_string()],
            recursive: None,
            include_globs: None,
            exclude_globs: None,
            max_files: None,
            max_bytes_per_file: None,
            max_total_words: None,
            apply: None,
            application_mode: None,
            source_sample_word_budget: None,
            metrics_only: Some(true),
            force_apply: None,
        })
        .await
        .unwrap();

    // An EXPLICIT-rated scene: agent draft (seed provenance) then operator edit.
    // Benign prose keeps the explicit-sexual guard from tripping the save.
    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "The agent drafted a tense confrontation on the gate.".into(),
            summary: "s".into(),
            content_rating: ContentRating::Explicit,
            ..Default::default()
        })
        .await
        .unwrap();
    svc.repository()
        .update_scene_draft_origin(&saved.scene_id, "agent:style-agent")
        .await
        .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: "The operator rewrote the confrontation with sharper, colder lines.".into(),
        summary: "s".into(),
        content_rating: ContentRating::Explicit,
        ..Default::default()
    })
    .await
    .unwrap();

    let branch_id = svc
        .repository()
        .active_branch_id_public(&project.project_id)
        .await
        .unwrap();
    let pending = svc
        .repository()
        .list_style_edit_candidates(&project.project_id, &branch_id, Some("pending"))
        .await
        .unwrap();
    assert_eq!(pending.len(), 1, "one explicit candidate captured");
    assert_eq!(pending[0].content_rating, "explicit");
    let candidate_id = pending[0].id.clone();

    (
        tmp,
        svc,
        project.project_id,
        branch_id,
        created.profile.profile_id,
        candidate_id,
    )
}

#[tokio::test]
async fn explicit_candidate_withheld_when_style_route_not_explicit_cleared() {
    use spindle_core::style::RefreshStyleProfileInput;

    // Style agent declares general only — NOT explicit-cleared.
    let (_tmp, svc, project_id, branch_id, profile_id, candidate_id) =
        style_refresh_rating_fixture(r#""general""#).await;

    let preview = svc
        .refresh_style_profile(RefreshStyleProfileInput {
            project_id: project_id.clone(),
            profile_id: profile_id.clone(),
            apply_after_refresh: None,
            force_apply: None,
            metrics_only: Some(true),
            dismiss_candidate_ids: Vec::new(),
            dry_run: true,
        })
        .await
        .unwrap()
        .preview
        .expect("refresh dry run preview");
    assert_eq!(
        preview.style_edit_candidates.included_count, 0,
        "explicit candidate is not included"
    );
    assert_eq!(preview.style_edit_candidates.withheld_count, 1);
    let note = preview
        .style_edit_candidates
        .withholding_note
        .as_deref()
        .unwrap_or("");
    assert!(
        note.contains("explicit") && note.contains("not explicit-cleared"),
        "preview notes the withholding, got {note:?}"
    );

    // Refresh does NOT consume the withheld candidate; it stays pending.
    let refreshed = svc
        .refresh_style_profile(RefreshStyleProfileInput {
            project_id: project_id.clone(),
            profile_id: profile_id.clone(),
            apply_after_refresh: None,
            force_apply: None,
            metrics_only: Some(true),
            dismiss_candidate_ids: Vec::new(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert!(
        refreshed.consumed_candidate_ids.is_empty(),
        "withheld explicit candidate is not consumed"
    );
    let still_pending = svc
        .repository()
        .list_style_edit_candidates(&project_id, &branch_id, Some("pending"))
        .await
        .unwrap();
    assert_eq!(
        still_pending.len(),
        1,
        "withheld candidate stays pending after refresh"
    );
    assert_eq!(still_pending[0].id, candidate_id);
}

#[tokio::test]
async fn explicit_candidate_included_when_style_route_explicit_cleared() {
    use spindle_core::style::RefreshStyleProfileInput;

    // Style agent declares explicit — cleared.
    let (_tmp, svc, project_id, branch_id, profile_id, candidate_id) =
        style_refresh_rating_fixture(r#""general", "explicit""#).await;

    let preview = svc
        .refresh_style_profile(RefreshStyleProfileInput {
            project_id: project_id.clone(),
            profile_id: profile_id.clone(),
            apply_after_refresh: None,
            force_apply: None,
            metrics_only: Some(true),
            dismiss_candidate_ids: Vec::new(),
            dry_run: true,
        })
        .await
        .unwrap()
        .preview
        .expect("refresh dry run preview");
    assert_eq!(
        preview.style_edit_candidates.included_count, 1,
        "explicit candidate is included when the style route is explicit-cleared"
    );
    assert_eq!(preview.style_edit_candidates.withheld_count, 0);
    assert!(preview.style_edit_candidates.withholding_note.is_none());

    let refreshed = svc
        .refresh_style_profile(RefreshStyleProfileInput {
            project_id: project_id.clone(),
            profile_id: profile_id.clone(),
            apply_after_refresh: None,
            force_apply: None,
            metrics_only: Some(true),
            dismiss_candidate_ids: Vec::new(),
            dry_run: false,
        })
        .await
        .unwrap();
    assert_eq!(refreshed.consumed_candidate_ids, vec![candidate_id]);
    let consumed = svc
        .repository()
        .list_style_edit_candidates(&project_id, &branch_id, Some("consumed"))
        .await
        .unwrap();
    assert_eq!(consumed.len(), 1);
}

/// Fixture for the draft-parse BUG 2/3 tests. Plans ONE explicit scene whose
/// chapter synopsis carries `synopsis` (a mock-agent draft sentinel), starts the
/// run, installs the dispatch recorder, and spins the harness HTTP server. An
/// explicit scene routes to the configured (explicit-cleared) mock draft agent —
/// the AUTOMATED draft path where `ensure_scene_package_ready` parses the draft
/// output (unlike a general scene, which pauses for host draft).
struct DraftParseFixture {
    _tmp: TempDir,
    _svc: SqliteSpindleService,
    router: crate::tools::ToolRouter,
    project_id: String,
    run_id: String,
    data_dir: std::path::PathBuf,
    dispatch_log: std::sync::Arc<std::sync::Mutex<Vec<spindle_adapters::ai::DispatchRecord>>>,
    ct: tokio_util::sync::CancellationToken,
    server_handle: tokio::task::JoinHandle<()>,
}

async fn draft_parse_fixture(synopsis: &str) -> DraftParseFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("draft_parse.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let script_path = universal_mock_agent_path();
    let config_path = tmp.path().join("config.toml");
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"
"#,
        script = script_path.display(),
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();
    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Draft Parse".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Poisoned drafts recover.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();
    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Blackened wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: synopsis.into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: Vec::new(),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            // Explicit → routes to the configured draft agent (automated path).
            content_rating: Some(ContentRating::Explicit),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );
    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
    });
    let start_res = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap();
    let start_val = start_res.structured_content.unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "run should start active: {start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct_clone1 = ct.clone();
    let ct_clone2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct_clone1))
            .with_graceful_shutdown(async move { ct_clone2.cancelled_owned().await })
            .await
            .unwrap();
    });

    DraftParseFixture {
        _tmp: tmp,
        _svc: svc,
        router,
        project_id: project.project_id,
        run_id,
        data_dir,
        dispatch_log,
        ct,
        server_handle,
    }
}

fn count_draft_dispatches(
    log: &std::sync::Arc<std::sync::Mutex<Vec<spindle_adapters::ai::DispatchRecord>>>,
) -> usize {
    use spindle_adapters::ai::DispatchRecord;
    log.lock()
        .unwrap()
        .iter()
        .filter(
            |record| matches!(record, DispatchRecord::Dispatch { route, .. } if route == "draft"),
        )
        .count()
}

/// BUG 2 (item c): a draft whose mock output is narration + trailing JSON must
/// parse and complete the draft step (the scene advances to draft_saved).
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draft_narration_wrapped_json_completes_the_draft_step() {
    let fx = draft_parse_fixture("First watch. MOCK_DRAFT_NARRATION").await;
    let exec_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });

    let exec = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        exec.is_error,
        Some(false),
        "execute must not error: {exec:?}"
    );
    let val = exec.structured_content.unwrap();
    assert!(
        val["message"]
            .as_str()
            .unwrap_or_default()
            .contains("Saved draft for chapter 1 scene 1"),
        "narration-wrapped draft should complete the draft step: {val:?}"
    );

    let status = fx
        .router
        .call_tool("authoring_status", Some(exec_args.as_object().unwrap()))
        .await
        .unwrap();
    let status_val = status.structured_content.unwrap();
    let phase = status_val["chapters"][0]["scenes"][0]["phase"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(
        phase, "draft_saved",
        "scene should be drafted: {status_val:?}"
    );

    fx.ct.cancel();
    let _ = fx.server_handle.await;
}

/// BUG 3 (item d): a JSON-free draft fails the parse, and the poisoned
/// completion is CLEARED so the next execute re-dispatches (a second recorded
/// draft dispatch) rather than re-parsing the cached fragments forever.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn draft_parse_failure_clears_generation_and_next_execute_redispatches() {
    let fx = draft_parse_fixture("First watch. MOCK_DRAFT_JSONFREE").await;
    let exec_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });

    // First execute: the draft is JSON-free → the parse fails and the step
    // returns an error tool result (draft_scene propagates the parse error).
    let first = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        first.is_error,
        Some(true),
        "JSON-free draft should surface a parse error: {first:?}"
    );
    let first_msg = format!("{:?}", first.content);
    assert!(
        first_msg.contains("was not valid scene JSON")
            || first_msg.contains("model output was not valid JSON"),
        "error should be the draft parse failure: {first_msg}"
    );
    let dispatches_after_first = count_draft_dispatches(&fx.dispatch_log);
    assert_eq!(
        dispatches_after_first, 1,
        "exactly one draft dispatch after the first execute"
    );

    // The poisoned completion must have been cleared on disk.
    let artifact_path = fx
        .data_dir
        .join("artifacts")
        .join("scenes/chapter-0001/scene-001.json");
    let artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&artifact_path).unwrap()).unwrap();
    assert_eq!(
        artifact["completion_fragments"].as_array().map(|a| a.len()),
        Some(0),
        "poisoned completion_fragments must be cleared: {artifact:?}"
    );
    assert!(
        !artifact["last_parse_error"].is_null(),
        "the parse error should be recorded for the operator"
    );

    // Second execute: because fragments were cleared, the harness re-dispatches
    // a FRESH draft (a second recorded dispatch) instead of re-parsing. The
    // sentinel still yields JSON-free output so it errors again — the proof is
    // the SECOND recorded dispatch (before the fix, execute re-parsed the cache
    // with zero new dispatches).
    let _second = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let dispatches_after_second = count_draft_dispatches(&fx.dispatch_log);
    assert_eq!(
        dispatches_after_second, 2,
        "the next execute must RE-DISPATCH a fresh draft, not re-parse the cache"
    );

    fx.ct.cancel();
    let _ = fx.server_handle.await;
}

/// BUG 3 (item e): the explicit operator path. A poisoned (JSON-free) scene
/// that never saved a draft is resolved with target `redraft`; the scene resets
/// to pending-draft (artifact deleted) and the next execute re-dispatches a
/// fresh draft. Invalid targets still error, and the whitelist message now lists
/// redraft. (A poisoned draft never reaches `save_scene_draft`, so no persisted
/// bible scene exists to reconcile back to draft_saved — the redraft is clean.)
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn resolve_block_redraft_resets_poisoned_scene_and_lists_in_error() {
    let fx = draft_parse_fixture("First watch. MOCK_DRAFT_JSONFREE").await;
    let exec_args = serde_json::json!({ "project_id": fx.project_id, "run_id": fx.run_id });

    // First execute poisons the scene: JSON-free draft → parse fails.
    let first = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(first.is_error, Some(true), "poisoned draft must error");
    let dispatches_after_draft = count_draft_dispatches(&fx.dispatch_log);
    assert_eq!(dispatches_after_draft, 1);

    // The scene artifact exists on disk (with the cleared, poisoned generation).
    let artifact_path = fx
        .data_dir
        .join("artifacts")
        .join("scenes/chapter-0001/scene-001.json");
    assert!(artifact_path.exists(), "poisoned artifact should exist");

    // An invalid target still errors, and the message now lists redraft.
    let bad_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "chapter_number": 1,
        "scene_order": 1,
        "target_phase": "nonsense",
    });
    let bad = fx
        .router
        .call_tool(
            "authoring_resolve_block",
            Some(bad_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let bad_msg = format!("{:?}", bad.content);
    assert!(
        bad_msg.contains("Invalid target phase") && bad_msg.contains("redraft"),
        "invalid-target error must list redraft: {bad_msg}"
    );

    // Resolve with target redraft → scene resets to pending-draft; artifact gone.
    let redraft_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "chapter_number": 1,
        "scene_order": 1,
        "target_phase": "redraft",
    });
    let redraft = fx
        .router
        .call_tool(
            "authoring_resolve_block",
            Some(redraft_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    assert_eq!(
        redraft.is_error,
        Some(false),
        "redraft must succeed: {redraft:?}"
    );
    let redraft_val = redraft.structured_content.unwrap();
    assert!(
        redraft_val["message"]
            .as_str()
            .unwrap_or_default()
            .contains("pending-draft"),
        "redraft should report the reset: {redraft_val:?}"
    );
    assert!(
        !artifact_path.exists(),
        "redraft must delete the poisoned artifact so the reuse path rebuilds fresh"
    );

    // Status confirms the scene is back to pending (no persisted scene to
    // reconcile back to draft_saved).
    let status = fx
        .router
        .call_tool("authoring_status", Some(exec_args.as_object().unwrap()))
        .await
        .unwrap();
    let status_val = status.structured_content.unwrap();
    let phase = status_val["chapters"][0]["scenes"][0]["phase"]
        .as_str()
        .unwrap_or_default();
    assert_eq!(
        phase, "pending",
        "redraft should reset to pending: {status_val:?}"
    );

    // Next execute re-dispatches a fresh draft (a second recorded dispatch),
    // proving the redraft cleared the way for a new attempt.
    let _second = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap();
    let dispatches_after_redraft = count_draft_dispatches(&fx.dispatch_log);
    assert_eq!(
        dispatches_after_redraft, 2,
        "redraft must force a fresh re-dispatch"
    );

    fx.ct.cancel();
    let _ = fx.server_handle.await;
}

// ── Bug 4a/4b: lazy primacy claiming + internal-listener survival ────────────

/// Dialing a dead loopback address must FAIL, not hang. Reclamation (above)
/// keeps the addr file honest, but it cannot close the window where a listener
/// dies between the health probe and the connect. When that happens the harness
/// client has to surface a transport error promptly so the caller can record an
/// honest `error` status and advance; a hang instead parks the run until the MCP
/// client times out, which is what deadlocked the authoring loop.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn harness_client_fails_fast_on_dead_address() {
    use spindle_harness::mcp::{McpHarnessClient, TransportConfig};

    // Bind then drop, so the port is certainly dead and certainly unused.
    let dead_addr = {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap()
    };
    let url = format!("http://{dead_addr}/mcp");

    let started = std::time::Instant::now();
    let outcome = tokio::time::timeout(
        std::time::Duration::from_secs(15),
        McpHarnessClient::connect(&TransportConfig::Http { url }),
    )
    .await;

    let elapsed = started.elapsed();
    match outcome {
        Err(_) => panic!(
            "connect to a dead address hung past 15s instead of erroring; the \
             authoring loop cannot record a transport error it never receives"
        ),
        Ok(Ok(_)) => panic!("connect to a dead address must not report success"),
        Ok(Err(_)) => assert!(
            elapsed < std::time::Duration::from_secs(10),
            "connect must fail promptly on connection-refused, took {elapsed:?}"
        ),
    }
}

/// A workspace whose addr file names a DEAD listener must be reclaimed at
/// dispatch time, from inside the async runtime the real dispatch path runs on.
///
/// This is the shape that hung the authoring loop in production: the addr file
/// held a port from an older process, nothing listened there, and every
/// `authoring_execute_next` stalled until the MCP client timed out ~60s later
/// with no state advance. The sibling unit test
/// (`claim_addr_file_is_atomic_and_reclaims_stale`) covered reclamation but ran
/// as a plain `#[test]`, i.e. on a thread with NO tokio runtime — so it could
/// not catch a reclamation path that only fails when a runtime is already
/// active. Every real caller reaches it from `async fn`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_addr_file_is_reclaimed_from_async_dispatch() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let pool = SqlitePool::open(&tmp.path().join("stale.db"))
        .await
        .unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        pool,
        data_dir.clone(),
        ModelRouter::local_only(),
    ));

    // Bind a port, learn its number, then drop the listener so the address is
    // guaranteed dead — the production shape (an older process's port).
    let dead_addr = {
        let probe = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        probe.local_addr().unwrap()
    };
    crate::write_addr_file(&data_dir, dead_addr).unwrap();

    // The real dispatch path. Must not hang, must not panic, must reclaim.
    let addr = tokio::time::timeout(
        std::time::Duration::from_secs(10),
        crate::internal_listener::ensure_primary_addr(&svc, &data_dir),
    )
    .await
    .expect("resolving a stale addr must not hang")
    .expect("a dead addr file must be reclaimed, not surfaced as an error");

    assert_ne!(
        addr, dead_addr,
        "must claim a fresh listener, not hand back the dead address"
    );
    assert_eq!(
        crate::read_addr_file(&data_dir).unwrap(),
        addr,
        "the reclaimed addr must be written back to the addr file"
    );

    // The reclaimed listener actually serves.
    let ok = reqwest::Client::new()
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);
    assert!(ok, "reclaimed listener must serve /health");

    crate::internal_listener::shutdown_lazy_listener(&data_dir).await;
}

/// 4a: a workspace with NO addr file (a server that started before init, or a
/// non-primary process) must claim primacy lazily at dispatch time — writing the
/// addr file and starting the internal listener — so dispatch resolves. Red
/// before 4a: the resolution path errors with `no primary server found`.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn lazy_primacy_claim_when_no_addr_file() {
    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let pool = SqlitePool::open(&tmp.path().join("lazy.db")).await.unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        pool,
        data_dir.clone(),
        ModelRouter::local_only(),
    ));

    // Pre-condition: no addr file exists — the pre-init / non-primary state.
    let addr_path = data_dir.join("runtime").join("spindle.addr");
    assert!(
        !addr_path.exists(),
        "precondition: workspace has no addr file yet"
    );

    // Dispatch-time resolution claims primacy on the spot.
    let addr = crate::internal_listener::ensure_primary_addr(&svc, &data_dir)
        .await
        .expect("lazy claim must resolve a primary");

    // The addr file was written and names the claimed listener.
    assert!(addr_path.exists(), "lazy claim must write the addr file");
    assert_eq!(crate::read_addr_file(&data_dir).unwrap(), addr);

    // The claimed listener actually serves: /health responds.
    let ok = reqwest::Client::new()
        .get(format!("http://{addr}/health"))
        .send()
        .await
        .map(|r| r.status().is_success())
        .unwrap_or(false);
    assert!(ok, "claimed internal listener must serve /health");

    // Idempotent: a second resolution reuses the same claim (no new listener).
    let addr2 = crate::internal_listener::ensure_primary_addr(&svc, &data_dir)
        .await
        .expect("second resolution");
    assert_eq!(
        addr, addr2,
        "lazy claim must be idempotent within a process"
    );

    crate::internal_listener::shutdown_lazy_listener(&data_dir).await;
}

/// 4b: the internal listener is an accept loop — two SEQUENTIAL MCP sessions
/// against one primary both succeed, and the addr file is still present after
/// the first session closes. Red before 4b: the listener stopped serving (and
/// dropped its addr file) after the first session ended, so the second failed.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn internal_listener_survives_sequential_sessions() {
    use spindle_core::models::ListProjectsOutput;
    use spindle_harness::mcp::{McpHarnessClient, TransportConfig};

    let tmp = TempDir::new().unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let pool = SqlitePool::open(&tmp.path().join("survive.db"))
        .await
        .unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        pool,
        data_dir.clone(),
        ModelRouter::local_only(),
    ));

    // Claim primacy (starts the accept-loop listener + writes the addr file).
    let addr = crate::internal_listener::ensure_primary_addr(&svc, &data_dir)
        .await
        .expect("claim");
    let url = format!("http://{addr}/mcp");
    let addr_path = data_dir.join("runtime").join("spindle.addr");

    // Session 1: connect, run a full request, then drop the client (session close).
    {
        let client = McpHarnessClient::connect(&TransportConfig::Http { url: url.clone() })
            .await
            .expect("session 1 connect");
        let _out: ListProjectsOutput = client
            .call_tool("list_projects", &serde_json::json!({}))
            .await
            .expect("session 1 list_projects");
        // client dropped here → session 1 closes.
    }

    // The addr file must still be present after session 1 closes (bug 4b).
    assert!(
        addr_path.exists(),
        "addr file must survive the first session close"
    );

    // Session 2: a fresh connection to the SAME listener must still work.
    {
        let client = McpHarnessClient::connect(&TransportConfig::Http { url })
            .await
            .expect("session 2 connect (listener must survive session 1)");
        let _out: ListProjectsOutput = client
            .call_tool("list_projects", &serde_json::json!({}))
            .await
            .expect("session 2 list_projects (listener must still serve)");
    }

    crate::internal_listener::shutdown_lazy_listener(&data_dir).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_advisory_partial_sampled_review_failure_preserves_incomplete_status() {
    // Regression test for partial sampled-review failure: chapter 1 (general)
    // review succeeds via the CLI mock agent, then chapter 2 (explicit) review
    // fails at transport via a dead HTTP endpoint. The completed review output
    // for chapter 1 must be persisted in the checkpoint report artifact, while
    // sampled_review_status must be "incomplete" (never "complete") and the
    // instruction must identify the unreviewed chapter 2 scene.
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_partial_review_fail.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let script_path = universal_mock_agent_path();

    let config_path = tmp.path().join("config.toml");
    let config_content = format!(
        r#"
[[agents]]
id = "cli-agent-draft"
name = "CLI Agent Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[agents]]
id = "cli-agent-review-general"
name = "CLI Agent Review General"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general"]

[[agents]]
id = "dead-agent-review-explicit"
name = "Dead Review Explicit"
provider = "openai-compatible"
endpoint = "http://127.0.0.1:1/v1"
model = "model"
ratings = ["explicit"]

[[routing]]
route = "draft"
agent = "cli-agent-draft"

[[routing]]
route = "review"
agent = "cli-agent-review-general"

[[routing]]
route = "review"
rating = "explicit"
agent = "dead-agent-review-explicit"
"#,
        script = script_path.display(),
    );
    std::fs::write(&config_path, &config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(spindle_core::models::ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Partial Review Fail".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Incomplete sampled reviews never report complete.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();
    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Wall.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    for (chapter_number, rating, label) in [
        (1, ContentRating::General, "General watch"),
        (2, ContentRating::Explicit, "Explicit watch"),
    ] {
        svc.plan_chapter(PlanChapterInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number,
            pov_character_id: Some(mara.character_id.clone()),
            synopsis: format!("Chapter {chapter_number}."),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![PlanChapterSceneInput {
                scene_order: 1,
                summary: label.into(),
                beat_structure: Vec::new(),
                character_ids: vec![mara.character_id.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(rating),
                purpose: "establishing".into(),
                research_required: Some(false),
                ..Default::default()
            }],
        })
        .await
        .unwrap();
    }

    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        crate::tools::ToolSerializationState::for_service(&svc),
    );

    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 2,
        "checkpoint_interval": 2,
        "checkpoint_policy": "auto_advisory",
    });
    let start_val = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(start_val["status"].as_str(), Some("active"));
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = tokio_util::sync::CancellationToken::new();
    let ct1 = ct.clone();
    let ct2 = ct.clone();
    let server = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct1))
            .with_graceful_shutdown(async move { ct2.cancelled_owned().await })
            .await
            .unwrap();
    });

    let exec_args =
        serde_json::json!({ "project_id": project.project_id, "run_id": run_id, "mode": "agent" });
    for _ in 0..40 {
        let res = router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let status = res["status"].as_str().unwrap_or("");
        let executed = res["executed_action"].as_str().unwrap_or("");
        if status == "completed" || executed.contains("auto-checkpoint") {
            break;
        }
    }

    let st = router
        .call_tool(
            "authoring_status",
            Some(
                serde_json::json!({ "project_id": project.project_id, "run_id": run_id })
                    .as_object()
                    .unwrap(),
            ),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let general_scene_id = st["chapters"][0]["scenes"][0]["scene_id"]
        .as_str()
        .unwrap()
        .to_string();
    let explicit_scene_id = st["chapters"][1]["scenes"][0]["scene_id"]
        .as_str()
        .unwrap()
        .to_string();

    let cp = &st["checkpoint_reports"][0];
    assert_eq!(cp["status"].as_str(), Some("pending_review"));
    assert_eq!(cp["auto_outcome"].as_str(), Some("blocked"));
    assert_eq!(
        cp["sampled_review_status"].as_str(),
        Some("incomplete"),
        "partial review failure must report incomplete, not complete: {cp:?}"
    );
    assert_eq!(
        cp["sampled_review_count"].as_u64(),
        Some(1),
        "the 1 completed review before the transport error must still be counted: {cp:?}"
    );

    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let report_path = data_dir.join("artifacts").join(report_rel);
    let report_json: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(&report_path).unwrap()).unwrap();
    assert_eq!(
        report_json["sampled_review_status"].as_str(),
        Some("incomplete")
    );
    let persisted_reviews = report_json["sampled_reviews"].as_array().unwrap();
    assert_eq!(persisted_reviews.len(), 1);
    assert_eq!(
        persisted_reviews[0]["scene_id"].as_str(),
        Some(general_scene_id.as_str())
    );
    let instruction = report_json["sampled_review_instruction"]
        .as_str()
        .unwrap_or("");
    assert!(
        instruction.contains(&explicit_scene_id),
        "sampled_review_instruction must identify the unreviewed scene {explicit_scene_id}, got: {instruction}"
    );

    ct.cancel();
    server.await.unwrap();
    crate::remove_addr_file(&data_dir);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replan_amendment_invalidates_pending_scene_artifact_before_next_draft() {
    // Regression test for amendment artifact invalidation: a pending scene in an
    // active authoring run already has a pre-amendment SceneGenerationArtifact on
    // disk (e.g., generation finished before save_scene_draft failed). Applying a
    // scene_replace amendment to that chapter must invalidate the pre-amendment
    // artifact and assign a fresh revision-stamped artifact path so the next draft
    // does not reuse the stale prose/package.
    let fx = auto_checkpoint_fixture("manual", true, None, &["general"], false, true)
        .await
        .expect("run should start");

    // Pre-populate a stale SceneGenerationArtifact at the deterministic path for
    // chapter 1 scene 1 with a ready package containing stale prose.
    let stale_rel = "scenes/chapter-0001/scene-001.json";
    let stale_full_path = fx.data_dir.join("artifacts").join(stale_rel);
    std::fs::create_dir_all(stale_full_path.parent().unwrap()).unwrap();
    let stale_artifact = serde_json::json!({
        "version": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "route_name": "draft",
        "agent_id": "cli-agent-draft",
        "rating": "general",
        "prompt": "STALE_PRE_AMENDMENT_PROMPT",
        "completion_fragments": ["STALE_PRE_AMENDMENT_PROSE"],
        "truncated": false,
        "package": {
            "full_text": "STALE_PRE_AMENDMENT_PROSE",
            "summary": "Stale summary",
            "tone": "solemn",
            "character_states": [],
            "canonical_facts": [],
            "relationship_updates": [],
            "beats": [],
            "continuity_notes": "none"
        }
    });
    std::fs::write(
        &stale_full_path,
        serde_json::to_string_pretty(&stale_artifact).unwrap(),
    )
    .unwrap();
    assert!(stale_full_path.exists());

    // Stage and apply a scene_replace amendment on chapter 1 scene 1.
    let branch = fx
        .svc
        .repository()
        .get_active_branch(&fx.project_id)
        .await
        .unwrap();
    let staged = fx
        .svc
        .repository()
        .stage_plan_amendment(
            spindle_adapters::sqlite::repository::StagePlanAmendmentParams {
                project_id: fx.project_id.clone(),
                branch_id: branch.id.clone(),
                source_chapter: 0,
                book_number: 1,
                authoring_run_id: Some(fx.run_id.clone()),
                amendment_class: "scene_replace".to_string(),
                target_chapter: Some(1),
                payload: serde_json::json!({
                    "scene_order": 1,
                    "summary": "Mara inspects the amended breach",
                    "purpose": "amended_opening",
                    "character_ids": []
                }),
                rationale: "Replace watch opening with amended scene".to_string(),
                confidence: "high".to_string(),
            },
        )
        .await
        .unwrap();
    let decide_out = fx
        .svc
        .decide_plan_amendments(spindle_core::models::DecidePlanAmendmentsInput {
            project_id: fx.project_id.clone(),
            decisions: vec![spindle_core::models::PlanAmendmentDecisionInput {
                amendment_id: staged.id.clone(),
                action: "apply".to_string(),
                edit: None,
                note: None,
            }],
            decided_by: Some("operator".to_string()),
        })
        .await
        .unwrap();
    assert_eq!(decide_out.applied_count, 1);

    // The run scene row points to the revision-stamped artifact path (-r1.json),
    // so even when an unrecorded legacy file exists at scene-001.json it is left
    // untouched and never reused by the next draft.
    assert!(
        stale_full_path.exists(),
        "unrecorded legacy artifact file must not be deleted indiscriminately"
    );
    let (_, _, run_scenes, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        run_scenes[0].scene_artifact_path.as_deref(),
        Some("scenes/chapter-0001/scene-001-r1.json")
    );

    // Execute the draft step: it must draft fresh prose under the -r2.json path
    // and never save STALE_PRE_AMENDMENT_PROSE.
    let exec_args = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "mode": "agent"
    });
    let draft_res = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(exec_args.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        draft_res["status"].as_str(),
        Some("active"),
        "{draft_res:?}"
    );

    let r2_path = fx
        .data_dir
        .join("artifacts/scenes/chapter-0001/scene-001-r1.json");
    assert!(
        r2_path.exists(),
        "fresh revision-stamped artifact must be written at {}",
        r2_path.display()
    );
    let scenes = fx
        .svc
        .repository()
        .list_scenes_by_project_and_branch(&fx.project_id, &branch.id)
        .await
        .unwrap();
    assert_eq!(scenes.len(), 1);
    assert_ne!(
        scenes[0].full_text, "STALE_PRE_AMENDMENT_PROSE",
        "drafted scene must not reuse pre-amendment artifact package"
    );

    auto_shutdown(fx).await;
}

#[tokio::test]
async fn host_draft_handoff_rejects_save_against_superseded_plan_revision_until_re_executed() {
    let fx = auto_checkpoint_fixture(
        "manual",
        true,
        Some(2),
        &["general", "general"],
        false,
        true,
    )
    .await
    .expect("run should start");

    let branch = fx
        .svc
        .repository()
        .get_active_branch(&fx.project_id)
        .await
        .unwrap();

    // 1. Interleave a plan amendment during DraftScene handoff issuance:
    //    `handle_authoring_execute_next_with_seam` loads the initial snapshot (plan_revision 0),
    //    then `before_handoff_persist` applies a scene_replace amendment (bumping plan_revision to 1
    //    and reseeding chapter 1 scene 1 to `scene-001-r1.json`).
    //    `try_save_authoring_run_handoff` must reject the stale pre-amendment snapshot, reload and
    //    reconcile the reseeded run, preserve `scene-001-r1.json`, and bind `handoff_plan_revision = Some(1)`.
    let handoff_res = fx
        .router
        .handle_authoring_execute_next_with_seam(
            spindle_core::models::AuthoringExecuteNextInput {
                project_id: fx.project_id.clone(),
                run_id: Some(fx.run_id.clone()),
                mode: None,
            },
            || async {
                let staged = fx
                    .svc
                    .repository()
                    .stage_plan_amendment(
                        spindle_adapters::sqlite::repository::StagePlanAmendmentParams {
                            project_id: fx.project_id.clone(),
                            branch_id: branch.id.clone(),
                            source_chapter: 0,
                            book_number: 1,
                            authoring_run_id: Some(fx.run_id.clone()),
                            amendment_class: "scene_replace".to_string(),
                            target_chapter: Some(1),
                            payload: serde_json::json!({
                                "scene_order": 1,
                                "summary": "Mara inspects the amended signal tower",
                                "purpose": "amended_signal_opening",
                                "character_ids": []
                            }),
                            rationale: "Interleave amendment during DraftScene handoff issuance"
                                .to_string(),
                            confidence: "high".to_string(),
                        },
                    )
                    .await
                    .unwrap();
                let decide_out = fx
                    .svc
                    .decide_plan_amendments(spindle_core::models::DecidePlanAmendmentsInput {
                        project_id: fx.project_id.clone(),
                        decisions: vec![spindle_core::models::PlanAmendmentDecisionInput {
                            amendment_id: staged.id,
                            action: "apply".to_string(),
                            edit: None,
                            note: None,
                        }],
                        decided_by: Some("operator".to_string()),
                    })
                    .await
                    .unwrap();
                assert_eq!(decide_out.applied_count, 1);
            },
        )
        .await
        .expect("DraftScene handoff should reload and succeed after concurrent amendment");
    assert_eq!(handoff_res.executed_action, "none");
    assert!(
        handoff_res
            .message
            .contains("Host draft required for non-explicit scene 1.1"),
        "{handoff_res:?}"
    );

    let (_, _, scenes_after_interleaved_handoff, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let ch1_sc1 = scenes_after_interleaved_handoff
        .iter()
        .find(|sc| sc.chapter_number == 1 && sc.scene_order == 1)
        .expect("chapter 1 scene 1 should exist");
    assert_eq!(
        ch1_sc1.scene_artifact_path.as_deref(),
        Some("scenes/chapter-0001/scene-001-r1.json"),
        "reseeded scene manifest path must not be overwritten by the pre-amendment snapshot"
    );
    assert_eq!(
        ch1_sc1
            .draft_diagnostics
            .as_ref()
            .and_then(|d| d.get("handoff_plan_revision"))
            .and_then(|v| v.as_i64()),
        Some(1),
        "reloaded handoff must bind to the post-amendment plan_revision (1)"
    );
    assert_eq!(
        ch1_sc1
            .draft_diagnostics
            .as_ref()
            .and_then(|d| d.get("superseded_handoff_plan_revision"))
            .and_then(|v| v.as_i64()),
        None
    );

    // 2. Controlled check-to-write interleaving during draft save:
    //    The pre-flight check sees matching `handoff_plan_revision = 1`, then `before_scene_write`
    //    applies a second amendment (bumping `plan_revision` to 2 and marking the handoff superseded)
    //    immediately before `persist_scene` executes. The in-transaction check inside `persist_scene`
    //    must reject the write and leave zero scene rows in SQLite.
    let interleaved_save_err = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(
            spindle_core::models::AuthoringSaveSceneDraftInput {
                project_id: fx.project_id.clone(),
                run_id: Some(fx.run_id.clone()),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 1,
                full_text: "Stale host draft racing an amendment between preflight and write."
                    .to_string(),
                authorship: spindle_core::models::DraftAuthorship::Assistant,
                summary: "Stale racing summary".to_string(),
                content_rating: spindle_core::models::ContentRating::General,
                tone: None,
                generation_id: None,
                source_path: None,
                location_id: None,
                character_states: vec![],
                canonical_facts: vec![],
                relationship_updates: vec![],
                beats: vec![],
                continuity_notes: vec!["No durable canon changes.".to_string()],
                research_source_ids: vec![],
                research_note_ids: vec![],
                research_claim_ids: vec![],
                research_query_pack_input: None,
                research_context_hash: None,
                knowledge_learned: vec![],
            },
            || async {
                let staged = fx
                    .svc
                    .repository()
                    .stage_plan_amendment(
                        spindle_adapters::sqlite::repository::StagePlanAmendmentParams {
                            project_id: fx.project_id.clone(),
                            branch_id: branch.id.clone(),
                            source_chapter: 0,
                            book_number: 1,
                            authoring_run_id: Some(fx.run_id.clone()),
                            amendment_class: "scene_replace".to_string(),
                            target_chapter: Some(1),
                            payload: serde_json::json!({
                                "scene_order": 1,
                                "summary": "Mara inspects the twice-amended signal tower",
                                "purpose": "twice_amended_signal_opening",
                                "character_ids": []
                            }),
                            rationale:
                                "Amend chapter 1 scene 1 between pre-flight check and scene write"
                                    .to_string(),
                            confidence: "high".to_string(),
                        },
                    )
                    .await
                    .unwrap();
                let decide_out = fx
                    .svc
                    .decide_plan_amendments(spindle_core::models::DecidePlanAmendmentsInput {
                        project_id: fx.project_id.clone(),
                        decisions: vec![spindle_core::models::PlanAmendmentDecisionInput {
                            amendment_id: staged.id,
                            action: "apply".to_string(),
                            edit: None,
                            note: None,
                        }],
                        decided_by: Some("operator".to_string()),
                    })
                    .await
                    .unwrap();
                assert_eq!(decide_out.applied_count, 1);
            },
        )
        .await
        .expect_err(
            "amendment committed between pre-flight check and persist_scene must abort scene write",
        );
    assert!(
        format!("{interleaved_save_err:#}").contains("stale host draft handoff"),
        "expected stale host draft handoff error, got: {interleaved_save_err:#}"
    );
    let scenes_after_interleaved_save = fx
        .svc
        .repository()
        .list_scenes_by_project_and_branch(&fx.project_id, &branch.id)
        .await
        .unwrap();
    assert!(
        scenes_after_interleaved_save.is_empty(),
        "check-to-write interleaved amendment must leave zero scene rows in SQLite"
    );

    // 3. Subsequent ordinary saves (via authoring_save_scene_draft OR save_scene_draft)
    //    before re-calling authoring_execute_next remain rejected with zero prose persisted in SQLite.
    let stale_authoring_save = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            Some(
                serde_json::json!({
                    "project_id": fx.project_id,
                    "run_id": fx.run_id,
                    "book_number": 1,
                    "chapter_number": 1,
                    "scene_order": 1,
                    "content_rating": "general",
                    "full_text": "Stale host draft against old plan_revision.",
                    "summary": "Stale summary",
                    "continuity_notes": ["No durable canon changes."]
                })
                .as_object()
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(
        stale_authoring_save.is_error,
        Some(true),
        "stale host draft save through authoring_save_scene_draft must be rejected: {stale_authoring_save:?}"
    );
    let stale_err_json = serde_json::to_string(&stale_authoring_save).unwrap();
    assert!(
        stale_err_json.contains("stale host draft handoff"),
        "{stale_err_json}"
    );

    let stale_direct_save = fx
        .svc
        .save_scene_draft(spindle_core::models::SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Stale direct save against old plan_revision.".into(),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            summary: "Stale direct summary".into(),
            content_rating: spindle_core::models::ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            location_id: None,
            research_source_ids: vec![],
            research_note_ids: vec![],
            research_claim_ids: vec![],
            research_query_pack_input: None,
            research_context_hash: None,
            knowledge_learned: vec![],
        })
        .await;
    assert!(
        stale_direct_save.is_err(),
        "stale host draft save through save_scene_draft must be rejected"
    );

    let scenes_after_rejection = fx
        .svc
        .repository()
        .list_scenes_by_project_and_branch(&fx.project_id, &branch.id)
        .await
        .unwrap();
    assert!(
        scenes_after_rejection.is_empty(),
        "rejected stale draft save must not create any scene rows in SQLite"
    );

    // 4. Calling authoring_execute_next again refreshes the handoff to the current plan_revision (2),
    //    after which authoring_save_scene_draft succeeds.
    let refreshed_handoff = fx
        .router
        .call_tool(
            "authoring_execute_next",
            Some(
                serde_json::json!({
                    "project_id": fx.project_id,
                    "run_id": fx.run_id
                })
                .as_object()
                .unwrap(),
            ),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(refreshed_handoff["executed_action"].as_str(), Some("none"));

    let fresh_save_res = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            Some(
                serde_json::json!({
                    "project_id": fx.project_id,
                    "run_id": fx.run_id,
                    "book_number": 1,
                    "chapter_number": 1,
                    "scene_order": 1,
                    "content_rating": "general",
                    "full_text": "Fresh host draft written against plan_revision 2.",
                    "summary": "Mara inspects the twice-amended signal tower.",
                    "continuity_notes": ["No durable canon changes."]
                })
                .as_object()
                .unwrap(),
            ),
        )
        .await
        .expect("fresh host draft save after re-handoff should succeed");
    assert_ne!(
        fresh_save_res.is_error,
        Some(true),
        "fresh host draft save must succeed: {fresh_save_res:?}"
    );
    let fresh_save = fresh_save_res.structured_content.unwrap();
    assert!(
        !fresh_save["scene_id"]
            .as_str()
            .unwrap_or_default()
            .is_empty()
    );

    // 5. Interleave a plan amendment during ReviseScene handoff issuance:
    //    Mark chapter 1 scene 1 as having verify findings (`verify_status = "findings"`), so the
    //    next action in hybrid mode is `ReviseScene`. In `before_handoff_persist`, apply a
    //    `scene_replace` amendment to undrafted chapter 2 (bumping chapter 2's plan_revision to 1
    //    and reseeding chapter 2 scene 1 to `chapters/chapter-002/scene-001-r1.json`).
    //    `try_save_authoring_run_handoff` must reject the stale pre-amendment snapshot, reload and
    //    reconcile, preserve chapter 2's reseeded manifest, and stamp `handoff_plan_revision = Some(2)`
    //    on chapter 1 scene 1.
    let (mut run_rec, mut ch_recs, mut sc_recs, cp_recs) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let ch1_pov = ch_recs[0].pov_character_id.clone();
    let ch1_loc = sc_recs[0].location_id.clone();
    fx.svc
        .plan_chapter(spindle_core::models::PlanChapterInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            pov_character_id: ch1_pov.clone(),
            synopsis: "Second watch.".into(),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![spindle_core::models::PlanChapterSceneInput {
                scene_order: 1,
                summary: "Mara reaches the relay bunker".into(),
                beat_structure: Vec::new(),
                character_ids: ch1_pov.iter().cloned().collect(),
                location_id: Some(ch1_loc.clone()),
                content_rating: Some(spindle_core::models::ContentRating::General),
                purpose: "continuation".into(),
                research_required: Some(false),
                ..Default::default()
            }],
        })
        .await
        .unwrap();
    run_rec.end_chapter = 2;
    ch_recs.push(spindle_adapters::sqlite::records::AuthoringRunChapter {
        authoring_run_id: fx.run_id.clone(),
        chapter_number: 2,
        planned: true,
        synopsis: "Second watch.".to_string(),
        pov_character_id: ch1_pov.clone(),
        status: "pending".to_string(),
        summary_saved: false,
        summary_artifact_path: None,
        replan_status: None,
        replan_detail: None,
    });
    for sc in &mut sc_recs {
        if sc.chapter_number == 1 && sc.scene_order == 1 {
            sc.verify_status = Some("findings".to_string());
            sc.verify_detail = Some("scene check tripped".to_string());
        }
    }
    sc_recs.push(spindle_adapters::sqlite::records::AuthoringRunScene {
        authoring_run_id: fx.run_id.clone(),
        chapter_number: 2,
        scene_order: 1,
        character_ids: ch1_pov.into_iter().collect(),
        location_id: ch1_loc,
        content_rating: "general".to_string(),
        tone: None,
        source_path: None,
        phase: "pending".to_string(),
        scene_id: None,
        scene_artifact_path: None,
        draft_diagnostics: None,
        blocked_reason: None,
        research_required: Some(false),
        research_tags: Vec::new(),
        explicit_query: None,
        mine_status: None,
        mine_detail: None,
        verify_status: None,
        verify_detail: None,
        revise_attempts: 0,
        last_finding_fingerprint: None,
    });
    fx.svc
        .repository()
        .save_authoring_run(run_rec, ch_recs, sc_recs, cp_recs)
        .await
        .unwrap();

    let revise_handoff_res = fx
        .router
        .handle_authoring_execute_next_with_seam(
            spindle_core::models::AuthoringExecuteNextInput {
                project_id: fx.project_id.clone(),
                run_id: Some(fx.run_id.clone()),
                mode: None,
            },
            || async {
                let staged = fx
                    .svc
                    .repository()
                    .stage_plan_amendment(
                        spindle_adapters::sqlite::repository::StagePlanAmendmentParams {
                            project_id: fx.project_id.clone(),
                            branch_id: branch.id.clone(),
                            source_chapter: 1,
                            book_number: 1,
                            authoring_run_id: Some(fx.run_id.clone()),
                            amendment_class: "scene_replace".to_string(),
                            target_chapter: Some(2),
                            payload: serde_json::json!({
                                "scene_order": 1,
                                "summary": "Mara reaches the amended relay bunker in chapter 2",
                                "purpose": "amended_chapter_two_opening",
                                "character_ids": []
                            }),
                            rationale: "Interleave amendment during ReviseScene handoff issuance"
                                .to_string(),
                            confidence: "high".to_string(),
                        },
                    )
                    .await
                    .unwrap();
                let decide_out = fx
                    .svc
                    .decide_plan_amendments(spindle_core::models::DecidePlanAmendmentsInput {
                        project_id: fx.project_id.clone(),
                        decisions: vec![spindle_core::models::PlanAmendmentDecisionInput {
                            amendment_id: staged.id,
                            action: "apply".to_string(),
                            edit: None,
                            note: None,
                        }],
                        decided_by: Some("operator".to_string()),
                    })
                    .await
                    .unwrap();
                assert_eq!(decide_out.applied_count, 1);
            },
        )
        .await
        .expect("ReviseScene handoff should reload and succeed after concurrent amendment");
    assert_eq!(revise_handoff_res.executed_action, "none");
    assert!(
        revise_handoff_res
            .message
            .contains("Host revision required for scene 1.1"),
        "{revise_handoff_res:?}"
    );

    let (_, _, scenes_after_revise_handoff, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let ch1_sc1_revise = scenes_after_revise_handoff
        .iter()
        .find(|sc| sc.chapter_number == 1 && sc.scene_order == 1)
        .unwrap();
    assert_eq!(
        ch1_sc1_revise
            .draft_diagnostics
            .as_ref()
            .and_then(|d| d.get("handoff_plan_revision"))
            .and_then(|v| v.as_i64()),
        Some(2),
        "ReviseScene handoff must stamp current chapter 1 plan_revision (2)"
    );
    let ch2_sc1_after_revise = scenes_after_revise_handoff
        .iter()
        .find(|sc| sc.chapter_number == 2 && sc.scene_order == 1)
        .unwrap();
    assert_eq!(
        ch2_sc1_after_revise.scene_artifact_path.as_deref(),
        Some("scenes/chapter-0002/scene-001-r1.json"),
        "ReviseScene handoff must reload snapshot and preserve concurrently reseeded chapter 2 manifest"
    );

    auto_shutdown(fx).await;
}

async fn planning_call(
    router: &crate::tools::ToolRouter,
    name: &str,
    arguments: serde_json::Value,
) -> serde_json::Value {
    let result = router
        .call_tool(name, Some(arguments.as_object().unwrap()))
        .await
        .unwrap();
    assert_ne!(
        result.is_error,
        Some(true),
        "tool {name} failed: {:?}",
        result.structured_content
    );
    result
        .structured_content
        .expect("structured planning result")
}

async fn planning_advance_and_accept(
    router: &crate::tools::ToolRouter,
    session_id: &str,
    level: &str,
    artifact: serde_json::Value,
    retry_key: &str,
    target_range: Option<serde_json::Value>,
) -> serde_json::Value {
    let mut advance = serde_json::json!({
        "session_id": session_id,
        "action": "stage_host_artifact",
        "level": level,
        "host_artifact": artifact,
        "retry_key": retry_key,
    });
    if let Some(target_range) = target_range {
        advance["target_range"] = target_range;
    }
    let advanced = planning_call(router, "planning_advance", advance).await;
    let proposal = &advanced["advance"]["proposal"];
    assert_eq!(advanced["advance"]["outcome"], "staged", "{advanced}");
    assert_eq!(proposal["level"], level);
    assert_eq!(proposal["status"], "staged", "{advanced}");

    let decided = planning_call(
        router,
        "planning_decide",
        serde_json::json!({
            "session_id": session_id,
            "action": "decide",
            "decision": "accept",
            "expected_hashes": {
                proposal["proposal_id"].as_str().unwrap(): proposal["payload_hash"].as_str().unwrap(),
            },
            "actor": "author:test",
            "note": "Author approved the staged planning level.",
        }),
    )
    .await;
    assert_eq!(decided["decided"][0]["status"], "applied", "{decided}");
    decided
}

// Scenario brief used by the new-book entry flow: a harbor mystery with one
// POV character, one location, one world rule, a planted promise, and a
// two-chapter / four-scene near horizon.
fn planning_entry_series_artifact() -> serde_json::Value {
    serde_json::json!({
        "schema_version": 1,
        "level": "series_arc",
        "rationale": "Seed the mystery, promise schedule and arc before chapter planning.",
        "target_range": {"book_number": 1, "chapter_start": 1, "chapter_end": 2, "scenes_per_chapter": 2},
        "operations": [
            {"output_ref": "theme:truth", "operation": {"operation": "create_theme", "input": {
                "theme_statement": "Truth requires risk",
                "thesis_antithesis": "Safety versus honesty",
                "introduction_point": {"book_number": 1, "chapter_number": 1, "scene_order": 1},
                "resolution_point": {"book_number": 1, "chapter_number": 2, "scene_order": 2}
            }}},
            {"output_ref": "conflict:harbor", "operation": {"operation": "create_conflict", "input": {
                "name": "The impossible bell",
                "conflict_type": "mystery",
                "stakes": "Harbor safety",
                "escalation_stages": ["clue", "confrontation"]
            }}},
            {"output_ref": "plot:main", "operation": {"operation": "create_plot_line", "input": {
                "name": "Find the bell ringer",
                "plot_type": "main",
                "summary": "Trace the signal cable",
                "connected_theme_ids": [{"kind": "proposal_ref", "value": "theme:truth"}],
                "connected_conflict_ids": [{"kind": "proposal_ref", "value": "conflict:harbor"}]
            }}},
            {"output_ref": "promise:bell", "operation": {"operation": "create_narrative_promise", "input": {
                "promise_type": "mystery",
                "description": "Who rang the clapperless bell?",
                "planted_at": {"book_number": 1, "chapter_number": 1, "scene_order": 1},
                "planned_payoff": {"book_number": 1, "chapter_number": 2, "scene_order": 2}
            }}},
            {"output_ref": "arc:mara", "operation": {"operation": "create_character_arc", "input": {
                "character_id": {"kind": "proposal_ref", "value": "cast:mara"},
                "arc_type": "growth",
                "starting_state": "Guarded",
                "ending_state": "Resolute",
                "thematic_purpose": "Risk the truth",
                "connected_theme_ids": [{"kind": "proposal_ref", "value": "theme:truth"}],
                "milestones": [
                    {"label": "Inspect the bell", "description": "Mara climbs the lantern tower", "placement": {"book_number": 1, "chapter_number": 1, "scene_order": 2}},
                    {"label": "Ring the signal", "description": "Mara exposes the forged logbook", "placement": {"book_number": 1, "chapter_number": 2, "scene_order": 2}}
                ]
            }}},
            {"output_ref": "pacing:series", "operation": {"operation": "create_pacing_config", "input": {
                "total_planned_books": 2,
                "avg_chapters_per_book": 2,
                "avg_scenes_per_chapter": 2,
                "tension_model": "rising"
            }}},
            {"output_ref": "pacing:curve_1", "operation": {"operation": "create_pacing_curve", "input": {
                "book_number": 1,
                "act_breakpoints": {"first": 0.25, "second": 0.75},
                "scene_type_density": {"action": 0.5, "sequel": 0.5},
                "intensity_points": [{"position": 0.0, "intensity": 0.2}, {"position": 1.0, "intensity": 0.8}]
            }}}
        ],
        "schedule": {"promise_events": [
            {"promise_ref": {"kind": "proposal_ref", "value": "promise:bell"}, "action": "plant", "placement": {"book_number": 1, "chapter_number": 1, "scene_order": 1}},
            {"promise_ref": {"kind": "proposal_ref", "value": "promise:bell"}, "action": "payoff", "placement": {"book_number": 1, "chapter_number": 2, "scene_order": 2}}
        ]}
    })
}

fn planning_entry_scene_artifact() -> serde_json::Value {
    let scenes = serde_json::json!([
        {"scene_order": 1, "summary": "Mara hears the bronze bell.", "beat_structure": ["hook", "turn"], "character_ids": [{"kind": "proposal_ref", "value": "cast:mara"}], "location_id": {"kind": "proposal_ref", "value": "loc:watchtower"}, "content_rating": "general", "purpose": "Plant the impossible bell mystery"},
        {"scene_order": 2, "summary": "Mara climbs to the lantern room.", "beat_structure": ["escalation", "decision"], "character_ids": [{"kind": "proposal_ref", "value": "cast:mara"}], "location_id": {"kind": "proposal_ref", "value": "loc:watchtower"}, "content_rating": "general", "purpose": "Confirm the bell clapper is missing"}
    ]);
    let mut plans = Vec::new();
    for chapter in 1..=2 {
        let mut chapter_scenes = scenes.clone();
        chapter_scenes[0]["summary"] = serde_json::Value::String(format!(
            "Mara investigates the watchtower clue in chapter {chapter}."
        ));
        chapter_scenes[1]["summary"] = serde_json::Value::String(format!(
            "Mara makes a costly trust decision in chapter {chapter}."
        ));
        plans.push(serde_json::json!({
            "output_ref": format!("plan:ch{chapter}"),
            "operation": {"operation": "plan_chapter", "input": {
                "book_number": 1,
                "chapter_number": chapter,
                "pov_character_id": {"kind": "proposal_ref", "value": "cast:mara"},
                "synopsis": format!("Turn {chapter}: the impossible bell forces a costly choice."),
                "target_theme_ids": [{"kind": "proposal_ref", "value": "theme:truth"}],
                "target_conflict_ids": [{"kind": "proposal_ref", "value": "conflict:harbor"}],
                "target_plot_line_ids": [{"kind": "proposal_ref", "value": "plot:main"}],
                "scenes": chapter_scenes
            }}
        }));
    }
    serde_json::json!({
        "schema_version": 1,
        "level": "scene",
        "rationale": "Complete scene manifests for the two-chapter horizon.",
        "target_range": {"book_number": 1, "chapter_start": 1, "chapter_end": 2, "scenes_per_chapter": 2},
        "operations": plans
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn new_book_agent_entry_reaches_scene_one_one_ready_through_mcp_tools() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use std::sync::Arc;

    let (_tmp, svc) = fresh_service().await;
    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("new-book".to_string()),
        Arc::new(ToolSerializationState::default()),
    );
    assert!(
        router
            .list_tools()
            .iter()
            .any(|tool| tool.name == "planning_begin")
    );

    let begun = planning_call(
        &router,
        "planning_begin",
        serde_json::json!({
            "premise": "A harbor archivist discovers the clapperless bell rings a warning only she can hear.",
            "horizon": {"book_number": 1, "chapter_start": 1, "chapter_end": 2, "scenes_per_chapter": 2},
            "rating_ceiling": "teen"
        }),
    )
    .await;
    let session_id = begun["session"]["session_id"].as_str().unwrap().to_string();
    assert_eq!(begun["resumed"], false);
    assert_eq!(begun["session"]["next_level"], "contract");
    assert_eq!(begun["session"]["policy"]["gates"]["chapter"], "human");
    assert!(svc.list_projects().await.unwrap().projects.is_empty());

    // Contract root: staged first, then explicitly accepted by a human actor.
    let contract = planning_advance_and_accept(
        &router,
        &session_id,
        "contract",
        serde_json::json!({
            "schema_version": 1,
            "level": "contract",
            "rationale": "Review the reader promise before creating the project.",
            "operations": [{
                "output_ref": "project:root",
                "operation": {"operation": "create_project", "input": {
                    "name": "The Clapperless Bell",
                    "project_type": "novel",
                    "genre": "mystery",
                    "reader_contract": {
                        "promise": "A fair-play mystery that earns its final bell.",
                        "style_notes": ["Close third person", "Sensory coastal detail"],
                        "boundaries": ["No on-page harm to children"]
                    }
                }}
            }]
        }),
        "entry-contract",
        None,
    )
    .await;
    let project_id = contract["session"]["project_id"]
        .as_str()
        .expect("contract acceptance attaches a project")
        .to_string();
    assert!(!svc.list_projects().await.unwrap().projects.is_empty());

    planning_advance_and_accept(
        &router,
        &session_id,
        "cast_world",
        serde_json::json!({
            "schema_version": 1,
            "level": "cast_world",
            "rationale": "Minimal cast and world needed for the near horizon.",
            "operations": [
                {"output_ref": "cast:mara", "operation": {"operation": "create_character", "input": {
                    "name": "Mara", "summary": "Harbor archivist", "role": "protagonist"
                }}},
                {"output_ref": "loc:watchtower", "operation": {"operation": "create_location", "input": {
                    "name": "Watchtower", "kind": "building", "summary": "Tidal signal tower"
                }}},
                {"output_ref": "rule:tides", "operation": {"operation": "create_world_rule", "input": {
                    "rule_name": "Harbor tides", "rule_type": "physics", "description": "The tidal gate opens at dawn"
                }}}
            ]
        }),
        "entry-cast",
        None,
    )
    .await;

    let range = serde_json::json!({"book_number": 1, "chapter_start": 1, "chapter_end": 2, "scenes_per_chapter": 2});
    planning_advance_and_accept(
        &router,
        &session_id,
        "series_arc",
        planning_entry_series_artifact(),
        "entry-series",
        Some(range.clone()),
    )
    .await;

    planning_advance_and_accept(
        &router,
        &session_id,
        "book",
        serde_json::json!({
            "schema_version": 1,
            "level": "book",
            "rationale": "Coarse book destination for the near horizon.",
            "operations": [{
                "output_ref": "outline:book",
                "operation": {"operation": "set_book_outline", "input": {
                    "book_id": {"kind": "proposal_ref", "value": "project:root:book"},
                    "book_number": 1,
                    "content": "Mara uncovers the signal conspiracy at the watchtower."
                }}
            }]
        }),
        "entry-book",
        None,
    )
    .await;

    // Mixed policy check: a staged Chapter proposal is human-gated even when
    // Scene detail is delegated. Status must report the pending proposal's gate.
    planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "set_policy",
            "policy": {"gates": {"chapter": "human", "scene": "delegate_if_valid"}, "policy_id": "detail", "policy_version": 1},
            "policy_actor": "author:test",
            "policy_note": "Delegate scene detail but keep chapter review human."
        }),
    )
    .await;
    let chapter_advance = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "stage_host_artifact",
            "level": "chapter",
            "host_artifact": {
                "schema_version": 1,
                "level": "chapter",
                "rationale": "Two causal chapter turns for the near horizon.",
                "target_range": range,
                "operations": [
                    {"output_ref": "chapter:1", "operation": {"operation": "create_chapter", "input": {
                        "book_id": {"kind": "proposal_ref", "value": "project:root:book"},
                        "book_number": 1, "chapter_number": 1, "title": "The First Watch"
                    }}},
                    {"output_ref": "outline:chapter:1", "operation": {"operation": "set_chapter_outline", "input": {
                        "entity_id": {"kind": "proposal_ref", "value": "chapter:1"},
                        "book_number": 1, "chapter_number": 1,
                        "content": "Mara hears the impossible bell.",
                        "beats": [{"order": 1, "summary": "Hear the bell", "status": "planned"}]
                    }}},
                    {"output_ref": "chapter:2", "operation": {"operation": "create_chapter", "input": {
                        "book_id": {"kind": "proposal_ref", "value": "project:root:book"},
                        "book_number": 1, "chapter_number": 2, "title": "The Second Watch"
                    }}},
                    {"output_ref": "outline:chapter:2", "operation": {"operation": "set_chapter_outline", "input": {
                        "entity_id": {"kind": "proposal_ref", "value": "chapter:2"},
                        "book_number": 1, "chapter_number": 2,
                        "content": "Mara decodes the bell's logbook.",
                        "beats": [{"order": 1, "summary": "Decode the logbook", "status": "planned"}]
                    }}}
                ]
            },
            "retry_key": "entry-chapter",
            "target_range": range
        }),
    )
    .await;
    assert_eq!(chapter_advance["advance"]["proposal"]["status"], "staged");
    let chapter_status = planning_call(
        &router,
        "planning_status",
        serde_json::json!({"session_id": session_id, "include_readiness": false}),
    )
    .await;
    assert_eq!(
        chapter_status["gate"], "human",
        "status must report the staged Chapter gate, not the next Scene gate: {chapter_status}"
    );
    // Restore all-human gates before accepting the staged chapter so the
    // remaining Scene level stays a reviewed proposal in this test.
    planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "set_policy",
            "policy": {},
            "policy_actor": "author:test",
            "policy_note": "Return every remaining level to human review."
        }),
    )
    .await;
    planning_call(
        &router,
        "planning_decide",
        serde_json::json!({
            "session_id": session_id,
            "action": "decide",
            "decision": "accept",
            "expected_hashes": {
                chapter_advance["advance"]["proposal"]["proposal_id"].as_str().unwrap():
                chapter_advance["advance"]["proposal"]["payload_hash"].as_str().unwrap()
            },
            "actor": "author:test",
            "note": "Approve the two-chapter horizon."
        }),
    )
    .await;

    planning_advance_and_accept(
        &router,
        &session_id,
        "scene",
        planning_entry_scene_artifact(),
        "entry-scene",
        Some(range.clone()),
    )
    .await;

    let status = planning_call(
        &router,
        "planning_status",
        serde_json::json!({"session_id": session_id, "include_readiness": true}),
    )
    .await;
    assert_eq!(status["session"]["session_id"], session_id);
    assert_eq!(status["session"]["project_id"], project_id);
    assert_eq!(status["readiness"]["ready_to_draft"], true, "{status}");
    assert_eq!(status["readiness"]["planner_checks_passed"], true);
    assert_eq!(status["readiness"]["stale_projection"], false);
    assert_eq!(
        status["readiness"]["prepare_run"]["ready_to_draft"], true,
        "{status}"
    );

    let prepared = planning_call(
        &router,
        "planning_decide",
        serde_json::json!({
            "session_id": session_id,
            "action": "prepare_authoring_run",
            "target_range": range,
        }),
    )
    .await;
    assert_eq!(prepared["action"], "prepare_authoring_run");
    assert_eq!(prepared["readiness"]["ready_to_draft"], true, "{prepared}");
    assert_eq!(prepared["readiness"]["prepare_run"]["book_number"], 1);
    assert_eq!(prepared["readiness"]["prepare_run"]["start_chapter"], 1);
    assert_eq!(prepared["readiness"]["prepare_run"]["end_chapter"], 2);

    // The planning entry path never creates prose: chapter 1 scene 1 has a
    // complete plan but no saved draft.
    let chapter_plan = svc
        .repository()
        .list_chapter_plans_by_project(&project_id)
        .await
        .unwrap()
        .into_iter()
        .find(|plan| plan.book_number == 1 && plan.chapter_number == 1)
        .expect("chapter 1 plan");
    assert_eq!(chapter_plan.scenes.len(), 2);
    let scenes = svc
        .repository()
        .list_scenes_resolved_for_branch(
            &project_id,
            &svc.repository()
                .get_active_branch(&project_id)
                .await
                .unwrap()
                .id,
        )
        .await
        .unwrap();
    assert!(
        scenes.is_empty(),
        "planning must not save scene drafts; found {} prose scenes",
        scenes.len()
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn planning_status_reconnects_to_active_and_stale_sessions_through_mcp_tools() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::planning::PlanningSession;
    use std::sync::Arc;

    let (_tmp, svc) = fresh_service().await;
    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("new-book".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let begun = planning_call(
        &router,
        "planning_begin",
        serde_json::json!({
            "premise": "A cartographer maps a city that rearranges itself each night."
        }),
    )
    .await;
    let session_id = begun["session"]["session_id"].as_str().unwrap().to_string();

    let contract_artifact = serde_json::json!({
        "schema_version": 1,
        "level": "contract",
        "rationale": "Author must review the premise contract.",
        "operations": [{
            "output_ref": "project:root",
            "operation": {"operation": "create_project", "input": {
                "name": "The Night City",
                "project_type": "novel",
                "genre": "fantasy",
                "reader_contract": {"promise": "Every street is a choice.", "style_notes": [], "boundaries": []}
            }}
        }]
    });
    let advanced = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "stage_host_artifact",
            "level": "contract",
            "host_artifact": contract_artifact.clone(),
            "retry_key": "reconnect-contract"
        }),
    )
    .await;
    assert_eq!(advanced["advance"]["proposal"]["status"], "staged");
    let payload_hash = advanced["advance"]["proposal"]["payload_hash"]
        .as_str()
        .unwrap()
        .to_string();
    let proposal_id = advanced["advance"]["proposal"]["proposal_id"]
        .as_str()
        .unwrap()
        .to_string();

    // Reconnect with no session id: the staged gate decision must be surfaced.
    let awaiting = planning_call(
        &router,
        "planning_status",
        serde_json::json!({"include_readiness": false}),
    )
    .await;
    assert_eq!(awaiting["sessions"][0]["session_id"], session_id);
    assert_eq!(awaiting["session"]["session_id"], session_id);
    assert_eq!(awaiting["gate"], "human");
    assert_eq!(awaiting["proposals"][0]["status"], "staged");
    assert!(
        awaiting["next_action"]
            .as_str()
            .unwrap()
            .contains("planning_decide"),
        "{awaiting}"
    );
    assert!(
        awaiting["reconnect_hint"]
            .as_str()
            .unwrap()
            .contains(&session_id),
        "{awaiting}"
    );

    // Revise is an explicit supersede so a replacement can be staged at the
    // same level; the superseded proposal is never edited under its hash.
    let revised = planning_call(
        &router,
        "planning_decide",
        serde_json::json!({
            "session_id": session_id,
            "action": "revise",
            "expected_hashes": {proposal_id.clone(): payload_hash},
            "actor": "author:test",
            "note": "Revise the contract wording before approval."
        }),
    )
    .await;
    assert_eq!(revised["decided"][0]["status"], "superseded", "{revised}");
    assert!(
        revised["next_action"]
            .as_str()
            .unwrap()
            .contains("planning_advance"),
        "{revised}"
    );

    // Resuming with a revised premise is an explicit intent change: it is
    // persisted and reaches the replacement prompt, and staged work under the
    // old intent cannot be accepted.
    let resume = planning_call(
        &router,
        "planning_begin",
        serde_json::json!({
            "session_id": session_id,
            "premise": "A cartographer maps a city that rearranges itself each night, and the map remembers."
        }),
    )
    .await;
    assert_eq!(resume["resumed"], true, "{resume}");
    assert!(
        resume["session"]["premise_preview"]
            .as_str()
            .unwrap()
            .contains("map remembers"),
        "{resume}"
    );

    // The replacement generation must carry both the revised premise and the
    // author's revision feedback; no route is configured, so this returns the
    // exact host prompt for inspection.
    let regenerated = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "generate",
            "level": "contract",
            "retry_key": "reconnect-regenerate-contract"
        }),
    )
    .await;
    assert_eq!(
        regenerated["advance"]["outcome"], "needs_route",
        "{regenerated}"
    );
    let prompt = regenerated["advance"]["host_request"]["user_prompt"]
        .as_str()
        .unwrap();
    assert!(prompt.contains("map remembers"), "{prompt}");
    assert!(
        prompt.contains("Revise the contract wording before approval."),
        "revision feedback missing from replacement prompt: {prompt}"
    );

    // Stage and accept the replacement root so the session attaches, then mark
    // the projection stale exactly as an overlapping amendment reconciliation
    // would.
    let replacement = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "stage_host_artifact",
            "level": "contract",
            "host_artifact": contract_artifact.clone(),
            "retry_key": "reconnect-contract-revised"
        }),
    )
    .await;
    let replacement_id = replacement["advance"]["proposal"]["proposal_id"]
        .as_str()
        .unwrap()
        .to_string();
    let replacement_hash = replacement["advance"]["proposal"]["payload_hash"]
        .as_str()
        .unwrap()
        .to_string();
    planning_call(
        &router,
        "planning_decide",
        serde_json::json!({
            "session_id": session_id,
            "action": "decide",
            "decision": "accept",
            "expected_hashes": {replacement_id: replacement_hash},
            "actor": "author:test",
            "note": "Approve the revised premise contract."
        }),
    )
    .await;

    let mut session = svc.get_planning_session(&session_id).await.unwrap();
    session.projection_stale = true;
    session.stale_reason =
        Some("A future-chapter amendment overlapped the staged outline.".to_string());
    let data = serde_json::to_string(&session).unwrap();
    let sql = format!(
        "UPDATE planning_session SET data='{}' WHERE id='{}'",
        data.replace('\'', "''"),
        session_id.replace('\'', "''")
    );
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(&sql, [])?;
            Ok(())
        })
        .await
        .unwrap();

    let stale: PlanningSession = svc.get_planning_session(&session_id).await.unwrap();
    assert!(stale.projection_stale);

    let reconnected = planning_call(
        &router,
        "planning_status",
        serde_json::json!({"include_readiness": false}),
    )
    .await;
    assert_eq!(reconnected["session"]["projection_stale"], true);
    assert_eq!(
        reconnected["session"]["stale_reason"],
        "A future-chapter amendment overlapped the staged outline."
    );
    assert!(
        reconnected["next_action"]
            .as_str()
            .unwrap()
            .contains("stale planning projection"),
        "{reconnected}"
    );

    // A durable session must remain reachable after the host switches its
    // active project; session IDs are explicit and do not inherit a mismatched
    // project default.
    let other = svc
        .create_project(CreateProjectInput {
            name: "Another Project".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "A separate promise.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    planning_call(
        &router,
        "set_active_project",
        serde_json::json!({"project_id": other.project_id}),
    )
    .await;
    let cross_project = planning_call(
        &router,
        "planning_status",
        serde_json::json!({"session_id": session_id, "include_readiness": false}),
    )
    .await;
    assert_eq!(cross_project["session"]["session_id"], session_id);
    assert_ne!(
        cross_project["session"]["project_id"],
        serde_json::Value::String(other.project_id)
    );
}

/// Phase F disposable release smoke. Uses a temporary database/data directory
/// and deterministic fixture artifacts: blank project, human-accepted roots,
/// explicitly delegated chapter/scene detail, a real readiness report, and a
/// host-authored scene 1.1 draft through the MCP tool boundary. Fixture drafting
/// proves wiring, not prose or plan quality.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn phase_f_disposable_smoke_blank_project_to_scene_one_one_draft() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use std::sync::Arc;

    let (_tmp, svc) = fresh_service().await;
    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        None,
        Arc::new(ToolSerializationState::default()),
    );
    let range = serde_json::json!({
        "book_number": 1,
        "chapter_start": 1,
        "chapter_end": 1,
        "scenes_per_chapter": 1
    });
    let begun = planning_call(
        &router,
        "planning_begin",
        serde_json::json!({
            "premise": "A night archivist discovers the harbor bell rings only when a promise is broken.",
            "horizon": range,
            "rating_ceiling": "teen"
        }),
    )
    .await;
    let session_id = begun["session"]["session_id"].as_str().unwrap().to_string();

    // Staging the contract must not create a project or any bible row.
    let contract = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "stage_host_artifact",
            "level": "contract",
            "host_artifact": {
                "schema_version": 1,
                "level": "contract",
                "rationale": "A human must approve the premise before any project is created.",
                "operations": [{
                    "output_ref": "project:root",
                    "operation": {"operation": "create_project", "input": {
                        "name": "The Bell Archive",
                        "project_type": "novel",
                        "genre": "mystery",
                        "reader_contract": {
                            "promise": "A fair-play mystery about promises the harbor cannot keep.",
                            "style_notes": ["Close third person", "Coastal sensory detail"],
                            "boundaries": ["No harm to children"]
                        }
                    }}
                }]
            },
            "retry_key": "phase-f-contract"
        }),
    )
    .await;
    assert_eq!(contract["advance"]["proposal"]["status"], "staged");
    assert!(
        svc.list_projects().await.unwrap().projects.is_empty(),
        "staging must not create a project"
    );
    let contract_id = contract["advance"]["proposal"]["proposal_id"]
        .as_str()
        .unwrap()
        .to_string();
    let contract_hash = contract["advance"]["proposal"]["payload_hash"]
        .as_str()
        .unwrap()
        .to_string();
    planning_call(
        &router,
        "planning_decide",
        serde_json::json!({
            "session_id": session_id,
            "action": "decide",
            "decision": "accept",
            "expected_hashes": {contract_id: contract_hash},
            "actor": "author:test",
            "note": "Approve the premise and reader contract."
        }),
    )
    .await;

    planning_advance_and_accept(
        &router,
        &session_id,
        "cast_world",
        serde_json::json!({
            "schema_version": 1,
            "level": "cast_world",
            "rationale": "Minimal cast and place for the opening chapter.",
            "operations": [
                {"output_ref": "cast:mara", "operation": {"operation": "create_character", "input": {
                    "name": "Mara", "summary": "Night archivist", "role": "protagonist"
                }}},
                {"output_ref": "loc:watchtower", "operation": {"operation": "create_location", "input": {
                    "name": "Watchtower", "kind": "building", "summary": "Tidal signal tower"
                }}}
            ]
        }),
        "phase-f-cast",
        None,
    )
    .await;

    planning_advance_and_accept(
        &router,
        &session_id,
        "series_arc",
        serde_json::json!({
            "schema_version": 1,
            "level": "series_arc",
            "rationale": "One causal arc and pacing promise for the opening horizon.",
            "target_range": range,
            "operations": [
                {"output_ref": "theme:truth", "operation": {"operation": "create_theme", "input": {
                    "theme_statement": "Truth requires risk",
                    "thesis_antithesis": "Safety versus honesty",
                    "introduction_point": {"book_number": 1, "chapter_number": 1, "scene_order": 1},
                    "resolution_point": {"book_number": 1, "chapter_number": 1, "scene_order": 1}
                }}},
                {"output_ref": "conflict:bell", "operation": {"operation": "create_conflict", "input": {
                    "name": "The broken promise bell",
                    "conflict_type": "mystery",
                    "stakes": "The harbor's evacuation"
                }}},
                {"output_ref": "plot:bell", "operation": {"operation": "create_plot_line", "input": {
                    "name": "Find who broke the promise",
                    "plot_type": "main",
                    "summary": "Trace the bell rope and the missing promise",
                    "connected_theme_ids": [{"kind": "proposal_ref", "value": "theme:truth"}],
                    "connected_conflict_ids": [{"kind": "proposal_ref", "value": "conflict:bell"}]
                }}},
                {"output_ref": "arc:mara", "operation": {"operation": "create_character_arc", "input": {
                    "character_id": {"kind": "proposal_ref", "value": "cast:mara"},
                    "arc_type": "growth",
                    "starting_state": "Guarded",
                    "ending_state": "Committed",
                    "thematic_purpose": "Risk the truth",
                    "connected_theme_ids": [{"kind": "proposal_ref", "value": "theme:truth"}],
                    "milestones": [{
                        "label": "Ring the bell",
                        "description": "Mara rings the signal knowingly",
                        "placement": {"book_number": 1, "chapter_number": 1, "scene_order": 1}
                    }]
                }}},
                {"output_ref": "pacing:series", "operation": {"operation": "create_pacing_config", "input": {
                    "total_planned_books": 1,
                    "avg_chapters_per_book": 1,
                    "avg_scenes_per_chapter": 1,
                    "tension_model": "rising"
                }}},
                {"output_ref": "pacing:curve", "operation": {"operation": "create_pacing_curve", "input": {
                    "book_number": 1,
                    "act_breakpoints": {"first": 0.5},
                    "scene_type_density": {"action": 1.0},
                    "intensity_points": [{"position": 0.0, "intensity": 0.6}]
                }}}
            ],
            "schedule": {
                "pov_plan": [{
                    "book_number": 1,
                    "chapter_number": 1,
                    "pov_character_id": {"kind": "proposal_ref", "value": "cast:mara"}
                }],
                "intensity_targets": [{
                    "book_number": 1,
                    "chapter_number": 1,
                    "target_intensity": 0.6
                }]
            }
        }),
        "phase-f-series",
        Some(range.clone()),
    )
    .await;

    planning_advance_and_accept(
        &router,
        &session_id,
        "book",
        serde_json::json!({
            "schema_version": 1,
            "level": "book",
            "rationale": "Coarse book destination for the opening horizon.",
            "operations": [{
                "output_ref": "outline:book",
                "operation": {"operation": "set_book_outline", "input": {
                    "book_id": {"kind": "proposal_ref", "value": "project:root:book"},
                    "book_number": 1,
                    "content": "Mara traces the broken promise to the watchtower bell."
                }}
            }]
        }),
        "phase-f-book",
        None,
    )
    .await;

    // Explicitly delegate chapter and scene detail only after every root is
    // human-accepted. Zero findings and zero author questions are required.
    let policy = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "set_policy",
            "policy": {
                "gates": {"chapter": "delegate_if_valid", "scene": "delegate_if_valid"},
                "policy_id": "phase-f-detail",
                "policy_version": 1,
                "max_advisory_findings": 0
            },
            "policy_actor": "author:test",
            "policy_note": "Delegate only structural chapter and scene acceptance after the roots."
        }),
    )
    .await;
    let delegated_actor = policy["session"]["policy"]["policy_id"]
        .as_str()
        .unwrap()
        .to_string();
    assert_eq!(delegated_actor, "phase-f-detail");

    let chapter = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "stage_host_artifact",
            "level": "chapter",
            "host_artifact": {
                "schema_version": 1,
                "level": "chapter",
                "rationale": "One opening chapter with a causal turn.",
                "target_range": range,
                "operations": [
                    {"output_ref": "chapter:1", "operation": {"operation": "create_chapter", "input": {
                        "book_id": {"kind": "proposal_ref", "value": "project:root:book"},
                        "book_number": 1, "chapter_number": 1, "title": "The Broken Promise"
                    }}},
                    {"output_ref": "outline:chapter:1", "operation": {"operation": "set_chapter_outline", "input": {
                        "entity_id": {"kind": "proposal_ref", "value": "chapter:1"},
                        "book_number": 1, "chapter_number": 1,
                        "content": "Mara hears the bell and finds the cut rope.",
                        "beats": [{"order": 1, "summary": "Hear the bell", "status": "planned"}]
                    }}}
                ]
            },
            "retry_key": "phase-f-chapter",
            "target_range": range
        }),
    )
    .await;
    assert_eq!(
        chapter["advance"]["proposal"]["status"], "applied",
        "delegated chapter detail must apply only after validation: {chapter}"
    );
    assert_eq!(
        chapter["advance"]["proposal"]["decided_by"],
        "policy:phase-f-detail:1"
    );

    let scene = planning_call(
        &router,
        "planning_advance",
        serde_json::json!({
            "session_id": session_id,
            "action": "stage_host_artifact",
            "level": "scene",
            "host_artifact": {
                "schema_version": 1,
                "level": "scene",
                "rationale": "A complete opening scene packet.",
                "target_range": range,
                "operations": [{
                    "output_ref": "plan:ch1",
                    "operation": {"operation": "plan_chapter", "input": {
                        "book_number": 1,
                        "chapter_number": 1,
                        "pov_character_id": {"kind": "proposal_ref", "value": "cast:mara"},
                        "synopsis": "Mara hears the broken-promise bell and finds the cut rope.",
                        "target_theme_ids": [{"kind": "proposal_ref", "value": "theme:truth"}],
                        "target_conflict_ids": [{"kind": "proposal_ref", "value": "conflict:bell"}],
                        "target_plot_line_ids": [{"kind": "proposal_ref", "value": "plot:bell"}],
                        "scenes": [{
                            "scene_order": 1,
                            "summary": "Mara hears the bronze bell and finds fresh salt on the cut rope.",
                            "purpose": "Force Mara to choose between the archive and the harbor warning.",
                            "beat_structure": ["hook", "turn"],
                            "character_ids": [{"kind": "proposal_ref", "value": "cast:mara"}],
                            "location_id": {"kind": "proposal_ref", "value": "loc:watchtower"},
                            "content_rating": "general"
                        }]
                    }}
                }]
            },
            "retry_key": "phase-f-scene",
            "target_range": range
        }),
    )
    .await;
    assert_eq!(
        scene["advance"]["proposal"]["status"], "applied",
        "delegated scene detail must apply only after validation: {scene}"
    );
    assert_eq!(
        scene["advance"]["proposal"]["decided_by"],
        "policy:phase-f-detail:1"
    );

    let readiness = planning_call(
        &router,
        "planning_decide",
        serde_json::json!({
            "session_id": session_id,
            "action": "prepare_authoring_run",
            "target_range": range
        }),
    )
    .await;
    assert_eq!(
        readiness["readiness"]["ready_to_draft"], true,
        "{readiness}"
    );
    assert_eq!(
        readiness["readiness"]["prepare_run"]["missing_requirements"],
        serde_json::json!([]),
        "{readiness}"
    );

    let start = planning_call(
        &router,
        "authoring_start_run",
        serde_json::json!({
            "project_id": readiness["session"]["project_id"],
            "book_number": 1,
            "start_chapter": 1,
            "end_chapter": 1,
            "checkpoint_interval": 1,
            "mode": "hybrid",
            "checkpoint_policy": "manual"
        }),
    )
    .await;
    let run_id = start["run_id"].as_str().unwrap().to_string();
    assert!(run_id.starts_with("authoring_run:"), "{start}");

    let host_step = planning_call(
        &router,
        "authoring_execute_next",
        serde_json::json!({"project_id": readiness["session"]["project_id"], "run_id": run_id}),
    )
    .await;
    assert_eq!(host_step["executed_action"], "none");
    assert!(
        host_step["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required for non-explicit scene 1.1"),
        "{host_step}"
    );

    let saved = planning_call(
        &router,
        "authoring_save_scene_draft",
        serde_json::json!({
            "project_id": readiness["session"]["project_id"],
            "run_id": run_id,
            "book_number": 1,
            "chapter_number": 1,
            "scene_order": 1,
            "full_text": "Mara heard the bronze bell before she saw the cut rope. The harbor kept its promises in salt and rope; tonight both were gone.",
            "summary": "Mara hears the bell and finds the cut rope.",
            "content_rating": "general",
            "tone": "hushed",
            "beats": [{"beat_type": "hook", "summary": "The bell rings without a ringer."}],
            "continuity_notes": ["The bell rope is cut and salted."]
        }),
    )
    .await;
    assert_eq!(saved["status"], "saved");
    let scene_id = saved["scene_id"].as_str().unwrap().to_string();
    let stored = svc.repository().get_scene(&scene_id).await.unwrap();
    assert!(stored.full_text.contains("bronze bell"));
    assert_eq!(
        stored.summary,
        "Mara hears the bell and finds the cut rope."
    );

    let commit = planning_call(
        &router,
        "authoring_execute_next",
        serde_json::json!({"project_id": readiness["session"]["project_id"], "run_id": run_id}),
    )
    .await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{commit}"
    );

    let status = planning_call(
        &router,
        "authoring_status",
        serde_json::json!({"project_id": readiness["session"]["project_id"], "run_id": run_id}),
    )
    .await;
    assert_eq!(status["status"], "active", "{status}");
    assert!(
        status["next_action"]
            .as_str()
            .unwrap()
            .contains("annotate beats"),
        "{status}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decoupled_prose_explicit_run_separates_prose_and_extraction_on_cleared_agents() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_adapters::ai::DispatchRecord;
    use spindle_core::models::{ConfigureAgentsInput, ContentRating};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_decoupled_explicit.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let script_path = tmp.path().join("decoupled_mock_agent.py");
    let python_script = r###"#!/usr/bin/env python3
import json
import sys

route = sys.argv[1] if len(sys.argv) > 1 else ""
if len(sys.argv) >= 4 and sys.argv[2] == "--prompt-file":
    with open(sys.argv[3], "r", encoding="utf-8") as handle:
        prompt = handle.read()
elif len(sys.argv) >= 3:
    prompt = sys.argv[2]
else:
    sys.stderr.write("missing prompt argument\n")
    sys.exit(2)

if route == "draft":
    if "## DIRECTOR'S CARD" not in prompt or "raw UTF-8 scene prose" not in prompt:
        sys.stderr.write("decoupled draft prompt missing expected markers\n")
        sys.exit(3)
    print(
        "Heat hummed through the Ash Vault doorway as Mara stepped close enough to taste the ozone on Soren's breath. DECOUPLED_EXPLICIT_PROSE_MARKER\n\n"
        "His hand tightened on her hip while the conduit lattice pulsed red along his collarbone. \"If you drop the seal now, neither of us leaves unchanged,\" she whispered.\n\n"
        "Soren pulled her flush against his chest, skin sliding warm over scarred plate before the lock clicked shut."
    )
elif route == "mine":
    if "DECOUPLED_EXPLICIT_PROSE_MARKER" not in prompt or "Do NOT return or rewrite" not in prompt:
        sys.stderr.write("extraction prompt missing Pass-1 prose or constraint\n")
        sys.exit(4)
    print(json.dumps({
        "summary": "Mara and Soren strike an explicit high-stakes truce inside the Ash Vault.",
        "tone": "charged",
        "character_states": [],
        "canonical_facts": [],
        "relationship_updates": [],
        "beats": [
            {"beat_type": "turn", "summary": "Mara locks the Ash Vault accord with Soren."}
        ],
        "continuity_notes": [
            "Pass-2 extraction succeeded cleanly on explicit mine route."
        ]
    }))
else:
    sys.stderr.write(f"unexpected route dispatch: {route}\n")
    sys.exit(5)
"###;
    std::fs::write(&script_path, python_script).unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    let config_path = tmp.path().join("config.toml");
    let config_content = format!(
        r#"
[[agents]]
id = "safe-extract"
name = "Safe Extract Only"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "teen", "mature"]

[[agents]]
id = "venice-draft"
name = "Venice Explicit Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[agents]]
id = "venice-mine"
name = "Venice Explicit Mine"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[routing]]
route = "extract"
agent = "safe-extract"

[[routing]]
route = "draft"
agent = "venice-draft"
rating = "explicit"

[[routing]]
route = "mine"
agent = "venice-mine"
rating = "explicit"
"#,
        script = script_path.display()
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();
    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Decoupled Explicit Run".into(),
            project_type: "serial".into(),
            genre: "scifi".into(),
            reader_contract: ReaderContract {
                promise: "Raw explicit drafting decoupled from structured continuity extraction."
                    .into(),
                style_notes: vec!["Immediate sensory interiority.".into()],
                boundaries: vec!["No fade-to-black during pivotal confrontations.".into()],
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("charged".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let soren = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Soren".into(),
            summary: "Rival syndicate courier.".into(),
            role: "rival".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("guarded".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Vault".into(),
            kind: "bunker".into(),
            realm: None,
            summary: "Sealed subterranean relay vault.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "Mara and Soren strike an uneasy accord in the Ash Vault.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara seals the Ash Vault accord with Soren.".into(),
            beat_structure: vec!["Confrontation".into(), "Accord".into()],
            character_ids: vec![mara.character_id.clone(), soren.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::Explicit),
            purpose: "intimacy and tactical pact".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
        "mode": "agent",
        "draft_mode": "decoupled_prose"
    });
    let start_val = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "{start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct1 = ct.clone();
    let ct2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct1))
            .with_graceful_shutdown(async move { ct2.cancelled_owned().await })
            .await
            .unwrap();
    });

    let exec_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "mode": "agent",
    });
    let mut executed_actions = Vec::new();
    for _ in 0..10 {
        let res = router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(false), "execute_next error: {res:?}");
        let val = res.structured_content.unwrap();
        let action = val["executed_action"].as_str().unwrap_or("").to_string();
        executed_actions.push(action.clone());
        if action.contains("annotate beats") || val["status"].as_str() == Some("blocked") {
            break;
        }
    }

    let status_val = router
        .call_tool(
            "authoring_status",
            Some(
                serde_json::json!({ "project_id": project.project_id, "run_id": run_id })
                    .as_object()
                    .unwrap(),
            ),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();

    ct.cancel();
    server_handle.await.unwrap();
    crate::remove_addr_file(&data_dir);

    assert!(
        executed_actions
            .iter()
            .any(|a| a.contains("draft book scene")),
        "expected draft step in executed_actions: {executed_actions:?} status={status_val:?}"
    );
    assert!(
        executed_actions
            .iter()
            .any(|a| a.contains("commit scene changes")),
        "expected commit step in executed_actions: {executed_actions:?} status={status_val:?}"
    );
    assert!(
        executed_actions
            .iter()
            .any(|a| a.contains("annotate beats")),
        "expected annotate beats step in executed_actions: {executed_actions:?} status={status_val:?}"
    );

    let scene_id = status_val["chapters"][0]["scenes"][0]["scene_id"]
        .as_str()
        .expect("committed explicit scene_id in status")
        .to_string();
    let stored = svc.repository().get_scene(&scene_id).await.unwrap();
    assert!(
        stored.full_text.contains("DECOUPLED_EXPLICIT_PROSE_MARKER"),
        "expected Pass-1 plain-text prose persisted verbatim, got: {:?}",
        stored.full_text
    );
    assert!(
        !stored.full_text.trim_start().starts_with('{'),
        "Pass-1 plain-text prose must not be stored as JSON: {:?}",
        stored.full_text
    );
    assert_eq!(
        stored.summary,
        "Mara and Soren strike an explicit high-stakes truce inside the Ash Vault."
    );
    assert_eq!(stored.tone.as_deref(), Some("charged"));
    assert_eq!(stored.draft_origin.as_deref(), Some("agent:venice-draft"));

    let beats = svc
        .repository()
        .get_scene_beat_annotation(&stored.branch_id, &stored.id)
        .await
        .unwrap()
        .expect("Pass-2 beats must be persisted");
    assert_eq!(beats.beats.len(), 1);
    assert_eq!(
        beats.beats[0].summary,
        "Mara locks the Ash Vault accord with Soren."
    );

    let dispatches = dispatch_log.lock().expect("dispatch log lock").clone();
    assert!(
        dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { route, agent, prompt, .. }
                if route == "draft"
                    && agent == "venice-draft"
                    && prompt.contains("## DIRECTOR'S CARD")
        )),
        "Pass 1 must dispatch Director's Card prompt to cleared venice-draft agent: {dispatches:?}"
    );
    assert!(
        dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { route, agent, prompt, .. }
                if route == "mine"
                    && agent == "venice-mine"
                    && prompt.contains("DECOUPLED_EXPLICIT_PROSE_MARKER")
        )),
        "Pass 2 must fall back past uncleared extract onto cleared venice-mine agent: {dispatches:?}"
    );
    assert!(
        !dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { route, agent, .. }
                if route == "extract" || agent == "safe-extract"
        )),
        "general-only extract agent must receive 0 dispatches for an Explicit scene: {dispatches:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decoupled_prose_explicit_revise_loop_heals_fade_to_black_on_venice_route() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_adapters::ai::DispatchRecord;
    use spindle_core::models::{ConfigureAgentsInput, ContentRating};
    use std::os::unix::fs::PermissionsExt;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_decoupled_explicit_revise.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    let script_path = tmp.path().join("decoupled_revise_mock_agent.py");
    let python_script = r###"#!/usr/bin/env python3
import json
import sys

route = sys.argv[1] if len(sys.argv) > 1 else ""
if len(sys.argv) >= 4 and sys.argv[2] == "--prompt-file":
    with open(sys.argv[3], "r", encoding="utf-8") as handle:
        prompt = handle.read()
elif len(sys.argv) >= 3:
    prompt = sys.argv[2]
else:
    sys.stderr.write("missing prompt argument\n")
    sys.exit(2)

if route == "draft":
    if "## DIRECTOR'S CARD" not in prompt:
        sys.stderr.write("decoupled draft prompt missing Director's Card\n")
        sys.exit(3)
    if "## Revision directives" in prompt:
        if "ONLY raw UTF-8 scene prose" not in prompt:
            sys.stderr.write("decoupled revise prompt missing raw UTF-8 prose contract\n")
            sys.exit(6)
        if "strict JSON package" in prompt:
            sys.stderr.write("decoupled revise prompt leaked legacy JSON instruction\n")
            sys.exit(7)
        if "fade to black" not in prompt:
            sys.stderr.write("decoupled revise prompt missing fade_to_black_drift finding\n")
            sys.exit(8)
        print(
            "Heat hummed through the Ash Vault doorway as Mara straddled Soren's lap on the crate, tasting ozone and salt on his tongue. HEALED_EXPLICIT_PROSE_MARKER\n\n"
            "His hands gripped her waist hard enough to bruise while the lattice flared crimson against his collar. \"Seal the hatch before the patrol sweeps back,\" she breathed against his throat.\n\n"
            "Skin slid slick and fever-hot as he drove up into her, the blast bolt dropping home just as the alarm claxon shrieked down the corridor!"
        )
    else:
        if "raw UTF-8 scene prose" not in prompt:
            sys.stderr.write("initial decoupled draft prompt missing raw UTF-8 prose contract\n")
            sys.exit(9)
        print(
            "Heat hummed through the Ash Vault doorway as Mara stepped close enough to taste the ozone on Soren's breath.\n\n"
            "His hand tightened on her hip while the conduit lattice pulsed red along his collarbone. \"Lock the bolt,\" she whispered, and the rest of the night blurred until morning.\n\n"
            "Before daylight touched the vent, the relay chimed: \"Breach detected in Sublevel Four!\""
        )
elif route == "mine":
    if "Do NOT return or rewrite" not in prompt or (
        "the rest of the night blurred" not in prompt
        and "HEALED_EXPLICIT_PROSE_MARKER" not in prompt
    ):
        sys.stderr.write("extraction prompt missing Pass-1 prose or constraint\n")
        sys.exit(4)
    if "HEALED_EXPLICIT_PROSE_MARKER" in prompt and "IMPORTANT RETRY CORRECTION" not in prompt:
        print('{"summary": "broken"')
        sys.exit(0)
    print(json.dumps({
        "summary": "Mara and Soren seal the Ash Vault breach under intimate fire.",
        "tone": "charged",
        "character_states": [],
        "canonical_facts": [],
        "relationship_updates": [],
        "beats": [
            {"beat_type": "turn", "summary": "Mara and Soren seal the Ash Vault during the alert."}
        ],
        "continuity_notes": [
            "Extraction completed on explicit mine route."
        ]
    }))
else:
    sys.stderr.write(f"unexpected route dispatch: {route}\n")
    sys.exit(5)
"###;
    std::fs::write(&script_path, python_script).unwrap();
    let mut perms = std::fs::metadata(&script_path).unwrap().permissions();
    perms.set_mode(0o755);
    std::fs::set_permissions(&script_path, perms).unwrap();

    let config_path = tmp.path().join("config.toml");
    let config_content = format!(
        r#"
[[agents]]
id = "safe-extract"
name = "Safe Extract Only"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "teen", "mature"]

[[agents]]
id = "venice-draft"
name = "Venice Explicit Draft"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[agents]]
id = "venice-mine"
name = "Venice Explicit Mine"
provider = "cli"
endpoint = "{script}"
model = "default"
ratings = ["general", "explicit"]

[[routing]]
route = "extract"
agent = "safe-extract"

[[routing]]
route = "draft"
agent = "venice-draft"
rating = "explicit"

[[routing]]
route = "mine"
agent = "venice-mine"
rating = "explicit"
"#,
        script = script_path.display()
    );
    std::fs::write(&config_path, config_content).unwrap();

    let pool = SqlitePool::open(&db_path).await.unwrap();
    let repo =
        Repository::with_model_router(pool.clone(), data_dir.clone(), ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.to_string_lossy().to_string()),
    })
    .unwrap();
    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();

    let project = svc
        .create_project(CreateProjectInput {
            name: "Decoupled Explicit Revise Loop".into(),
            project_type: "serial".into(),
            genre: "scifi".into(),
            reader_contract: ReaderContract {
                promise: "Explicit NSFW sci-fi webseries with raw decoupled drafting.".into(),
                style_notes: vec![
                    "Explicit on-page intimacy with zero fade-to-black.".into(),
                    "End chapters on sharp webseries hooks.".into(),
                ],
                boundaries: vec!["No fade-to-black during pivotal explicit scenes.".into()],
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("charged".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let soren = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Soren".into(),
            summary: "Rival syndicate courier.".into(),
            role: "rival".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("guarded".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let loc = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "Ash Vault".into(),
            kind: "bunker".into(),
            realm: None,
            summary: "Sealed subterranean relay vault.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(mara.character_id.clone()),
        synopsis: "Mara and Soren strike an explicit pact in the Ash Vault.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara seals the Ash Vault accord with Soren.".into(),
            beat_structure: vec!["Confrontation".into(), "Accord".into()],
            character_ids: vec![mara.character_id.clone(), soren.character_id.clone()],
            location_id: Some(loc.location_id.clone()),
            content_rating: Some(ContentRating::Explicit),
            purpose: "intimacy and tactical pact".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_string()),
        Arc::new(ToolSerializationState::default()),
    );

    let start_args = serde_json::json!({
        "project_id": project.project_id,
        "book_number": 1,
        "start_chapter": 1,
        "end_chapter": 1,
        "checkpoint_interval": 1,
        "mode": "agent",
        "draft_mode": "decoupled_prose",
        "max_revise_attempts": 1
    });
    let start_val = router
        .call_tool("authoring_start_run", Some(start_args.as_object().unwrap()))
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(
        start_val["status"].as_str(),
        Some("active"),
        "{start_val:?}"
    );
    let run_id = start_val["run_id"].as_str().unwrap().to_string();

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(&data_dir, addr).unwrap();
    let svc_clone = svc.clone();
    let ct = CancellationToken::new();
    let ct1 = ct.clone();
    let ct2 = ct.clone();
    let server_handle = tokio::spawn(async move {
        axum::serve(listener, crate::http::mcp_router(svc_clone, ct1))
            .with_graceful_shutdown(async move { ct2.cancelled_owned().await })
            .await
            .unwrap();
    });

    let exec_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
        "mode": "agent",
    });
    let mut executed_actions = Vec::new();
    for _ in 0..16 {
        let res = router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(res.is_error, Some(false), "execute_next error: {res:?}");
        let val = res.structured_content.unwrap();
        let action = val["executed_action"].as_str().unwrap_or("").to_string();
        executed_actions.push(action.clone());
        if action.contains("annotate beats") || val["status"].as_str() == Some("blocked") {
            break;
        }
    }

    let status_val = router
        .call_tool(
            "authoring_status",
            Some(
                serde_json::json!({ "project_id": project.project_id, "run_id": run_id })
                    .as_object()
                    .unwrap(),
            ),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();

    ct.cancel();
    server_handle.await.unwrap();
    crate::remove_addr_file(&data_dir);

    for expected in [
        "draft book scene",
        "verify scene",
        "revise scene",
        "commit scene changes",
        "annotate beats",
    ] {
        assert!(
            executed_actions.iter().any(|a| a.contains(expected)),
            "expected `{expected}` step in executed_actions: {executed_actions:?} status={status_val:?}"
        );
    }

    let scene_status = &status_val["chapters"][0]["scenes"][0];
    assert_eq!(
        scene_status["verify_status"].as_str(),
        Some("clean"),
        "healed scene must verify clean: {scene_status:?}"
    );
    assert_eq!(
        scene_status["revise_attempts"].as_i64(),
        Some(1),
        "revise loop should execute once: {scene_status:?}"
    );

    let scene_id = scene_status["scene_id"]
        .as_str()
        .expect("committed explicit scene_id in status")
        .to_string();
    let stored = svc.repository().get_scene(&scene_id).await.unwrap();
    assert!(
        stored.full_text.contains("HEALED_EXPLICIT_PROSE_MARKER"),
        "expected healed Pass-1 prose persisted verbatim, got: {:?}",
        stored.full_text
    );
    assert!(
        !stored.full_text.contains("the rest of the night blurred"),
        "fade-to-black draft text must be replaced by revision: {:?}",
        stored.full_text
    );
    assert!(
        !stored.full_text.trim_start().starts_with('{'),
        "healed prose must not be stored as JSON: {:?}",
        stored.full_text
    );
    assert_eq!(stored.draft_origin.as_deref(), Some("agent:venice-draft"));

    let dispatches = dispatch_log.lock().expect("dispatch log lock").clone();
    let draft_dispatches: Vec<_> = dispatches
        .iter()
        .filter(|r| matches!(r, DispatchRecord::Dispatch { route, agent, .. } if route == "draft" && agent == "venice-draft"))
        .collect();
    assert_eq!(
        draft_dispatches.len(),
        2,
        "expected exactly 2 draft dispatches (initial + revise; Pass-2 repair retry must not re-draft Pass 1): {dispatches:?}"
    );
    assert!(
        draft_dispatches.iter().all(|r| matches!(
            r,
            DispatchRecord::Dispatch { prompt, .. }
                if prompt.contains("Never fade to black")
        )),
        "zero/no fade-to-black project directive must emit 'Never fade to black' genre mandate: {draft_dispatches:?}"
    );
    assert!(
        draft_dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { prompt, .. }
                if !prompt.contains("## Revision directives")
        )),
        "expected initial draft dispatch without revision directives: {draft_dispatches:?}"
    );
    assert!(
        draft_dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { prompt, .. }
                if prompt.contains("## Revision directives")
                    && prompt.contains("ONLY raw UTF-8 scene prose")
                    && prompt.contains("fade to black")
                    && !prompt.contains("strict JSON package")
        )),
        "expected decoupled revise dispatch with raw-prose contract and finding: {draft_dispatches:?}"
    );

    let mine_dispatches: Vec<_> = dispatches
        .iter()
        .filter(|r| matches!(r, DispatchRecord::Dispatch { route, agent, .. } if route == "mine" && agent == "venice-mine"))
        .collect();
    assert_eq!(
        mine_dispatches.len(),
        3,
        "expected 3 extraction dispatches (initial + healed malformed + healed 1-shot repair retry): {dispatches:?}"
    );
    assert!(
        mine_dispatches.iter().all(|r| matches!(
            r,
            DispatchRecord::Dispatch { prompt, .. }
                if prompt.contains(&format!("Mara (id: {}, role: protagonist)", mara.character_id))
                    && prompt.contains(&format!("Soren (id: {}, role: rival)", soren.character_id))
        )),
        "expected named cast roster in every Pass-2 extraction prompt: {mine_dispatches:?}"
    );
    assert!(
        mine_dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { prompt, .. }
                if prompt.contains("HEALED_EXPLICIT_PROSE_MARKER")
                    && prompt.contains("IMPORTANT RETRY CORRECTION")
        )),
        "expected Pass-2 extraction 1-shot repair retry on healed explicit prose: {mine_dispatches:?}"
    );

    assert!(
        !dispatches.iter().any(|r| matches!(
            r,
            DispatchRecord::Dispatch { route, agent, .. }
                if route == "extract" || agent == "safe-extract"
        )),
        "general-only extract agent must receive 0 dispatches for Explicit scene + revise: {dispatches:?}"
    );
}
