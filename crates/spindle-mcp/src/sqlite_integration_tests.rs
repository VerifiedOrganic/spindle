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

mod branch_journeys;
mod host_revision_recovery;
mod import_rewind;
mod reader_retcon;
mod run_recovery;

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

async fn run_artifacts_root(svc: &SqliteSpindleService, run_id: &str) -> std::path::PathBuf {
    let repo = svc.repository();
    let (run, _, _, _) = repo.get_authoring_run(run_id).await.unwrap().unwrap();
    stored_run_artifacts_root(repo.data_dir(), &run.artifacts_dir)
}

fn stored_run_artifacts_root(
    data_dir: &std::path::Path,
    artifacts_dir: &str,
) -> std::path::PathBuf {
    let runtime = spindle_adapters::workspace::runtime_dir(data_dir);
    match artifacts_dir {
        "artifacts" => runtime.join("../artifacts"),
        directory => runtime.join(directory),
    }
}

async fn selected_scene_artifact(
    svc: &SqliteSpindleService,
    run_id: &str,
    chapter: i32,
    order: i32,
) -> std::path::PathBuf {
    let repo = svc.repository();
    let (run, _, scenes, _) = repo.get_authoring_run(run_id).await.unwrap().unwrap();
    let scene = scenes
        .iter()
        .find(|record| record.chapter_number == chapter && record.scene_order == order)
        .unwrap();
    stored_run_artifacts_root(repo.data_dir(), &run.artifacts_dir).join(
        scene
            .scene_artifact_path
            .as_ref()
            .expect("scene generation is selected"),
    )
}

async fn fresh_service() -> (TempDir, SqliteSpindleService) {
    let tmp = TempDir::new().unwrap();
    let pool = SqlitePool::open(&tmp.path().join("test.db")).await.unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::with_model_router(pool, data_dir, ModelRouter::default());
    (tmp, SqliteSpindleService::new(repo))
}

async fn reopen_service(tmp: &TempDir) -> SqliteSpindleService {
    let pool = SqlitePool::open(&tmp.path().join("test.db")).await.unwrap();
    SqliteSpindleService::new(Repository::with_model_router(
        pool,
        tmp.path().join("data"),
        ModelRouter::local_only(),
    ))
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
        generated_for_branch: None,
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
            .is_some_and(|path| path.starts_with("scenes/chapter-0001/scene-001.")
                && path.ends_with(".json"))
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
    let scene_1_artifact_path = selected_scene_artifact(&svc, &run_id, 1, 1).await;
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
    let resaved_path = selected_scene_artifact(&svc, &run_id, 1, 1).await;
    assert_ne!(resaved_path, scene_1_artifact_path);
    let resaved_artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&resaved_path).unwrap()).unwrap();
    assert_eq!(
        std::fs::read(&scene_1_artifact_path).unwrap(),
        serde_json::to_vec_pretty(&committed_artifact).unwrap()
    );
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
    let report_path = run_artifacts_root(&svc2, &run_id).await.join(report_rel);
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
    let report_path = run_artifacts_root(&svc, &run_id).await.join(report_rel);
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
  READER_TAIL=""
  if [ -n "$READER" ]; then
    READER_TAIL=" The porter waited outside with the ledger open and waited for him to sign his name."
  fi
  # Copy any per-scene sentinel the chapter synopsis carries into the prose. This
  # lets a fixture give one chapter DISTINCT committed prose (e.g. to prove an
  # explicit scene's prose is never dispatched to a review route) without the
  # otherwise-identical mock literal aliasing two scenes together. Inert unless a
  # synopsis carries a MOCK_SCENE_* marker.
  SCENE=$(echo "$PROMPT" | grep -oE 'MOCK_SCENE_[A-Z_]+' | head -1)
  cat <<EOF
{
  "full_text": "The grey-eyed stranger crossed the hall. MOCK_CANON_MINE $READER $SCENE as the door swung wide.$READER_TAIL",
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
    mining_run_fixture_with_policy(config_extra_routing, mining_policy, None).await
}

async fn start_mining_server(
    svc: &SqliteSpindleService,
    data_dir: &std::path::Path,
) -> (
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    use tokio_util::sync::CancellationToken;
    // Background HTTP MCP server the harness connects to for the mining step.
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(data_dir, addr).unwrap();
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

    (ct, server_handle)
}

async fn mining_run_fixture_with_policy(
    config_extra_routing: &str,
    mining_policy: Option<&str>,
    checkpoint_policy: Option<&str>,
) -> MiningRunFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;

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
    if let Some(policy) = checkpoint_policy {
        start_args["checkpoint_policy"] = serde_json::Value::String(policy.to_string());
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

    let (ct, server_handle) = start_mining_server(&svc, &data_dir).await;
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

    // The prose revision invalidates the summary. Surface any author's
    // recorded evidence so it can be confirmed again after the change.
    let prior_advance = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1J";
    let reviewed = serde_json::json!({
        "project_id": fx.project_id, "book_number": 1, "chapter_number": 1,
        "summary": "The first pass.", "arc_advances":[prior_advance, "The old notes are private."]
    });
    let saved = fx
        .router
        .call_tool("save_summary", reviewed.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");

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
    let resaved = resaved.structured_content.unwrap();
    let warnings = resaved["save_output"]["pacing_warnings"].to_string();
    assert!(warnings.contains(prior_advance), "{warnings}");
    assert!(!warnings.contains("old notes"));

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
        &std::fs::read_to_string(
            run_artifacts_root(&fx.svc, &fx.run_id)
                .await
                .join(report_rel),
        )
        .unwrap(),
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
async fn verify_run_recovers_a_committed_revision_without_dispatch_or_a_second_write() {
    verify_run_recovers_committed_revision(Some("agent"), false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_agent_revision_recovers_before_default_host_handoff() {
    verify_run_recovers_committed_revision(None, false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_agent_revision_recovers_with_superseded_host_handoff() {
    verify_run_recovers_committed_revision(Some("agent"), true).await;
}

async fn verify_run_recovers_committed_revision(retry_mode: Option<&str>, stale_handoff: bool) {
    let fx = verify_run_fixture(true, Some(1)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let repo = fx.svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].verify_status.as_deref(), Some("findings"));
    let scene_id = rows[0].scene_id.clone().unwrap();
    let old = repo.get_scene(&scene_id).await.unwrap();

    // Abort the receipt after the revision scene, version, and run binding
    // have been written inside the transaction. They must all roll back.
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER a9_refuse_receipt BEFORE INSERT ON draft_save_receipt
             BEGIN SELECT RAISE(ABORT, 'a9 refused revision receipt'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let args = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id, "mode":"agent"});
    let failure = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failure.is_error, Some(true), "{failure:?}");
    assert!(
        format!("{:?}", failure.content).contains("a9 refused revision receipt"),
        "{failure:?}"
    );

    let opened = SqlitePool::open(&fx._tmp.path().join("test_verify.db"))
        .await
        .unwrap();
    let assert_durable = async |tone: &'static str,
                                version_count: i64,
                                receipt_count: i64,
                                attempts: i32| {
        let id = scene_id.clone();
        let run_id = fx.run_id.clone();
        opened.read(move |conn| {
            let saved: (String, i64) = conn.query_row(
                "SELECT tone, (SELECT COUNT(*) FROM scene_version WHERE scene_id = ?1) FROM scene WHERE id = ?1",
                [&id], |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(saved, (tone.to_owned(), version_count));
            let receipts: i64 = conn.query_row("SELECT COUNT(*) FROM draft_save_receipt", [], |row| row.get(0))?;
            assert_eq!(receipts, receipt_count);
            let (pending, spent): (String, i32) = conn.query_row(
                "SELECT phase, revise_attempts FROM authoring_run_scene WHERE authoring_run_id = ?1",
                [&run_id], |row| Ok((row.get(0)?, row.get(1)?)),
            )?;
            assert_eq!(pending, "draft_saved");
            assert_eq!(spent, attempts);
            let provider_calls: i64 = conn.query_row(
                "SELECT COUNT(*) FROM model_call WHERE run_id = ?1 AND route = 'draft'",
                [&run_id], |row| row.get(0),
            )?;
            assert_eq!(provider_calls, 2, "one original draft and one revision generation");
            Ok(())
        }).await.unwrap();
    };
    assert_durable("grim", 0, 0, 0).await;
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().full_text,
        old.full_text
    );
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let staged_path = rows[0].scene_artifact_path.clone().unwrap();
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let staged_bytes = std::fs::read(root.join(&staged_path)).unwrap();
    let staged: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&staged_bytes).unwrap();
    assert!(staged.package.is_some() && staged.save_draft_output.is_none());
    assert!(staged.prompt.contains("## Revision directives"));
    let grant_id = staged.generation_id.unwrap();

    let expiring = grant_id.clone();
    let expires_at = repo
        .pool()
        .write(move |conn| {
            let expires_at = conn.query_row(
                "SELECT expires_at FROM generation_receipt WHERE id = ?1",
                [&expiring],
                |row| row.get::<_, i64>(0),
            )?;
            assert_eq!(
                conn.execute(
                    "UPDATE generation_receipt SET expires_at = 0 WHERE id = ?1",
                    [&expiring]
                )?,
                1
            );
            Ok(expires_at)
        })
        .await
        .unwrap();
    let expired = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(expired.is_error, Some(true), "{expired:?}");
    assert!(
        format!("{:?}", expired.content).contains("revision generation grant expired"),
        "{expired:?}"
    );
    assert_durable("grim", 0, 0, 0).await;
    let renewable_fixture = grant_id.clone();
    repo.pool()
        .write(move |conn| {
            assert_eq!(
                conn.execute(
                    "UPDATE generation_receipt SET expires_at = ?2 WHERE id = ?1",
                    (renewable_fixture, expires_at),
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();

    // Reloading byte-identical settings gives the router a fresh runtime
    // revision but must preserve the staged package's dispatch identity.
    fx.svc
        .configure_agents(spindle_core::models::ConfigureAgentsInput {
            config_path: Some(fx._tmp.path().join("config.toml").display().to_string()),
        })
        .unwrap();

    // The next attempt commits the draft, then loses its final run update.
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "DROP TRIGGER a9_refuse_receipt;
             CREATE TRIGGER a9_interrupt_publication BEFORE INSERT ON authoring_run_scene
             WHEN NEW.revise_attempts = 1
             BEGIN SELECT RAISE(ABORT, 'a9 interrupted revision publication'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let failure = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failure.is_error, Some(true), "{failure:?}");
    assert!(
        format!("{:?}", failure.content).contains("a9 interrupted revision publication"),
        "{failure:?}"
    );
    assert_durable("solemn", 1, 1, 0).await;
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        rows[0].scene_artifact_path.as_deref(),
        Some(staged_path.as_str())
    );
    assert_eq!(
        std::fs::read(root.join(&staged_path)).unwrap(),
        staged_bytes
    );

    repo.pool()
        .write(move |conn| {
            conn.execute_batch("DROP TRIGGER a9_interrupt_publication;")?;
            assert_eq!(
                conn.execute(
                    "UPDATE generation_receipt SET expires_at = 0 WHERE id = ?1",
                    [&grant_id]
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    if stale_handoff {
        // Emulate the durable inputs from a host handoff committed after the
        // agent selected its staged package and before SQLite accepted its save.
        let before = repo
            .list_chapter_plans_by_project(&fx.project_id)
            .await
            .unwrap()
            .remove(0);
        let run_id = fx.run_id.clone();
        let plan_id = before.id.clone();
        let expected_plan_revision = before.plan_revision.unwrap_or(0);
        repo.pool()
            .write(move |conn| {
                assert_eq!(
                    conn.execute(
                        "UPDATE authoring_run_scene SET draft_diagnostics =
                         json_set(COALESCE(draft_diagnostics, '{}'), '$.handoff_plan_revision', ?1)
                     WHERE authoring_run_id = ?2 AND chapter_number = 1 AND scene_order = 1",
                        (expected_plan_revision, run_id),
                    )?,
                    1
                );
                assert_eq!(
                    conn.execute(
                        "UPDATE chapter_plan SET plan_revision = ?1 WHERE id = ?2",
                        (expected_plan_revision + 1, plan_id),
                    )?,
                    1
                );
                Ok(())
            })
            .await
            .unwrap();
        assert_durable("solemn", 1, 1, 0).await;
    }
    let mut retry_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    if let Some(mode) = retry_mode {
        retry_args["mode"] = mode.into();
    }
    let recovered = fx
        .router
        .call_tool("authoring_execute_next", retry_args.as_object())
        .await
        .unwrap();
    assert_eq!(recovered.is_error, Some(false), "{recovered:?}");
    let recovered = recovered.structured_content.unwrap();
    assert!(
        recovered["message"]
            .as_str()
            .unwrap()
            .contains("Recovered saved revision"),
        "{recovered:?}"
    );
    assert_durable("solemn", 1, 1, 1).await;
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(rows[0].verify_status.is_none());
    let final_bytes =
        std::fs::read(root.join(rows[0].scene_artifact_path.as_ref().unwrap())).unwrap();
    let finished: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&final_bytes).unwrap();
    assert_eq!(finished.prompt, staged.prompt);
    assert_eq!(finished.save_draft_output.unwrap().scene_id, scene_id);
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().full_text,
        finished.package.unwrap().full_text
    );
    if !stale_handoff {
        let replacement = serde_json::json!({
            "project_id": fx.project_id, "run_id": fx.run_id,
            "book_number": 1, "chapter_number": 1, "scene_order": 1,
            "full_text": "A deliberate replacement of this ordinary draft.",
            "summary": "A deliberate replacement", "content_rating": "general", "tone": "solemn",
            "continuity_notes": ["No durable changes."]
        });
        let result = fx
            .router
            .call_tool("authoring_save_scene_draft", replacement.as_object())
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false), "{result:?}");
        assert_eq!(
            repo.get_scene(&scene_id).await.unwrap().full_text,
            replacement["full_text"].as_str().unwrap()
        );
        assert_durable("solemn", 2, 1, 1).await;
    }
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_agent_revision_supersedes_in_flight_host_handoff() {
    use crate::tools::{ToolRouter, ToolSerializationState};
    let fx = verify_run_fixture(true, Some(1)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let repo = fx.svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER stage_revision BEFORE INSERT ON draft_save_receipt
             BEGIN SELECT RAISE(ABORT, 'stage agent revision'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let agent = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id, "mode":"agent"});
    let staged = fx
        .router
        .call_tool("authoring_execute_next", agent.as_object())
        .await
        .unwrap();
    assert_eq!(staged.is_error, Some(true), "{staged:?}");
    assert!(format!("{staged:?}").contains("stage agent revision"));

    let independent_pool = SqlitePool::open(&fx._tmp.path().join("test_verify.db"))
        .await
        .unwrap();
    let independent = SqliteSpindleService::new(Repository::with_model_router(
        independent_pool.clone(),
        fx.data_dir.clone(),
        repo.model_router().clone(),
    ));
    let independent_router = ToolRouter::with_tool_profile_and_serialization(
        independent.clone(),
        Some("workflow-authoring".into()),
        std::sync::Arc::new(ToolSerializationState::default()),
    );
    independent_pool
        .write(|conn| {
            conn.execute_batch(
                "DROP TRIGGER stage_revision;
             CREATE TRIGGER interrupt_revision BEFORE INSERT ON authoring_run_scene
             WHEN NEW.revise_attempts = 1
             BEGIN SELECT RAISE(ABORT, 'interrupt accepted agent revision'); END;
             CREATE TABLE observed_revision_handoff (seen INTEGER);
             CREATE TRIGGER observe_revision_handoff AFTER INSERT ON authoring_run_scene
             WHEN json_extract(NEW.draft_diagnostics, '$.handoff_plan') IS NOT NULL
             BEGIN INSERT INTO observed_revision_handoff VALUES (1); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let (_, _, staged_scenes, _, staged_revision, _) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let scene_id = staged_scenes[0].scene_id.as_deref().unwrap();
    let manuscript_before = repo.get_scene(scene_id).await.unwrap();
    assert_eq!(manuscript_before.tone.as_deref(), Some("grim"));
    let assert_receipt_counts = async |expected: (i64, i64, i64, i64)| {
        let run_id = fx.run_id.clone();
        let scene_id = scene_id.to_owned();
        independent_pool
            .read(move |conn| {
                let counts = conn.query_row(
                    "SELECT
                    (SELECT COUNT(*) FROM draft_save_receipt),
                    (SELECT COUNT(*) FROM scene_version WHERE scene_id = ?1),
                    (SELECT COUNT(*) FROM model_call WHERE run_id = ?2 AND route = 'draft'),
                    (SELECT COUNT(*) FROM observed_revision_handoff)",
                    (&scene_id, &run_id),
                    |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
                )?;
                assert_eq!(counts, expected);
                Ok(())
            })
            .await
            .unwrap();
    };
    assert_receipt_counts((0, 0, 2, 0)).await;
    let reached = std::sync::atomic::AtomicBool::new(false);
    let result = fx
        .router
        .handle_authoring_execute_next_with_seam(
            serde_json::from_value(
                serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id}),
            )
            .unwrap(),
            || async {
                use std::sync::atomic::Ordering;
                assert!(!reached.swap(true, Ordering::SeqCst));
                let lost = independent_router
                    .call_tool("authoring_execute_next", agent.as_object())
                    .await
                    .unwrap();
                assert_eq!(lost.is_error, Some(true), "{lost:?}");
                assert!(format!("{lost:?}").contains("interrupt accepted agent revision"));
                assert_receipt_counts((1, 1, 2, 0)).await;
                let (_, _, scenes, _, revision, _) = independent
                    .repository()
                    .get_authoring_run_with_plan_revisions(&fx.run_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    scenes[0].scene_artifact_path,
                    staged_scenes[0].scene_artifact_path
                );
                assert_eq!(scenes[0].revise_attempts, 0);
                assert_eq!(revision, staged_revision);
                independent_pool
                    .write(|conn| {
                        conn.execute_batch("DROP TRIGGER interrupt_revision;")?;
                        Ok(())
                    })
                    .await
                    .unwrap();
            },
        )
        .await
        .unwrap();
    assert!(reached.load(std::sync::atomic::Ordering::SeqCst));
    assert!(
        result.message.contains("Recovered saved revision"),
        "{result:?}"
    );
    assert_receipt_counts((1, 1, 2, 0)).await;
    let (_, _, scenes, _) = independent
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].revise_attempts, 1);
    assert!(scenes[0].verify_status.is_none());
    assert_eq!(
        independent
            .repository()
            .get_scene(scene_id)
            .await
            .unwrap()
            .tone
            .as_deref(),
        Some("solemn")
    );
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revision_retry_distinguishes_source_plans_trimmed_from_the_briefing() {
    use spindle_core::models::{ContextFormat, GetChapterBriefingInput};
    use spindle_harness::artifacts::SceneGenerationArtifact;
    let fx = verify_run_fixture(true, Some(1)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let repo = fx.svc.repository();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let set_large_plan = async |summary: &str| {
        change_scene_summary_in_same_plan_row(repo, &plan.id, &summary.repeat(6000)).await;
        let (brief, source) = fx
            .svc
            .get_authoring_chapter_briefing(GetChapterBriefingInput {
                project_id: fx.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                character_ids: plan.scenes[0].character_ids.clone(),
                location_id: plan.scenes[0].location_id.clone(),
                format: Some(ContextFormat::Markdown),
                budget_tokens: Some(12000),
                recent_chapter_limit: Some(2),
                token_budget: Some(12000),
            })
            .await
            .unwrap();
        assert!(
            brief.chapter_plan.is_none(),
            "fixture must trim the chapter plan"
        );
        source
    };
    let first = set_large_plan("Mara stays beside the gate. ").await;
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER pause_revision BEFORE INSERT ON draft_save_receipt
         BEGIN SELECT RAISE(ABORT, 'pause after packaging the revision'); END;",
            )
        })
        .await
        .unwrap();
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let failure = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failure.is_error, Some(true), "{failure:?}");
    assert!(
        format!("{:?}", failure.content).contains("pause after packaging the revision"),
        "{failure:?}"
    );
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].revise_attempts, 0);
    let old_path = root.join(rows[0].scene_artifact_path.as_ref().unwrap());
    let staged = std::fs::read(&old_path).unwrap();
    let old: SceneGenerationArtifact = serde_json::from_slice(&staged).unwrap();
    assert!(old.package.is_some() && old.save_draft_output.is_none());
    assert_eq!(old.source_plan.as_ref(), Some(&first));
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER pause_revision"))
        .await
        .unwrap();

    // Same ID and numeric revision, different actual plan, same truncated
    // briefing. A retry must not bind the earlier package to the new plan.
    let second = set_large_plan("Mara walks away from the gate. ").await;
    assert_ne!(first, second);
    verify_execute_next(&fx).await;
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].revise_attempts, 1);
    let current: SceneGenerationArtifact = serde_json::from_slice(
        &std::fs::read(root.join(rows[0].scene_artifact_path.as_ref().unwrap())).unwrap(),
    )
    .unwrap();
    assert_eq!(std::fs::read(old_path).unwrap(), staged);
    let run_id = fx.run_id.clone();
    let counts =
        repo.pool()
            .read(move |conn| {
                conn.query_row(
        "SELECT (SELECT COUNT(*) FROM model_call WHERE run_id = ?1 AND route = 'draft'),
                (SELECT COUNT(*) FROM draft_save_receipt)",
        [&run_id],|row| Ok((row.get::<_, i64>(0)?,row.get::<_, i64>(1)?))
    )
            })
            .await
            .unwrap();
    assert_eq!(
        counts,
        (3, 1),
        "stale revision reused after the source plan changed"
    );
    assert_ne!(old.generation_id, current.generation_id);
    assert_eq!(current.source_plan, Some(second));
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn revision_retry_uses_changed_endpoint_for_same_named_draft_agent() {
    use std::os::unix::fs::PermissionsExt;
    let fx = verify_run_fixture(true, Some(1)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let repo = fx.svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER a9_review_refuse BEFORE INSERT ON draft_save_receipt
             BEGIN SELECT RAISE(ABORT, 'a9 review refused revision receipt'); END;",
            )
        })
        .await
        .unwrap();
    let args = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id, "mode":"agent"});
    let failure = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert!(
        format!("{:?}", failure.content).contains("a9 review refused revision receipt"),
        "{failure:?}"
    );
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].revise_attempts, 0);
    let scene_id = rows[0].scene_id.clone().unwrap();
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let old_path = root.join(rows[0].scene_artifact_path.as_ref().unwrap());
    let old_bytes = std::fs::read(&old_path).unwrap();
    let before: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&old_bytes).unwrap();
    assert!(before.package.is_some() && before.save_draft_output.is_none());

    let new_agent = fx._tmp.path().join("new-agent.sh");
    let source =
        UNIVERSAL_MOCK_AGENT_SCRIPT.replace("The grey-eyed stranger", "The replacement agent");
    std::fs::write(&new_agent, source).unwrap();
    std::fs::set_permissions(&new_agent, std::fs::Permissions::from_mode(0o755)).unwrap();
    let config = fx._tmp.path().join("config.toml");
    let original = std::fs::read_to_string(&config).unwrap();
    let amended = original.replace(
        universal_mock_agent_path().to_str().unwrap(),
        new_agent.to_str().unwrap(),
    );
    assert_ne!(original, amended);
    std::fs::write(&config, amended).unwrap();
    fx.svc
        .configure_agents(spindle_core::models::ConfigureAgentsInput {
            config_path: Some(config.display().to_string()),
        })
        .unwrap();
    assert_eq!(
        fx.svc.list_agents().unwrap().agents[0].endpoint,
        new_agent.display().to_string()
    );
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER a9_review_refuse"))
        .await
        .unwrap();
    verify_execute_next(&fx).await;

    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].revise_attempts, 1);
    let final_bytes =
        std::fs::read(root.join(rows[0].scene_artifact_path.as_ref().unwrap())).unwrap();
    assert!(!String::from_utf8_lossy(&final_bytes).contains(new_agent.to_str().unwrap()));
    let receipt_json: String = repo
        .pool()
        .read(|conn| {
            conn.query_row("SELECT receipt_json FROM draft_save_receipt", [], |row| {
                row.get(0)
            })
        })
        .await
        .unwrap();
    assert!(!receipt_json.contains(new_agent.to_str().unwrap()));
    assert!(!receipt_json.contains(universal_mock_agent_path().to_str().unwrap()));
    let row = repo.get_scene(&scene_id).await.unwrap();
    assert_eq!(std::fs::read(old_path).unwrap(), old_bytes);
    let run_id = fx.run_id.clone();
    let calls = repo
        .pool()
        .read(move |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM model_call WHERE run_id = ?1 AND route = 'draft'",
                [&run_id],
                |row| row.get::<_, i64>(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(
        (calls, row.full_text.contains("The replacement agent")),
        (3, true)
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

    // The source exceeds the small preparation budget and has an identifiable ending.
    let incumbent = "The warden kept a grim vigil. ".repeat(400) + "\nÀ minuit, 雪が降った。";
    let save_grim = serde_json::json!({
        "project_id": fx.project_id,
        "run_id": fx.run_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": incumbent,
        "summary": "s",
        "content_rating": "general",
        "tone": "grim",
        "continuity_notes": ["No durable canon."]
    });
    let saved_grim = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            Some(save_grim.as_object().unwrap()),
        )
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let scene_id = saved_grim["scene_id"].as_str().unwrap();
    let prepared = fx
        .svc
        .prepare_scene(spindle_core::models::PrepareSceneInput {
            project_id: fx.project_id.clone(),
            scene_id: Some(scene_id.into()),
            intent: Some(spindle_core::models::PrepareSceneIntent::Revise),
            budget_tokens: Some(800),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(
        prepared
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "existing_prose")
    );
    assert_ne!(prepared.existing_prose.as_deref(), Some(incumbent.as_str()));
    let source = fx.svc.read_entity_by_id(scene_id).await.unwrap();
    assert_eq!(source["full_text"], incumbent);
    assert_eq!(source["content_rating"], ContentRating::General.as_db_str());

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

    // An independent operator can raise the manuscript rating while the run
    // is still approved for General. The supervisor must withhold the handoff
    // while keeping both the saved manuscript and the approved rating intact.
    let mut independent_edit = SaveSceneDraftInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: "The unshared higher-rated edit.".into(),
        summary: "s".into(),
        content_rating: ContentRating::Mature,
        tone: Some("grim".into()),
        ..Default::default()
    };
    for rating in [ContentRating::Mature, ContentRating::Explicit] {
        independent_edit.content_rating = rating.clone();
        assert_eq!(
            fx.svc
                .save_scene_draft(independent_edit.clone())
                .await
                .unwrap()
                .scene_id,
            scene_id
        );
        let denied = fx
            .router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(denied.is_error, Some(true), "{denied:?}");
        let detail = format!("{denied:?}");
        assert!(detail.contains("revision source rating exceeds the run scene rating"));
        assert!(!detail.contains("bible://"));
        assert!(!detail.contains(&independent_edit.full_text));
        let source = fx.svc.read_entity_by_id(scene_id).await.unwrap();
        assert_eq!(source["full_text"], independent_edit.full_text);
        assert_eq!(source["content_rating"], rating.as_db_str());
        let (_, _, scenes, _) = fx
            .svc
            .repository()
            .get_authoring_run(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        assert!(scenes[0].content_rating.eq_ignore_ascii_case("general"));
        assert_eq!(scenes[0].revise_attempts, 0);
    }
    independent_edit.full_text = incumbent.clone();
    independent_edit.content_rating = ContentRating::General;
    fx.svc.save_scene_draft(independent_edit).await.unwrap();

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

    let repeated_offer = fx
        .router
        .call_tool("authoring_execute_next", exec_args.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(handoff["handoff_id"].is_string());
    assert_eq!(repeated_offer["handoff_id"], handoff["handoff_id"]);
    let handoff_text = handoff["message"].as_str().unwrap();
    assert!(
        handoff_text.contains(&format!("bible://{scene_id}")),
        "{handoff_text}"
    );
    assert!(handoff_text.contains("intent=revise"), "{handoff_text}");
    assert!(handoff_text.contains("truncated"), "{handoff_text}");
    assert!(handoff_text.contains("full_text"), "{handoff_text}");
    assert!(
        handoff_text.contains("Preserve unaffected passages"),
        "{handoff_text}"
    );
    assert!(
        handoff_text.contains("content_rating=general"),
        "{handoff_text}"
    );
    assert!(!handoff_text.contains("À minuit, 雪が降った。"));

    // An independent save can change this exact slot while the host writes.
    let mut intervening = SaveSceneDraftInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: "The author privately added this ending after the handoff.".into(),
        summary: "Independent author edit.".into(),
        content_rating: ContentRating::General,
        tone: Some("grim".into()),
        ..Default::default()
    };
    assert_eq!(
        fx.svc
            .save_scene_draft(intervening.clone())
            .await
            .unwrap()
            .scene_id,
        scene_id
    );

    let mut save_fixed = serde_json::json!({
        "project_id": fx.project_id,
        "handoff_id": handoff["handoff_id"],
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
    let stale = fx
        .router
        .call_tool("authoring_save_scene_draft", save_fixed.as_object())
        .await
        .unwrap();
    let after = fx.svc.read_entity_by_id(scene_id).await.unwrap();
    assert_eq!(
        after["full_text"], intervening.full_text,
        "stale reply overwrote the author's edit: {stale:?}"
    );
    assert_eq!(stale.is_error, Some(true), "{stale:?}");
    assert!(format!("{stale:?}").contains("revision source changed"));
    assert_eq!(
        verify_status(&fx).await["chapters"][0]["scenes"][0]["revise_attempts"],
        0
    );

    // A second same-rating edit wins after the issuer reads the scene but
    // before it publishes authority. The returned offer must cover the edit.
    intervening.full_text = "The author changed the saved line during handoff issuance.".into();
    let fresh = fx
        .router
        .handle_authoring_execute_next_with_seam(
            serde_json::from_value(exec_args.clone()).unwrap(),
            || async {
                fx.svc.save_scene_draft(intervening.clone()).await.unwrap();
            },
        )
        .await
        .unwrap();
    let source = fx.svc.read_entity_by_id(scene_id).await.unwrap();
    let current_revision = source["draft_source_revision"].as_str().unwrap();
    assert_eq!(source["full_text"], intervening.full_text);
    assert!(
        fresh
            .message
            .contains(&format!("draft_source_revision={current_revision}"))
    );
    let fresh = serde_json::to_value(fresh).unwrap();
    assert!(fresh["handoff_id"].is_string());
    assert_ne!(fresh["handoff_id"], handoff["handoff_id"]);
    let repeated = fx
        .router
        .call_tool("authoring_save_scene_draft", save_fixed.as_object())
        .await
        .unwrap();
    assert_eq!(repeated.is_error, Some(true), "{repeated:?}");
    save_fixed["handoff_id"] = serde_json::Value::Null;
    let omitted = fx
        .router
        .call_tool("authoring_save_scene_draft", save_fixed.as_object())
        .await
        .unwrap();
    assert_eq!(omitted.is_error, Some(true), "{omitted:?}");
    save_fixed["handoff_id"] = fresh["handoff_id"].clone();

    // Change the rating and prose after preflight, inside the explicit seam
    // between preliminary authorization and the SQLite write.
    intervening.content_rating = ContentRating::Mature;
    intervening.full_text = "The author made a newer, Mature-rated edit.".into();
    let error = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(
            serde_json::from_value(save_fixed.clone()).unwrap(),
            || async {
                // A new task represents the independent author and does not
                // inherit the host write's task-local authority.
                let svc = fx.svc.clone();
                let edit = intervening.clone();
                tokio::spawn(async move { svc.save_scene_draft(edit).await.unwrap() })
                    .await
                    .unwrap();
            },
        )
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("revision source changed"),
        "{error:#}"
    );
    let after = fx.svc.read_entity_by_id(scene_id).await.unwrap();
    assert_eq!(after["content_rating"], ContentRating::Mature.as_db_str());
    assert_eq!(after["full_text"], intervening.full_text);
    assert_eq!(
        verify_status(&fx).await["chapters"][0]["scenes"][0]["revise_attempts"],
        0
    );

    // An operator can reconcile the manuscript, acquire its current handoff,
    // and resave with the repaired tone.
    intervening.content_rating = ContentRating::General;
    fx.svc.save_scene_draft(intervening).await.unwrap();
    let fresh = fx
        .router
        .call_tool("authoring_execute_next", exec_args.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(fresh["handoff_id"].is_string());
    assert_ne!(fresh["handoff_id"], save_fixed["handoff_id"]);
    save_fixed["handoff_id"] = fresh["handoff_id"].clone();
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", save_fixed.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");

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
    let report_path = run_artifacts_root(&fx.svc, &fx.run_id)
        .await
        .join(report_rel);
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
    let report_path = run_artifacts_root(&fx.svc, &fx.run_id)
        .await
        .join(report_rel);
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
    let advisory_root = run_artifacts_root(&advisory.svc, &advisory.run_id).await;
    let advisory_info = advisory_cp["report_artifact_path"]
        .as_str()
        .map(|rel| {
            let path = advisory_root.join(rel);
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
    let report_path = run_artifacts_root(&svc, &run_id).await.join(report_rel);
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
    let reader = spindle_adapters::ai::reader_test_support::ReaderHttpFixture::start().await;
    reader_sim_fixture_with_reader(
        checkpoint_policy,
        chapters,
        ch1_sentinel,
        ch2_sentinel,
        explicit,
        review_ratings,
        swap_review_to,
        &reader,
    )
    .await
}

#[allow(clippy::too_many_arguments)]
async fn reader_sim_fixture_with_reader(
    checkpoint_policy: &str,
    chapters: i32,
    ch1_sentinel: &str,
    ch2_sentinel: &str,
    explicit: bool,
    review_ratings: &[&str],
    swap_review_to: Option<&[&str]>,
    reader: &spindle_adapters::ai::reader_test_support::ReaderHttpFixture,
) -> AutoCheckpointFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;
    use tokio_util::sync::CancellationToken;

    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("reader_sim.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();

    // The draft fixture copies each chapter's sentinel into its prose. The
    // loopback reader uses the sentinel to answer over the real HTTP path.
    let script_path = universal_mock_agent_path();
    let reader_route = reader.route_config("reader_sim", "fixture-reader", review_ratings);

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
[health_check]
enabled = false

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

{reader_route}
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
        let reader_route = reader.route_config("reader_sim", "fixture-reader", new_ratings);
        let swapped = format!(
            r#"
[health_check]
enabled = false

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

{reader_route}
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
async fn reader_sim_report_section(
    fx: &AutoCheckpointFixture,
    report_rel: &str,
) -> serde_json::Value {
    let report_path = run_artifacts_root(&fx.svc, &fx.run_id)
        .await
        .join(report_rel);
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
    let section = reader_sim_report_section(&fx, report_rel).await;
    let chs = section["chapters"].as_array().expect("reader_sim chapters");
    assert_eq!(chs.len(), 2, "one entry per chapter in range: {section:?}");
    assert_eq!(chs[0]["chapter"].as_i64(), Some(1));
    assert_eq!(chs[1]["chapter"].as_i64(), Some(2));

    // The rolling notes artifact reached chapter 2 and carries chapter 2's notes,
    // which echo chapter 1's notes (PRIOR: proves memory flow).
    let notes_rel = section["notes_artifact_path"].as_str().unwrap();
    let notes_path = run_artifacts_root(&fx.svc, &fx.run_id)
        .await
        .join(notes_rel);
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
    assert!(engagement[0].get("decision").is_none());
    assert!(chs[0].get("decision").is_none());
    assert!(chs[0].get("decision_reason").is_none());

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reader_sim_checkpoint_preserves_decision_without_acting_on_it() {
    use serde_json::json;
    use spindle_adapters::ai::reader_test_support::ReaderHttpFixture;

    const STOP_REASON: &str = "I stopped because the toll had no apparent cost.";
    const UNKNOWN_REASON: &str = "I could not place the ferryman's last question.";
    let reader = ReaderHttpFixture::start_with_response(|chapter| {
        let (decision, reason) = if chapter.contains("MOCK_READER_STOP") {
            ("stop", STOP_REASON)
        } else if chapter.contains("MOCK_READER_UNKNOWN") {
            ("undecided", UNKNOWN_REASON)
        } else {
            return None;
        };
        Some(json!({
            "engagement": "steady",
            "notes": "The ferryman asked for a toll.",
            "concerns": [],
            "reactions": {"decision": decision, "reason": reason, "observations": []}
        }))
    })
    .await;
    let fx = reader_sim_fixture_with_reader(
        "auto_advisory",
        2,
        "MOCK_READER_STOP",
        "MOCK_READER_UNKNOWN",
        false,
        &["general"],
        None,
        &reader,
    )
    .await;

    let final_res = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(final_res["status"], "completed", "{final_res:?}");
    assert_eq!(reader.requests().len(), 2, "one reader call per chapter");

    // The public reader tool reuses the exact readings that the checkpoint recorded.
    for (chapter, decision, reason) in [(1, Some("stop"), STOP_REASON), (2, None, UNKNOWN_REASON)] {
        let args =
            json!({"project_id": fx.project_id, "book_number": 1, "chapter_number": chapter});
        let result = fx
            .router
            .call_tool("read_episode", args.as_object())
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert_eq!(result["memory"]["cached"], true);
        assert_eq!(result["outcome"]["status"], "read");
        assert_eq!(result["outcome"]["engagement"], "steady");
        assert_eq!(
            result["outcome"]["reactions"]["decision"].as_str(),
            decision
        );
        assert_eq!(result["outcome"]["reactions"]["reason"], reason);
    }

    let status = auto_status(&fx).await;
    let cp = &status["checkpoint_reports"][0];
    assert_eq!(cp["auto_outcome"], "approved");
    assert_eq!(cp["status"], "reviewed");
    assert_eq!(cp["sampled_review_status"], "complete");
    assert_eq!(cp["sampled_review_count"], 2);
    let report_rel = cp["report_artifact_path"].as_str().unwrap();
    let report = reader_sim_report_section(&fx, report_rel).await;
    let chapters = report["chapters"].as_array().unwrap();
    assert_eq!(
        chapters.len(),
        2,
        "stop must leave later readings advisory and available"
    );
    assert_eq!(chapters[0]["engagement"], "steady");
    assert_eq!(
        chapters[0]["decision"], "stop",
        "checkpoint dropped the reader's decision"
    );
    assert_eq!(chapters[0]["decision_reason"], STOP_REASON);
    assert_eq!(chapters[1]["engagement"], "steady");
    assert!(
        chapters[1].get("decision").is_none(),
        "unknown decisions must stay absent"
    );
    assert_eq!(chapters[1]["decision_reason"], UNKNOWN_REASON);
    assert_eq!(
        cp["reader_sim_engagement"],
        json!([
            {"chapter": 1, "engagement": "steady", "decision": "stop", "reading_status": "read"},
            {"chapter": 2, "engagement": "steady", "reading_status": "read"}
        ]),
    );
    assert_eq!(
        reader.requests().len(),
        2,
        "status and cached reads must not dispatch"
    );

    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn reader_sim_checkpoint_surfaces_cached_partial_read() {
    use serde_json::json;
    use spindle_adapters::ai::reader_test_support::ReaderHttpFixture;

    const STOP_REASON: &str = "I stopped because the toll had no apparent cost.";
    let reader = ReaderHttpFixture::start_with_response(|_| {
        Some(json!({
            "engagement": "steady",
            "notes": "The ferryman asked for a toll.",
            "concerns": [],
            "reactions": {"decision": "stop", "reason": STOP_REASON, "observations": []}
        }))
    })
    .await;
    let fx = reader_sim_fixture_with_reader(
        "auto_advisory",
        1,
        "MOCK_READER_STOP",
        "",
        false,
        &["general"],
        None,
        &reader,
    )
    .await;

    let mut step = auto_execute_next(&fx).await;
    for _ in 0..20 {
        if step["next_action"]
            .as_str()
            .unwrap()
            .starts_with("run checkpoint")
        {
            break;
        }
        step = auto_execute_next(&fx).await;
    }
    assert!(
        step["next_action"]
            .as_str()
            .unwrap()
            .starts_with("run checkpoint"),
        "{step:?}"
    );

    // Leave the saved prose available, but require more words for a complete read.
    fx.svc
        .update_entity(spindle_core::models::UpdateEntityInput {
            allow_rename: None,
            entity_type: "project".into(),
            entity_id: fx.project_id.clone(),
            changes: json!({"min_scene_word_count": 1000}),
        })
        .await
        .unwrap();
    let args = json!({"project_id": fx.project_id, "book_number": 1, "chapter_number": 1});
    let reading = fx
        .router
        .call_tool("read_episode", args.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(reading["outcome"]["status"], "partial");
    assert_eq!(reading["outcome"]["engagement"], "steady");
    assert_eq!(reading["outcome"]["reactions"]["decision"], "stop");
    assert_eq!(reading["memory"]["cached"], false);

    let result = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(result["status"], "completed", "{result:?}");
    let status = auto_status(&fx).await;
    let checkpoint = &status["checkpoint_reports"][0];
    assert_eq!(checkpoint["auto_outcome"], "approved");
    let report_rel = checkpoint["report_artifact_path"].as_str().unwrap();
    let report = reader_sim_report_section(&fx, report_rel).await;
    assert_eq!(report["chapters"][0]["memory"]["cached"], true);
    assert_eq!(report["chapters"][0]["decision_reason"], STOP_REASON);
    assert_eq!(reader.requests().len(), 1);
    assert_eq!(
        checkpoint["reader_sim_engagement"],
        json!([{"chapter": 1, "engagement": "steady", "decision": "stop", "reading_status": "partial"}])
    );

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
    let section = reader_sim_report_section(&fx, report_rel).await;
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
    let section = reader_sim_report_section(&fx, report_rel).await;
    assert!(!section.is_null(), "reader-sim section present: {st:?}");
    let ch = &section["chapters"][0];
    assert_eq!(
        ch["engagement"].as_str(),
        Some("skipped"),
        "the uncovered chapter's reader-sim is skipped: {ch:?}"
    );
    assert!(ch.get("decision").is_none());
    assert!(ch.get("decision_reason").is_none());
    assert_eq!(
        cp["reader_sim_engagement"],
        serde_json::json!([{"chapter": 1, "engagement": "skipped", "reading_status": "skipped"}]),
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
    let artifact_root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    assert!(
        !std::fs::read_dir(artifact_root).unwrap().any(|entry| entry
            .unwrap()
            .file_name()
            .to_string_lossy()
            .starts_with("reader-sim-notes.")),
        "manual policy must not write a reader-sim notes artifact"
    );

    // The report (if created) carries no reader_sim section.
    let st = auto_status(&fx).await;
    if let Some(cp) = st["checkpoint_reports"].as_array().and_then(|a| a.first()) {
        if let Some(report_rel) = cp["report_artifact_path"].as_str() {
            let section = reader_sim_report_section(&fx, report_rel).await;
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
    let section = reader_sim_report_section(&fx, report_rel).await;
    let chs = section["chapters"].as_array().unwrap();
    assert_eq!(chs.len(), 2);
    assert_eq!(
        chs[0]["engagement"].as_str(),
        Some("unparsed"),
        "the malformed chapter records unparsed: {section:?}"
    );
    assert!(chs[0].get("decision").is_none());
    assert!(chs[0].get("decision_reason").is_none());
    assert_eq!(
        cp["reader_sim_engagement"][0],
        serde_json::json!({"chapter": 1, "engagement": "unparsed", "reading_status": "unparsed"}),
    );
    assert_eq!(
        chs[1]["memory"]["unread_prior_chapters"],
        serde_json::json!(["1:1"])
    );
    assert_eq!(cp["reader_sim_engagement"][1]["reading_status"], "read");
    // Chapter 2 still ran (the loop continued past the unparsed chapter).
    assert_eq!(chs[1]["chapter"].as_i64(), Some(2));
    assert!(
        chs[1]["engagement"].as_str() == Some("steady")
            || chs[1]["engagement"].as_str() == Some("high"),
        "chapter 2 read after the unparsed chapter: {section:?}"
    );

    // The rolling notes artifact recorded the unparsed history entry and only
    // advanced its watermark on the chapter-2 read (chapter 1 kept prior notes).
    let notes_rel = section["notes_artifact_path"].as_str().unwrap();
    let notes_path = run_artifacts_root(&fx.svc, &fx.run_id)
        .await
        .join(notes_rel);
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
    let report_path = run_artifacts_root(&svc, &run_id).await.join(report_rel);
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
    dispatch_log: std::sync::Arc<std::sync::Mutex<Vec<spindle_adapters::ai::DispatchRecord>>>,
    ct: tokio_util::sync::CancellationToken,
    server_handle: tokio::task::JoinHandle<()>,
}

async fn draft_parse_fixture(synopsis: &str) -> DraftParseFixture {
    use crate::tools::{ToolRouter, ToolSerializationState};
    use spindle_core::models::ConfigureAgentsInput;
    use std::sync::Arc;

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

    let (ct, server_handle) = launch_draft_parse_server(&svc).await;

    DraftParseFixture {
        _tmp: tmp,
        _svc: svc,
        router,
        project_id: project.project_id,
        run_id,
        dispatch_log,
        ct,
        server_handle,
    }
}

async fn launch_draft_parse_server(
    svc: &SqliteSpindleService,
) -> (
    tokio_util::sync::CancellationToken,
    tokio::task::JoinHandle<()>,
) {
    use tokio_util::sync::CancellationToken;
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    crate::write_addr_file(svc.repository().data_dir(), addr).unwrap();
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

    (ct, server_handle)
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

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn decoupled_continuation_attribution_survives_mcp_harness_and_scene_save() {
    use spindle_core::models::{ConfigureAgentsInput, GetModelUsageInput};
    use std::sync::{Arc, Mutex};

    let fx = draft_parse_fixture("Mara checks the latch and leaves.").await;
    let requests = Arc::new(Mutex::new(Vec::new()));
    let captures = Arc::clone(&requests);
    let provider = axum::Router::new().route(
        "/v1/chat/completions",
        axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
            let captures = captures.clone();
            async move {
                let response = {
                    let mut captures = captures.lock().unwrap();
                    captures.push(body);
                    match captures.len() {
                        1 => ("She checked the", "length", 10),
                        2 => ("latch twice.\n\nWait.", "length", 20),
                        3 => ("\n\nWait. Then she left.", "stop", 30),
                        4 => (
                            r#"{"summary":"Mara checks the latch and leaves."}"#,
                            "stop",
                            90,
                        ),
                        _ => return Err(axum::http::StatusCode::BAD_REQUEST),
                    }
                };
                Ok(axum::Json(serde_json::json!({
                    "choices": [{"message": {"content": response.0}, "finish_reason": response.1}],
                    "usage": {"prompt_tokens": response.2, "completion_tokens": 5}
                })))
            }
        }),
    );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    let provider_task = tokio::spawn(async move { axum::serve(listener, provider).await.unwrap() });

    let config = fx._tmp.path().join("lineage-provider.toml");
    std::fs::write(
        &config,
        format!(
            r#"
[health_check]
enabled = false

[[agents]]
id = "fixture-lineage"
name = "Lineage fixture"
provider = "openai-compatible"
endpoint = "http://{addr}/v1"
model = "fixture"
ratings = ["general", "explicit"]

[[routing]]
route = "draft"
agent = "fixture-lineage"

[[routing]]
route = "extract"
agent = "fixture-lineage"
"#
        ),
    )
    .unwrap();
    fx._svc
        .configure_agents(ConfigureAgentsInput {
            config_path: Some(config.to_str().unwrap().into()),
        })
        .unwrap();

    let repo = fx._svc.repository();
    let run_id = fx.run_id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE authoring_run SET draft_mode = 'decoupled_prose' WHERE id = ?1",
                [run_id],
            )
        })
        .await
        .unwrap();
    let args = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"
    });
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = scenes[0].scene_id.clone().expect("draft saved to the run");
    let scene = repo.get_scene(&scene_id).await.unwrap();
    assert_eq!(
        scene.full_text,
        "She checked the latch twice.\n\nWait.\n\nWait. Then she left."
    );
    {
        let requests = requests.lock().unwrap();
        assert_eq!(requests.len(), 4);
        assert_eq!(requests[1]["messages"][2]["content"], "She checked the");
        assert_eq!(
            requests[2]["messages"][2]["content"],
            "She checked the latch twice.\n\nWait."
        );
        assert!(
            requests[3]["messages"][1]["content"]
                .as_str()
                .unwrap()
                .contains(&scene.full_text)
        );
    }
    let usage = fx
        ._svc
        .get_model_usage(GetModelUsageInput {
            project_id: Some(fx.project_id.clone()),
            scene_id: Some(scene_id),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!((usage.total_calls, usage.known_input_tokens), (3, 60));
    let project_usage = fx
        ._svc
        .get_model_usage(GetModelUsageInput {
            project_id: Some(fx.project_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (project_usage.total_calls, project_usage.known_input_tokens),
        (4, 150)
    );

    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    crate::remove_addr_file(fx._svc.repository().data_dir());
    provider_task.abort();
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
    let artifact_path = selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await;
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
    let artifact_path = selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await;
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

    // Resolve with target redraft, detaching the old artifact from the run.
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
        artifact_path.exists(),
        "redraft must retain the previous generation for recovery"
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
    assert!(status_val["chapters"][0]["scenes"][0]["scene_artifact_path"].is_null());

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
    partial_sampled_review_scenario(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_checkpoint_retry_reuses_a_completed_sample() {
    partial_sampled_review_scenario(true).await;
}

async fn partial_sampled_review_scenario(retry: bool) {
    // Regression test for partial sampled-review failure: chapter 1 (general)
    // review succeeds via the CLI mock agent, then chapter 2 (explicit) review
    // receives a timeout from its loopback provider. The completed review output
    // for chapter 1 must be persisted in the checkpoint report artifact, while
    // sampled_review_status must be "incomplete" (never "complete") and the
    // instruction must identify the unreviewed chapter 2 scene.
    let tmp = TempDir::new().unwrap();
    let db_path = tmp.path().join("test_partial_review_fail.db");
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let script_path = universal_mock_agent_path();

    let mut timed_out = GatedCheckpointProvider::start(
        axum::http::StatusCode::REQUEST_TIMEOUT,
        "review provider timed out",
    )
    .await;
    timed_out.release.cancel();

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
id = "timeout-agent-review-explicit"
name = "Dead Review Explicit"
provider = "openai-compatible"
endpoint = "{timeout_endpoint}"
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
agent = "timeout-agent-review-explicit"
"#,
        script = script_path.display(),
        timeout_endpoint = timed_out.endpoint,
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

    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let count_reviews = |reviewer: &str| {
        dispatch_log
            .lock()
            .unwrap()
            .iter()
            .filter(|record| {
                matches!(
                    record,
                    spindle_adapters::ai::DispatchRecord::Dispatch { route, agent, prompt, .. }
                        if route == "review"
                            && agent == reviewer
                            && prompt.contains("of a scene draft")
                )
            })
            .count()
    };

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
    let report_path = run_artifacts_root(&svc, &run_id).await.join(report_rel);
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

    timed_out.wait_for_persona().await;
    let timed_out_first_attempt = count_reviews("timeout-agent-review-explicit");
    assert!(timed_out_first_attempt > 0);
    assert_eq!(
        count_reviews("cli-agent-review-general"),
        6,
        "three personas review each of two rounds"
    );
    if retry {
        assert_eq!(persisted_reviews[0]["rounds_completed"].as_u64(), Some(2));
        let result = router
            .call_tool(
                "authoring_execute_next",
                Some(exec_args.as_object().unwrap()),
            )
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false), "{result:?}");
        let retry_result = result.structured_content.unwrap();
        assert!(
            retry_result["message"]
                .as_str()
                .unwrap()
                .contains("review_dispatch_failed"),
            "fixture must retry the failed second sample: {retry_result:?}"
        );
        // A1 publishes a new immutable generation on each successful report write.
        let st = router
            .call_tool(
                "authoring_status",
                serde_json::json!({"project_id":project.project_id,"run_id":run_id}).as_object(),
            )
            .await
            .unwrap()
            .structured_content
            .unwrap();
        let retry_rel = st["checkpoint_reports"][0]["report_artifact_path"]
            .as_str()
            .unwrap();
        let retry_path = run_artifacts_root(&svc, &run_id).await.join(retry_rel);
        let retried: serde_json::Value =
            serde_json::from_str(&std::fs::read_to_string(&retry_path).unwrap()).unwrap();
        assert_eq!(
            retried["sampled_review_status"].as_str(),
            Some("incomplete")
        );
        assert!(
            count_reviews("timeout-agent-review-explicit") > timed_out_first_attempt,
            "retry did not dispatch the second sample"
        );
        let first = &retried["sampled_reviews"][0];
        assert_eq!(first["scene_id"].as_str(), Some(general_scene_id.as_str()));
        assert_eq!(
            first["rounds_completed"].as_u64(),
            Some(2),
            "A retry for a different failed sample should not add rounds to an already complete scene"
        );
        assert_eq!(
            count_reviews("cli-agent-review-general"),
            6,
            "retry sent no first-sample provider calls"
        );
        let reopened = Repository::with_model_router(
            SqlitePool::open(&db_path).await.unwrap(),
            data_dir.clone(),
            ModelRouter::local_only(),
        );
        let branch_id = reopened
            .get_active_branch(&project.project_id)
            .await
            .unwrap()
            .id;
        let first_row = reopened
            .get_dual_persona_review(&branch_id, &general_scene_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(first_row.status, "current");
        assert_eq!(first_row.rounds_completed, 2);
        assert!(
            reopened
                .get_dual_persona_review(&branch_id, &explicit_scene_id)
                .await
                .unwrap()
                .is_none()
        );
    }

    ct.cancel();
    server.await.unwrap();
    crate::remove_addr_file(&data_dir);
}

/// A loopback model provider that signals after receiving a request and waits
/// for an explicit release. The time budget is only a test-hang watchdog.
struct GatedCheckpointProvider {
    endpoint: String,
    requests: tokio::sync::mpsc::UnboundedReceiver<String>,
    release: tokio_util::sync::CancellationToken,
    server: tokio::task::JoinHandle<()>,
}

impl GatedCheckpointProvider {
    async fn start(status: axum::http::StatusCode, response: &'static str) -> Self {
        let (request_tx, requests) = tokio::sync::mpsc::unbounded_channel();
        let release = tokio_util::sync::CancellationToken::new();
        let gate = release.clone();
        let app = axum::Router::new().route(
            "/v1/chat/completions",
            axum::routing::post(move |axum::Json(body): axum::Json<serde_json::Value>| {
                let request_tx = request_tx.clone();
                let gate = gate.clone();
                async move {
                    let prompt = body["messages"].as_array().unwrap().last().unwrap()["content"]
                        .as_str()
                        .unwrap()
                        .to_owned();
                    let _ = request_tx.send(prompt);
                    gate.cancelled().await;
                    (
                        status,
                        axum::Json(serde_json::json!({
                            "choices": [{
                                "message": {"role": "assistant", "content": response},
                                "finish_reason": "stop"
                            }]
                        })),
                    )
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let server = tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        Self {
            endpoint,
            requests,
            release,
            server,
        }
    }

    async fn next_prompt(&mut self) -> String {
        tokio::time::timeout(std::time::Duration::from_secs(15), self.requests.recv())
            .await
            .expect("provider did not receive an expected request")
            .expect("provider request channel closed")
    }

    async fn wait_for_persona(&mut self) {
        while !self.next_prompt().await.contains("of a scene draft") {
            // This route can also receive enrichment requests from the fixture.
        }
    }

    fn install(&self, fx: &AutoCheckpointFixture, route: &str) {
        let config = fx._tmp.path().join("config.toml");
        let original = std::fs::read_to_string(&config).unwrap();
        // Replace the base review route when the scene reviewers need gating.
        // A dedicated reader_sim route can be added without changing reviews.
        let original = if route == "review" {
            original.replace(
                "[[routing]]\nroute = \"review\"\nagent = \"cli-agent-review\"",
                "",
            )
        } else {
            original
        };
        std::fs::write(
            &config,
            format!(
                r#"{original}
[[agents]]
id = "gated-test-provider"
name = "Gated Test Provider"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "model"
ratings = ["general"]

[[routing]]
route = "{route}"
agent = "gated-test-provider"
"#,
                endpoint = self.endpoint,
            ),
        )
        .unwrap();
        fx.svc
            .configure_agents(spindle_core::models::ConfigureAgentsInput {
                config_path: Some(config.display().to_string()),
            })
            .unwrap();
    }
}

impl Drop for GatedCheckpointProvider {
    fn drop(&mut self) {
        self.server.abort();
    }
}

async fn pending_auto_checkpoint() -> (AutoCheckpointFixture, String, String) {
    let fx = auto_checkpoint_fixture("auto_advisory", true, Some(1), &["general"], false, true)
        .await
        .expect("run should start");
    let mut step = serde_json::Value::Null;
    for _ in 0..12 {
        step = auto_execute_next(&fx).await;
        if step["next_action"]
            .as_str()
            .is_some_and(|action| action.starts_with("await checkpoint review"))
        {
            break;
        }
    }
    assert!(
        step["next_action"]
            .as_str()
            .is_some_and(|action| action.starts_with("await checkpoint review")),
        "fixture must reach an unreviewed checkpoint: {step:?}"
    );
    let st = auto_status(&fx).await;
    let scene_id = st["chapters"][0]["scenes"][0]["scene_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let branch_id = fx
        .svc
        .repository()
        .get_active_branch(&fx.project_id)
        .await
        .unwrap()
        .id;
    assert!(
        fx.svc
            .repository()
            .get_dual_persona_review(&branch_id, &scene_id)
            .await
            .unwrap()
            .is_none()
    );
    (fx, branch_id, scene_id)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_checkpoint_tops_up_a_collected_one_round_job() {
    use spindle_core::models::RunDualPersonaReviewInput;

    let (fx, branch_id, scene_id) = pending_auto_checkpoint().await;
    let mut provider = GatedCheckpointProvider::start(
        axum::http::StatusCode::OK,
        "STRENGTHS:\n- observed\nCONCERNS:\n- none",
    )
    .await;
    provider.install(&fx, "review");

    // The detached one-round job remains registered after its caller leaves.
    let review_service = fx.svc.clone();
    let review_input = RunDualPersonaReviewInput {
        project_id: fx.project_id.clone(),
        branch_id: Some(branch_id.clone()),
        scene_id: scene_id.clone(),
        rounds: Some(1),
    };
    let caller =
        tokio::spawn(async move { review_service.run_dual_persona_review(review_input).await });
    for _ in 0..3 {
        assert!(provider.next_prompt().await.contains("round 1"));
    }
    caller.abort();
    assert!(caller.await.unwrap_err().is_cancelled());
    provider.release.cancel();

    let result = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(
        result["status"].as_str(),
        Some("completed"),
        "the checkpoint should collect sufficient current rounds: {result:?}"
    );
    let status = auto_status(&fx).await;
    let checkpoint = &status["checkpoint_reports"][0];
    let report_path = run_artifacts_root(&fx.svc, &fx.run_id)
        .await
        .join(checkpoint["report_artifact_path"].as_str().unwrap());
    let report: serde_json::Value =
        serde_json::from_str(&std::fs::read_to_string(report_path).unwrap()).unwrap();
    assert_eq!(checkpoint["status"], "reviewed");
    assert_eq!(report["sampled_reviews"][0]["status"], "current");
    assert_eq!(
        report["sampled_reviews"][0]["rounds_completed"], 2,
        "auto-checkpoint approved without the same minimum review depth as manual approval"
    );
    let mut rounds = Vec::new();
    while let Ok(prompt) = provider.requests.try_recv() {
        if prompt.contains("round 2") {
            rounds.push(2);
        } else if prompt.contains("round 1") || prompt.contains("round 3") {
            panic!("the checkpoint dispatched a round outside the deficit");
        }
    }
    assert_eq!(
        rounds,
        [2, 2, 2],
        "each persona should run exactly once for round 2"
    );
    let reopened = Repository::with_model_router(
        SqlitePool::open(&fx._tmp.path().join("test_auto_checkpoint.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    );
    let review = reopened
        .get_dual_persona_review(&branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(review.status, "current");
    assert_eq!(review.rounds_completed, 2);
    auto_shutdown(fx).await;
}

async fn revise_sampled_scene(fx: &AutoCheckpointFixture, scene_id: &str) {
    let replacement = serde_json::from_value(serde_json::json!({
        "project_id":fx.project_id,
        "book_number":1,
        "chapter_number":1,
        "scene_order":1,
        "summary":"Changed while reader simulation was in progress",
        "full_text":"Mara crossed the outpost and carried the last lantern to the hillside.",
        "content_rating":"general",
        "tone":"solemn"
    }))
    .unwrap();
    assert_eq!(
        fx.svc.save_scene_draft(replacement).await.unwrap().scene_id,
        scene_id
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn auto_checkpoint_rechecks_sampled_prose_after_reader_sim() {
    let (fx, branch_id, scene_id) = pending_auto_checkpoint().await;
    let mut provider =
        GatedCheckpointProvider::start(axum::http::StatusCode::OK, "A reader note").await;
    provider.install(&fx, "reader_sim");

    let (result, ()) = tokio::join!(auto_execute_next(&fx), async {
        let _ = provider.next_prompt().await;
        let banked = fx
            .svc
            .repository()
            .get_dual_persona_review(&branch_id, &scene_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(banked.status, "current");
        assert_eq!(banked.rounds_completed, 2);
        revise_sampled_scene(&fx, &scene_id).await;
        provider.release.cancel();
    });
    assert_eq!(
        result["status"], "blocked",
        "approval used superseded review evidence: {result:?}"
    );
    let st = auto_status(&fx).await;
    assert_eq!(st["checkpoint_reports"][0]["status"], "pending_review");
    assert_eq!(
        st["checkpoint_reports"][0]["sampled_review_status"],
        "incomplete"
    );
    assert_eq!(st["checkpoint_reports"][0]["sampled_review_count"], 0);
    let row = fx
        .svc
        .repository()
        .get_dual_persona_review(&branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "stale");
    assert!(
        !auto_run_events(&fx)
            .await
            .iter()
            .any(|event| event == "checkpoint_auto_approved")
    );
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_reviews_start_over_when_an_old_job_finishes_after_an_edit() {
    use spindle_core::models::RunDualPersonaReviewInput;

    let (fx, branch_id, scene_id) = pending_auto_checkpoint().await;
    let input = RunDualPersonaReviewInput {
        project_id: fx.project_id.clone(),
        branch_id: Some(branch_id.clone()),
        scene_id: scene_id.clone(),
        rounds: Some(1),
    };
    let first = fx.svc.run_dual_persona_review(input.clone()).await.unwrap();
    assert_eq!(first.rounds_completed, 1);
    let mut provider = GatedCheckpointProvider::start(
        axum::http::StatusCode::OK,
        "STRENGTHS:\n- observed\nCONCERNS:\n- none",
    )
    .await;
    provider.install(&fx, "review");

    let (old_job, ()) = tokio::join!(fx.svc.run_dual_persona_review(input), async {
        for _ in 0..3 {
            let prompt = provider.next_prompt().await;
            assert!(prompt.contains("round 2"));
            assert!(!prompt.contains("carried the last lantern"));
        }
        revise_sampled_scene(&fx, &scene_id).await;
        provider.release.cancel();
    });
    let old_job = old_job.unwrap();
    assert_eq!(old_job.status, "stale");
    assert_eq!(old_job.rounds_completed, 0);
    let old_row = fx
        .svc
        .repository()
        .get_dual_persona_review(&branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(old_row.status, "stale");
    assert_eq!(
        old_row.rounds_completed, 1,
        "late completion overwrote the stale row"
    );

    let checkpoint = auto_drive_to_block_or_complete(&fx).await;
    assert_eq!(checkpoint["status"], "completed", "{checkpoint:?}");
    let fresh_row = fx
        .svc
        .repository()
        .get_dual_persona_review(&branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(fresh_row.status, "current");
    assert_eq!(fresh_row.rounds_completed, 2);
    assert_ne!(
        fresh_row.scene_revision_fingerprint,
        old_row.scene_revision_fingerprint
    );
    let mut first_round = 0;
    let mut second_round = 0;
    while let Ok(prompt) = provider.requests.try_recv() {
        if prompt.contains("of a scene draft") {
            assert!(prompt.contains("carried the last lantern"));
            if prompt.contains("round 1") {
                first_round += 1;
            } else if prompt.contains("round 2") {
                second_round += 1;
            } else {
                panic!("review ran beyond the required two fresh rounds");
            }
        }
    }
    assert_eq!((first_round, second_round), (3, 3));
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_minimum_review_collectors_share_work_then_allow_additive_top_up() {
    use spindle_core::models::RunDualPersonaReviewInput;

    let (fx, branch_id, scene_id) = pending_auto_checkpoint().await;
    let mut provider = GatedCheckpointProvider::start(
        axum::http::StatusCode::OK,
        "STRENGTHS:\n- observed\nCONCERNS:\n- none",
    )
    .await;
    provider.install(&fx, "review");
    let input = RunDualPersonaReviewInput {
        project_id: fx.project_id.clone(),
        branch_id: Some(branch_id.clone()),
        scene_id: scene_id.clone(),
        rounds: Some(1),
    };
    let (first, second, third, ()) = tokio::join!(
        fx.svc.ensure_review_rounds(input.clone(), 2),
        fx.svc.ensure_review_rounds(input.clone(), 2),
        fx.svc.ensure_review_rounds(input.clone(), 2),
        async {
            for _ in 0..3 {
                assert!(provider.next_prompt().await.contains("round 1"));
            }
            provider.release.cancel();
        },
    );
    for collected in [first, second, third] {
        let review = collected.unwrap();
        assert_eq!(review.status, "current");
        assert_eq!(review.rounds_completed, 2);
        assert_eq!(review.review_rounds.len(), 2);
    }
    for _ in 0..3 {
        assert!(provider.next_prompt().await.contains("round 2"));
    }
    assert!(
        provider.requests.try_recv().is_err(),
        "collectors repeated provider work"
    );
    let reused = fx.svc.ensure_review_rounds(input.clone(), 2).await.unwrap();
    assert_eq!(reused.rounds_completed, 2);
    assert!(reused.job_id.is_none());
    assert!(
        provider.requests.try_recv().is_err(),
        "cache hit repeated provider work"
    );

    let top_up = fx.svc.run_dual_persona_review(input).await.unwrap();
    assert_eq!(top_up.status, "current");
    assert_eq!(top_up.rounds_completed, 3);
    for _ in 0..3 {
        assert!(provider.next_prompt().await.contains("round 3"));
    }
    assert!(provider.requests.try_recv().is_err());
    let row = fx
        .svc
        .repository()
        .get_dual_persona_review(&branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(row.status, "current");
    assert_eq!(row.rounds_completed, 3);
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_approval_transaction_rejects_review_evidence_staled_before_publish() {
    use spindle_core::models::RunDualPersonaReviewInput;

    let (fx, branch_id, scene_id) = pending_auto_checkpoint().await;
    let repo = fx.svc.repository();
    let banked = fx
        .svc
        .run_dual_persona_review(RunDualPersonaReviewInput {
            project_id: fx.project_id.clone(),
            branch_id: Some(branch_id.clone()),
            scene_id: scene_id.clone(),
            rounds: Some(2),
        })
        .await
        .unwrap();
    assert_eq!(banked.status, "current");
    assert_eq!(banked.rounds_completed, 2);
    let review = repo
        .get_current_dual_persona_review(&branch_id, &scene_id, 2)
        .await
        .unwrap()
        .unwrap();
    let (mut run, chapters, scenes, mut checkpoints, updated_at, plan_revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoints[0].status, "pending_review");
    run.status = "completed".into();
    checkpoints[0].status = "reviewed".into();

    revise_sampled_scene(&fx, &scene_id).await;
    let (_, _, _, _, after_edit, _) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        updated_at, after_edit,
        "an ordinary run revision CAS cannot detect this edit"
    );
    assert!(
        !repo
            .try_save_authoring_checkpoint_review(
                run,
                chapters,
                scenes,
                checkpoints,
                updated_at,
                plan_revisions,
                vec![(scene_id, review.scene_revision_fingerprint)],
                2,
            )
            .await
            .unwrap(),
        "publishing the checkpoint must revalidate sampled evidence in its write transaction"
    );
    let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(checkpoints[0].status, "pending_review");
    auto_shutdown(fx).await;
}

async fn save_checkpoint_review_split(
    fx: &AutoCheckpointFixture,
    scene_id: &str,
    summary: &str,
    full_text: &str,
) {
    let input = serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "summary": summary,
        "full_text": full_text,
        "content_rating": "general",
        "tone": "solemn"
    }))
    .unwrap();
    assert_eq!(
        fx.svc.save_scene_draft(input).await.unwrap().scene_id,
        scene_id
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_rejects_late_review_after_summary_prose_boundary_moves() {
    use spindle_core::models::RunDualPersonaReviewInput;

    let (fx, branch_id, scene_id) = pending_auto_checkpoint().await;
    let repo = fx.svc.repository();
    save_checkpoint_review_split(&fx, &scene_id, "A", "B\nC").await;
    let input = RunDualPersonaReviewInput {
        project_id: fx.project_id.clone(),
        branch_id: Some(branch_id.clone()),
        scene_id: scene_id.clone(),
        rounds: Some(2),
    };
    let banked = fx.svc.run_dual_persona_review(input.clone()).await.unwrap();
    assert_eq!(banked.status, "current");
    assert_eq!(banked.rounds_completed, 2);
    let evidence = repo
        .get_current_dual_persona_review(&branch_id, &scene_id, 2)
        .await
        .unwrap()
        .unwrap();
    let (mut run, chapters, scenes, mut checkpoints, revision, plan_revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoints[0].status, "pending_review");
    run.status = "completed".into();
    checkpoints[0].status = "reviewed".into();

    let mut provider = GatedCheckpointProvider::start(
        axum::http::StatusCode::OK,
        "STRENGTHS:\n- observed\nCONCERNS:\n- none",
    )
    .await;
    provider.install(&fx, "review");
    let (late_job, ()) = tokio::join!(
        fx.svc.run_dual_persona_review(RunDualPersonaReviewInput {
            rounds: Some(1),
            ..input.clone()
        }),
        async {
            for _ in 0..3 {
                let prompt = provider.next_prompt().await;
                assert!(prompt.contains("round 3"));
                assert!(prompt.contains("B\nC"));
            }
            save_checkpoint_review_split(&fx, &scene_id, "A\nB", "C").await;
            let live = repo.get_scene(&scene_id).await.unwrap();
            assert_eq!(live.summary, "A\nB");
            assert_eq!(live.full_text, "C");
            let stale = repo
                .get_dual_persona_review(&branch_id, &scene_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stale.status, "stale");
            assert_eq!(stale.rounds_completed, 2);
            provider.release.cancel();
        },
    );
    let late_job = late_job.unwrap();
    let new_row = repo
        .get_dual_persona_review(&branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    let approved = repo
        .try_save_authoring_checkpoint_review(
            run,
            chapters,
            scenes,
            checkpoints,
            revision,
            plan_revisions,
            vec![(
                scene_id.clone(),
                evidence.scene_revision_fingerprint.clone(),
            )],
            2,
        )
        .await
        .unwrap();
    let (_, _, _, persisted) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(
        !approved && persisted[0].status == "pending_review",
        "old review reauthorized edited prose; publication={approved}, checkpoint={}, job={}, row={} ({} rounds), fingerprint unchanged={}",
        persisted[0].status,
        late_job.status,
        new_row.status,
        new_row.rounds_completed,
        new_row.scene_revision_fingerprint == evidence.scene_revision_fingerprint,
    );
    assert_eq!(late_job.status, "stale");
    assert_eq!(new_row.status, "stale");
    assert_eq!(new_row.id, evidence.id);
    assert_eq!(new_row.rounds_completed, 2);

    let refreshed = fx.svc.ensure_review_rounds(input, 2).await.unwrap();
    assert_eq!(refreshed.status, "current");
    assert_eq!(refreshed.rounds_completed, 2);
    for round in 1..=2 {
        for _ in 0..3 {
            let prompt = provider.next_prompt().await;
            assert!(prompt.contains(&format!("round {round}")));
            assert!(prompt.contains("Full prose:\nC"));
        }
    }
    assert!(provider.requests.try_recv().is_err());
    let fresh = repo
        .get_current_dual_persona_review(&branch_id, &scene_id, 2)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        fresh.scene_revision_fingerprint,
        evidence.scene_revision_fingerprint
    );
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_requires_fresh_rounds_for_a_legacy_review_fingerprint() {
    use spindle_adapters::ai::DispatchRecord;
    use spindle_core::models::RunDualPersonaReviewInput;

    // SHA-256 of the former newline-delimited encoding of this fixture.
    const LEGACY_FINGERPRINT: &str =
        "9226623c626ba90828db72553db618fd6a8a7e2d023cbc85c7da3d9f29a5f2f5";

    let (fx, branch_id, scene_id) = pending_auto_checkpoint().await;
    let repo = fx.svc.repository();
    save_checkpoint_review_split(&fx, &scene_id, "A", "B\nC").await;
    let live = repo.get_scene(&scene_id).await.unwrap();
    assert_eq!(live.summary, "A");
    assert_eq!(live.full_text, "B\nC");
    assert_eq!(live.content_rating, "General");
    assert_eq!(live.tone.as_deref(), Some("solemn"));
    let input = RunDualPersonaReviewInput {
        project_id: fx.project_id.clone(),
        branch_id: Some(branch_id.clone()),
        scene_id: scene_id.clone(),
        rounds: Some(2),
    };
    let banked = fx.svc.run_dual_persona_review(input.clone()).await.unwrap();
    assert_eq!(banked.rounds_completed, 2);
    let review_id = banked.review_id.clone();
    let staged = repo
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE dual_persona_review SET scene_revision_fingerprint = ?1 WHERE id = ?2",
                (LEGACY_FINGERPRINT, review_id),
            )
        })
        .await
        .unwrap();
    assert_eq!(staged, 1, "fixture must contain a persisted legacy review");
    let legacy = repo
        .get_dual_persona_review(&branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(legacy.scene_revision_fingerprint, LEGACY_FINGERPRINT);
    assert_eq!(legacy.rounds_completed, 2);
    assert_eq!(legacy.status, "current");

    let (mut run, chapters, scenes, mut checkpoints, revision, plan_revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoints[0].status, "pending_review");
    run.status = "completed".into();
    checkpoints[0].status = "reviewed".into();
    let published = repo
        .try_save_authoring_checkpoint_review(
            run,
            chapters,
            scenes,
            checkpoints,
            revision,
            plan_revisions,
            vec![(scene_id.clone(), LEGACY_FINGERPRINT.into())],
            2,
        )
        .await
        .unwrap();
    assert!(
        !published,
        "a legacy fingerprint cannot prove what prose was reviewed"
    );
    assert!(
        repo.get_current_dual_persona_review(&branch_id, &scene_id, 2)
            .await
            .unwrap()
            .is_none()
    );
    let resource = Box::pin(
        fx.svc
            .read_project_resource(&fx.project_id, "dual-persona-reviews"),
    )
    .await
    .unwrap();
    let resource = &resource["entries"];
    assert_eq!(resource[0]["review_id"], banked.review_id);
    assert_eq!(resource[0]["status"], "stale");
    assert_eq!(resource[0]["rounds_completed"], 2);
    assert_eq!(resource[0]["review_rounds"].as_array().unwrap().len(), 2);

    let count_persona_calls = || {
        fx.dispatch_log
            .lock()
            .unwrap()
            .iter()
            .filter(|record| {
                matches!(
                    record,
                    DispatchRecord::Dispatch { route, prompt, .. }
                        if route == "review" && prompt.contains("of a scene draft")
                )
            })
            .count()
    };
    let before = count_persona_calls();
    assert_eq!(before, 6);
    let refreshed = fx.svc.ensure_review_rounds(input, 2).await.unwrap();
    assert_eq!(refreshed.status, "current");
    assert_eq!(refreshed.rounds_completed, 2);
    assert_ne!(refreshed.review_id, banked.review_id);
    assert_eq!(
        count_persona_calls() - before,
        6,
        "both rounds need fresh review"
    );

    let reopened = Repository::with_model_router(
        SqlitePool::open(&fx._tmp.path().join("test_auto_checkpoint.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    );
    let current = reopened
        .get_current_dual_persona_review(&branch_id, &scene_id, 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current.id, refreshed.review_id);
    assert_ne!(current.scene_revision_fingerprint, LEGACY_FINGERPRINT);
    let (_, _, _, checkpoints) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoints[0].status, "pending_review");
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replan_amendment_invalidates_pending_scene_artifact_before_next_draft() {
    // Regression test for amendment artifact invalidation: a pending scene in an
    // active authoring run already has a pre-amendment SceneGenerationArtifact on
    // disk (e.g., generation finished before save_scene_draft failed). Applying a
    // scene_replace amendment to that chapter must invalidate the pre-amendment
    // selection so the next draft publishes a revision-stamped generation from
    // the amended plan without reusing the stale prose/package.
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

    // Reseeding leaves the scene unselected and preserves unrecorded legacy bytes.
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
    assert_eq!(run_scenes[0].scene_artifact_path, None);

    // Execute the draft step under the new plan revision and never save the
    // prose from the unowned legacy file.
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

    let generated_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    assert!(
        generated_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("scene-001-r1.")
    );
    assert!(
        generated_path.exists(),
        "fresh revision-stamped artifact must be written at {}",
        generated_path.display()
    );
    let artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(generated_path).unwrap()).unwrap();
    assert_eq!(artifact["owner"]["source_revision"], "1");
    assert_eq!(artifact["owner"]["run_id"], fx.run_id);
    assert!(
        artifact["prompt"]
            .as_str()
            .unwrap()
            .contains("Mara inspects the amended breach")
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
    //    and reseeding chapter 1 scene 1).
    //    `try_save_authoring_run_handoff` must reject the stale pre-amendment snapshot, reload and
    //    reconcile the reseeded run, and bind `handoff_plan_revision = Some(1)`.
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
        ch1_sc1.scene_artifact_path, None,
        "a draft handoff leaves selection empty until a package is published"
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
                handoff_id: None,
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
            save_operation: None,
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
    //    and reseeding chapter 2 scene 1).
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
        replacement_for_revision: None,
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

    let (_, _, scenes_after_revise_handoff, _, _, plan_revisions) = fx
        .svc
        .repository()
        .get_authoring_run_with_plan_revisions(&fx.run_id)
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
    assert_eq!(plan_revisions.get(&2), Some(&1));
    let ch2_sc1_after_revise = scenes_after_revise_handoff
        .iter()
        .find(|sc| sc.chapter_number == 2 && sc.scene_order == 1)
        .unwrap();
    assert_eq!(
        ch2_sc1_after_revise.scene_artifact_path, None,
        "ReviseScene handoff must leave the concurrently reseeded scene unselected"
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
    explicit_decoupled_revise_loop(Some("agent")).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hybrid_explicit_scene_revision_uses_cleared_draft_route() {
    explicit_decoupled_revise_loop(None).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn hybrid_explicit_revision_stops_without_rating_coverage_and_retries_once() {
    explicit_decoupled_revise_loop(Some("hybrid")).await;
}

async fn explicit_decoupled_revise_loop(execute_mode: Option<&str>) {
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
    std::fs::write(&config_path, &config_content).unwrap();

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

    let mut exec_args = serde_json::json!({
        "project_id": project.project_id,
        "run_id": run_id,
    });
    if let Some(mode) = execute_mode {
        exec_args["mode"] = serde_json::json!(mode);
    }
    let mut executed_actions = Vec::new();
    let mut tested_missing_coverage = false;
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
        if execute_mode.is_none() {
            assert!(
                !val["message"]
                    .as_str()
                    .unwrap_or_default()
                    .contains("Host revision required"),
                "Hybrid revision unexpectedly delegated to host: {:?}",
                val["next_action"]
            );
        }
        if execute_mode == Some("hybrid")
            && !tested_missing_coverage
            && action.contains("verify scene")
        {
            let restricted = tmp.path().join("restricted.toml");
            let general_only = config_content
                .replacen(
                    r#"ratings = ["general", "explicit"]"#,
                    r#"ratings = ["general"]"#,
                    1,
                )
                .replacen("rating = \"explicit\"\n", "", 1);
            std::fs::write(&restricted, general_only).unwrap();
            let configure = |path: &std::path::Path| {
                svc.configure_agents(ConfigureAgentsInput {
                    config_path: Some(path.to_string_lossy().to_string()),
                })
                .unwrap();
            };
            let before = std::fs::read(selected_scene_artifact(&svc, &run_id, 1, 1).await).unwrap();
            let calls = dispatch_log.lock().unwrap().len();
            configure(&restricted);
            let refused = router
                .call_tool("authoring_execute_next", exec_args.as_object())
                .await
                .unwrap();
            assert_eq!(
                refused.is_error,
                Some(true),
                "expected uncovered route to stop: {refused:?}"
            );
            let reason = format!("{refused:?}");
            assert!(
                reason.contains("draft") && reason.contains("explicit"),
                "{reason}"
            );
            assert_eq!(dispatch_log.lock().unwrap().len(), calls);
            let (_, _, rows, _) = svc
                .repository()
                .get_authoring_run(&run_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(rows[0].revise_attempts, 0);
            assert_eq!(rows[0].verify_status.as_deref(), Some("findings"));
            let old = svc
                .repository()
                .get_scene(rows[0].scene_id.as_deref().unwrap())
                .await
                .unwrap();
            assert!(!old.full_text.contains("HEALED_EXPLICIT_PROSE_MARKER"));
            assert_eq!(
                std::fs::read(selected_scene_artifact(&svc, &run_id, 1, 1).await).unwrap(),
                before
            );
            configure(&config_path);
            tested_missing_coverage = true;
        }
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

    assert_eq!(tested_missing_coverage, execute_mode == Some("hybrid"));
    assert_eq!(
        executed_actions
            .iter()
            .filter(|action| action.contains("revise scene"))
            .count(),
        1
    );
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

    let artifact: spindle_harness::artifacts::SceneGenerationArtifact = serde_json::from_slice(
        &std::fs::read(selected_scene_artifact(&svc, &run_id, 1, 1).await).unwrap(),
    )
    .unwrap();
    let generation = artifact.generation_id.expect("revised generation");
    let receipt = svc
        .repository()
        .get_generation_receipt(&generation)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(receipt.agent_id, "venice-draft");
    assert_eq!(receipt.route, "draft");
    assert_eq!(
        receipt.claimed_scene_key,
        Some(format!("{}|1|1|1", project.project_id))
    );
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

async fn plan_second_book_for_artifact_test(fx: &MiningRunFixture) {
    let repo = fx.svc.repository();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    fx.svc
        .plan_chapter(PlanChapterInput {
            project_id: fx.project_id.clone(),
            book_number: 2,
            chapter_number: 1,
            pov_character_id: plan.pov_character_id,
            synopsis: "Second watch.".into(),
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
            scenes: vec![PlanChapterSceneInput {
                scene_order: 1,
                summary: "Mara leaves the gate.".into(),
                character_ids: plan.scenes[0].character_ids.clone(),
                location_id: plan.scenes[0].location_id.clone(),
                content_rating: Some(ContentRating::General),
                purpose: "establishing".into(),
                research_required: Some(false),
                ..Default::default()
            }],
        })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_resolves_a_book_from_the_chapter_id() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let chapter = repo
        .get_chapter_by_number(&fx.project_id, 1, 1)
        .await
        .unwrap();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let request = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id,
        "chapter_id": chapter.id, "chapter_number": 1, "scene_order": 1,
        "full_text": "Mara kept the iron key.", "summary": "The iron key.",
        "content_rating": "general", "continuity_notes": ["No new facts."]
    });
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", request.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    let saved = saved.structured_content.unwrap();
    assert_eq!(saved["status"], "saved");
    let reopened = Repository::with_model_router(
        SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    );
    let (_, _, scenes, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let id = saved["scene_id"].as_str().unwrap();
    assert_eq!(scenes[0].scene_id.as_deref(), Some(id));
    let scene = reopened.get_scene(id).await.unwrap();
    assert_eq!(scene.book_number, 1);
    assert_eq!(scene.chapter_id, chapter.id);
    assert_eq!(scene.full_text, "Mara kept the iron key.");
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_books_keep_independent_run_artifacts_at_the_same_position() {
    use spindle_harness::artifacts::SceneGenerationArtifact;
    let mut fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "The red lamp went out at dawn.").await;
    let first_run_id = fx.run_id.clone();
    let repo = fx.svc.repository();
    let (first, _, scenes, _) = repo
        .get_authoring_run(&first_run_id)
        .await
        .unwrap()
        .unwrap();
    let first_path = spindle_adapters::workspace::runtime_dir(&fx.data_dir)
        .join(&first.artifacts_dir)
        .join(scenes[0].scene_artifact_path.as_ref().unwrap());
    let read = || {
        serde_json::from_slice::<SceneGenerationArtifact>(&std::fs::read(&first_path).unwrap())
            .unwrap()
            .package
            .unwrap()
            .full_text
    };
    assert_eq!(read(), "The red lamp went out at dawn.");
    plan_second_book_for_artifact_test(&fx).await;
    let args = serde_json::json!({"project_id": fx.project_id, "book_number": 2,
        "start_chapter": 1, "end_chapter": 1, "checkpoint_interval": 1});
    let result = fx
        .router
        .call_tool("authoring_start_run", args.as_object())
        .await
        .unwrap();
    let second = result.structured_content.unwrap();
    assert_eq!(second["status"], "active", "{second:?}");
    fx.run_id = second["run_id"].as_str().unwrap().to_owned();
    assert_ne!(fx.run_id, first_run_id);
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{pause:?}"
    );
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "book_number": 2,
        "chapter_number": 1, "scene_order": 1, "full_text": "A green lamp appeared at dusk.",
        "summary": "Second watch.", "content_rating": "general", "continuity_notes": ["No new facts."]});
    let result = fx
        .router
        .call_tool("authoring_save_scene_draft", args.as_object())
        .await
        .unwrap();
    assert_eq!(
        result.structured_content.as_ref().unwrap()["status"],
        "saved",
        "{result:?}"
    );
    let after = read();
    shutdown(fx).await;
    assert_eq!(
        after, "The red lamp went out at dawn.",
        "Book 2 replaced the saved package for book 1"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_rejects_book_mismatch_before_changing_the_run() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    plan_second_book_for_artifact_test(&fx).await;
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{pause:?}"
    );
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "book_number": 2,
        "chapter_number": 1, "scene_order": 1, "full_text": "Book two in a book one run.",
        "summary": "Wrong book.", "content_rating": "general", "continuity_notes": ["No new facts."]});
    let result = fx
        .router
        .call_tool("authoring_save_scene_draft", args.as_object())
        .await
        .unwrap();
    let (_, _, scenes, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let branch = fx
        .svc
        .repository()
        .get_active_branch(&fx.project_id)
        .await
        .unwrap();
    let other = fx
        .svc
        .repository()
        .find_scene_by_natural_key(&fx.project_id, &branch.id, 2, 1, 1)
        .await
        .unwrap();
    shutdown(fx).await;
    assert!(
        result.is_error == Some(true) && scenes[0].scene_id.is_none() && other.is_none(),
        "Book 1 run accepted a book 2 save: {result:?}, scene {:?}",
        scenes[0].scene_id
    );
}

fn host_run_target_save(
    fx: &MiningRunFixture,
) -> spindle_core::models::AuthoringSaveSceneDraftInput {
    serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "content_rating": "general",
        "full_text": "Mara held the iron key.", "summary": "Mara kept the key.",
        "continuity_notes": ["No new facts."],
    }))
    .unwrap()
}

async fn reopen_host_run_target_fixture(fx: &MiningRunFixture) -> Repository {
    Repository::with_model_router(
        SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    )
}

async fn host_run_target_snapshot(
    repo: &Repository,
    run_id: &str,
    placements: &[(&str, &str)],
) -> serde_json::Value {
    let run = repo.get_authoring_run(run_id).await.unwrap().unwrap();
    let mut manuscripts = Vec::new();
    for (project, branch) in placements {
        manuscripts.push(
            repo.list_scenes_by_project_and_branch(project, branch)
                .await
                .unwrap(),
        );
    }
    fn artifact_contents(
        path: &std::path::Path,
        files: &mut BTreeMap<std::path::PathBuf, Vec<u8>>,
    ) {
        if !path.exists() {
            return;
        }
        for entry in std::fs::read_dir(path).unwrap() {
            let entry = entry.unwrap();
            if entry.file_type().unwrap().is_dir() {
                artifact_contents(&entry.path(), files);
            } else {
                files.insert(entry.path(), std::fs::read(entry.path()).unwrap());
            }
        }
    }
    let mut files = BTreeMap::new();
    artifact_contents(
        &stored_run_artifacts_root(repo.data_dir(), &run.0.artifacts_dir),
        &mut files,
    );
    serde_json::to_value((run, manuscripts, files)).unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_refuses_wrong_placement_at_preflight() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    plan_second_book_for_artifact_test(&fx).await;
    let other = fx
        .svc
        .create_project(CreateProjectInput {
            name: "Other Manuscript".to_owned(),
            project_type: "novel".to_owned(),
            genre: "fantasy".to_owned(),
            reader_contract: ReaderContract {
                promise: "A separate story.".to_owned(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    repo.ensure_chapter(&other.project_id, 1, 1).await.unwrap();
    repo.ensure_chapter(&fx.project_id, 1, 2).await.unwrap();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let other_branch = repo.get_active_branch(&other.project_id).await.unwrap();
    let placements = [
        (&*fx.project_id, &*branch.id),
        (&*other.project_id, &*other_branch.id),
    ];
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;

    let input = host_run_target_save(&fx);
    let mut wrong_book = input.clone();
    wrong_book.book_number = 2;
    let mut wrong_project = input.clone();
    wrong_project.project_id = other.project_id.clone();
    let mut wrong_chapter = input.clone();
    wrong_chapter.chapter_number = 2;
    let mut wrong_order = input.clone();
    wrong_order.scene_order = 2;
    let mut wrong_chapter_id = input;
    wrong_chapter_id.chapter_id = Some(
        repo.get_chapter_by_number(&fx.project_id, 2, 1)
            .await
            .unwrap()
            .id,
    );

    let mut wrong_implicit_book = wrong_chapter_id.clone();
    wrong_implicit_book.book_number = 0;

    let mut reached_writer = Vec::new();
    for (case, input) in [
        ("book", wrong_book),
        ("project", wrong_project),
        ("chapter", wrong_chapter),
        ("order", wrong_order),
        ("chapter ID", wrong_chapter_id),
        ("chapter ID with implicit book", wrong_implicit_book),
    ] {
        let calls = std::sync::atomic::AtomicUsize::new(0);
        let refused = fx
            .router
            .handle_authoring_save_scene_draft_with_seam(input, || async {
                calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            })
            .await;
        assert!(refused.is_err(), "accepted the wrong {case}: {refused:?}");
        if calls.load(std::sync::atomic::Ordering::SeqCst) != 0 {
            reached_writer.push(case);
        }
    }
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert_eq!(
        host_run_target_snapshot(&reopened, &fx.run_id, &placements).await,
        before
    );
    shutdown(fx).await;
    assert!(
        reached_writer.is_empty(),
        "invalid placements passed preflight: {reached_writer:?}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_rechecks_branch_and_plan_before_any_scene_write() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    plan_second_book_for_artifact_test(&fx).await;
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let child = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "simultaneous manuscript branch".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(branch.id.clone()),
        })
        .await
        .unwrap();
    let placements = [
        (&*fx.project_id, &*branch.id),
        (&*fx.project_id, &*child.branch_id),
    ];
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER a2_probe_scene_write BEFORE INSERT ON scene
        BEGIN SELECT RAISE(ABORT, 'A2 scene insert reached'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let branch_error = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            fx.svc
                .switch_branch(SwitchBranchInput {
                    project_id: fx.project_id.clone(),
                    branch_id: child.branch_id.clone(),
                })
                .await
                .unwrap();
        })
        .await
        .unwrap_err();
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert_eq!(
        reopened.get_active_branch(&fx.project_id).await.unwrap().id,
        child.branch_id
    );
    assert_eq!(
        host_run_target_snapshot(&reopened, &fx.run_id, &placements).await,
        before
    );
    let branch_preflight_calls = std::sync::atomic::AtomicUsize::new(0);
    let wrong_branch = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            branch_preflight_calls.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .await
        .unwrap_err();
    assert_eq!(
        host_run_target_snapshot(&reopened, &fx.run_id, &placements).await,
        before
    );
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: branch.id.clone(),
        })
        .await
        .unwrap();

    let mut after_new_handoff = None;
    let plan_error = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            assert_eq!(
                repo.set_chapter_plan_revision(&fx.project_id, &branch.id, 1, 1, 1)
                    .await
                    .unwrap(),
                1
            );
            let newer = execute_next(&fx).await;
            assert!(
                newer["message"]
                    .as_str()
                    .unwrap()
                    .contains("Host draft required")
            );
            let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
            assert_eq!(
                scenes[0].draft_diagnostics.as_ref().unwrap()["handoff_plan_revision"],
                1
            );
            after_new_handoff = Some(host_run_target_snapshot(repo, &fx.run_id, &placements).await);
        })
        .await
        .unwrap_err();
    assert_eq!(
        host_run_target_snapshot(&reopened, &fx.run_id, &placements).await,
        after_new_handoff.unwrap()
    );
    let plan = reopened
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap();
    assert_eq!(
        plan.iter()
            .find(|p| p.book_number == 1)
            .unwrap()
            .plan_revision,
        Some(1)
    );
    shutdown(fx).await;
    let preflight_calls = branch_preflight_calls.load(std::sync::atomic::Ordering::SeqCst);
    assert!(
        preflight_calls == 0
            && format!("{branch_error:#}").contains("active branch")
            && format!("{plan_error:#}").contains("plan revision"),
        "expected target validation before persistence, got wrong branch after {preflight_calls} preflight calls: {wrong_branch:#}; branch race: {branch_error:#}; plan race: {plan_error:#}"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_uses_selected_handoff_for_save_and_keep_existing() {
    use spindle_harness::artifacts::SceneGenerationArtifact;

    let mut fx = mining_run_fixture("", Some("disabled")).await;
    let stale_run = fx.run_id.clone();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    assert_eq!(
        repo.set_chapter_plan_revision(&fx.project_id, &branch.id, 1, 1, 1)
            .await
            .unwrap(),
        1
    );
    let start = serde_json::json!({"project_id": fx.project_id, "book_number": 1,
        "start_chapter": 1, "end_chapter": 1, "checkpoint_interval": 1});
    let result = fx
        .router
        .call_tool("authoring_start_run", start.as_object())
        .await
        .unwrap();
    let result = result.structured_content.unwrap();
    assert_eq!(result["status"], "active");
    fx.run_id = result["run_id"].as_str().unwrap().to_owned();
    assert_ne!(stale_run, fx.run_id);
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let (_, _, stale_scenes, _) = repo.get_authoring_run(&stale_run).await.unwrap().unwrap();
    let (_, _, live_scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        stale_scenes[0].draft_diagnostics.as_ref().unwrap()["handoff_plan_revision"],
        0
    );
    assert_eq!(
        live_scenes[0].draft_diagnostics.as_ref().unwrap()["handoff_plan_revision"],
        1
    );
    let placements = [(&*fx.project_id, &*branch.id)];
    let stale_before = host_run_target_snapshot(repo, &stale_run, &[]).await;
    let input = host_run_target_save(&fx);
    let output = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            serde_json::to_value(&input).unwrap().as_object(),
        )
        .await
        .unwrap();
    assert_eq!(
        output.is_error,
        Some(false),
        "valid selected run blocked by another run: {output:?}"
    );
    let output = output.structured_content.unwrap();
    assert_eq!(output["status"], "saved");
    let scene_id = output["scene_id"].as_str().unwrap();
    let initial_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let initial_bytes = std::fs::read(&initial_path).unwrap();

    let mut keep = input.clone();
    keep.full_text = "_keep_existing_".to_owned();
    keep.summary = "Updated continuity summary.".to_owned();
    let kept = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            serde_json::to_value(&keep).unwrap().as_object(),
        )
        .await
        .unwrap();
    assert_eq!(kept.is_error, Some(false), "{kept:?}");
    let kept = kept.structured_content.unwrap();
    assert_eq!(kept["status"], "updated");
    assert_eq!(kept["scene_id"], scene_id);
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let scene = reopened.get_scene(scene_id).await.unwrap();
    assert_eq!(scene.full_text, input.full_text);
    assert_eq!(scene.summary, keep.summary);
    let (run, _, scenes, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].scene_id.as_deref(), Some(scene_id));
    assert_eq!(scenes[0].phase, "draft_saved");
    let path = stored_run_artifacts_root(repo.data_dir(), &run.artifacts_dir)
        .join(scenes[0].scene_artifact_path.as_ref().unwrap());
    assert_ne!(initial_path, path);
    assert_eq!(std::fs::read(initial_path).unwrap(), initial_bytes);
    let artifact: SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let package = artifact.package.unwrap();
    assert_eq!(package.full_text, input.full_text);
    assert_eq!(package.summary, keep.summary);
    reopened
        .verify_authoring_manuscript_revision(
            &fx.run_id,
            scene_id,
            artifact.manuscript_revision.as_deref(),
        )
        .await
        .unwrap();
    assert_eq!(
        host_run_target_snapshot(&reopened, &stale_run, &[]).await,
        stale_before
    );

    let before_refusal = host_run_target_snapshot(&reopened, &fx.run_id, &placements).await;
    keep.run_id = Some(stale_run.clone());
    let refused = fx
        .router
        .call_tool(
            "authoring_save_scene_draft",
            serde_json::to_value(&keep).unwrap().as_object(),
        )
        .await
        .unwrap();
    assert_eq!(refused.is_error, Some(true), "{refused:?}");
    assert_eq!(
        host_run_target_snapshot(&reopened, &fx.run_id, &placements).await,
        before_refusal
    );
    assert_eq!(
        host_run_target_snapshot(&reopened, &stale_run, &[]).await,
        stale_before
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_rechecks_replaced_plan_before_scene_insert() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let original = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let placements = [(&*fx.project_id, &*branch.id)];
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let (_, _, scenes, _, _, plans) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(plans.get(&1), Some(&0));
    assert_eq!(
        scenes[0].draft_diagnostics.as_ref().unwrap()["handoff_plan_revision"],
        0
    );
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    let input = PlanChapterInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: original.pov_character_id.clone(),
        synopsis: "Replace the iron-key assignment with a different scene".into(),
        target_theme_ids: vec![],
        target_conflict_ids: vec![],
        target_plot_line_ids: vec![],
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara drops the key and abandons the gate.".into(),
            character_ids: original.scenes[0].character_ids.clone(),
            location_id: original.scenes[0].location_id.clone(),
            content_rating: Some(ContentRating::Explicit),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    };
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER a2_plan_replacement_write_probe BEFORE INSERT ON scene
            BEGIN SELECT RAISE(ABORT, 'A2 stale draft reached scene insert'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            let args = serde_json::to_value(&input).unwrap();
            let change = fx
                .router
                .call_tool("plan_chapter", args.as_object())
                .await
                .unwrap();
            assert_eq!(change.is_error, Some(false), "replan failed: {change:?}");
        })
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let new_plan = reopened
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    assert_ne!(original.id, new_plan.id);
    assert_eq!(original.plan_revision, None);
    assert_eq!(new_plan.plan_revision, Some(1));
    assert_eq!(
        new_plan.scenes[0].content_rating,
        Some(ContentRating::Explicit)
    );
    let (_, _, scenes, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let manuscript = reopened
        .find_scene_by_natural_key(&fx.project_id, &branch.id, 1, 1, 1)
        .await
        .unwrap();
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placements).await;
    let version_count = reopened
        .pool()
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM scene_version", [], |row| {
                row.get::<_, usize>(0)
            })
        })
        .await
        .unwrap();
    assert_eq!(version_count, 0);
    assert!(format!("{:#}", result.as_ref().unwrap_err()).contains("stale host draft handoff"));
    shutdown(fx).await;
    assert!(
        before == after,
        "stale General save should fail after replacement by an Explicit plan; result: {result:?}; scene pointer: {:?}; persisted rating: {:?}; manuscript: {:?}; unchanged state: {}",
        scenes[0].scene_id,
        manuscript.as_ref().map(|scene| &scene.content_rating),
        manuscript.as_ref().map(|scene| &scene.full_text),
        before == after
    );
}

async fn replace_host_handoff_plan(
    service: &SqliteSpindleService,
    router: &crate::tools::ToolRouter,
    project_id: &str,
    book_number: i32,
    content_rating: ContentRating,
) -> String {
    let repo = service.repository();
    let current = repo
        .list_chapter_plans_by_project(project_id)
        .await
        .unwrap()
        .into_iter()
        .find(|plan| plan.book_number == book_number && plan.chapter_number == 1)
        .unwrap();
    let input = PlanChapterInput {
        project_id: project_id.to_owned(),
        book_number,
        chapter_number: 1,
        pov_character_id: current.pov_character_id,
        synopsis: current.synopsis,
        target_theme_ids: vec![],
        target_conflict_ids: vec![],
        target_plot_line_ids: vec![],
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: current.scenes[0].summary.clone(),
            character_ids: current.scenes[0].character_ids.clone(),
            location_id: current.scenes[0].location_id.clone(),
            content_rating: Some(content_rating),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    };
    let args = serde_json::to_value(input).unwrap();
    let result = router
        .call_tool("plan_chapter", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    result.structured_content.unwrap()["chapter_plan_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_existing_handoff_is_stale_before_writing_after_plan_replacement() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let placements = [(&*fx.project_id, &*branch.id)];
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    let plan_id = replace_host_handoff_plan(
        &fx.svc,
        &fx.router,
        &fx.project_id,
        1,
        ContentRating::Explicit,
    )
    .await;
    let preflight = std::sync::atomic::AtomicUsize::new(0);
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            preflight.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
        })
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placements).await;
    assert!(
        result.is_err()
            && preflight.load(std::sync::atomic::Ordering::SeqCst) == 0
            && after == before,
        "a stale request passed preflight after replacement: {result:?}, state unchanged {}",
        after == before
    );
    let stored = reopened.get_chapter_plan(&plan_id).await.unwrap();
    assert_eq!(
        stored.scenes[0].content_rating,
        Some(ContentRating::Explicit)
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_rating_only_replacement_cannot_refresh_a_stale_general_handoff() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    replace_host_handoff_plan(
        &fx.svc,
        &fx.router,
        &fx.project_id,
        1,
        ContentRating::Explicit,
    )
    .await;
    let refreshed = execute_next(&fx).await;
    assert_eq!(
        refreshed["status"], "blocked",
        "rating-only replan reissued a stale General handoff: {refreshed:?}"
    );
    let refused = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            panic!("rating drift reached the draft writer");
        })
        .await;
    assert!(refused.is_err(), "{refused:?}");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let branch = reopened.get_active_branch(&fx.project_id).await.unwrap();
    assert!(
        reopened
            .find_scene_by_natural_key(&fx.project_id, &branch.id, 1, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_direct_host_save_refuses_a_rating_replaced_before_any_handoff() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let placements = [(&*fx.project_id, &*branch.id)];
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    replace_host_handoff_plan(
        &fx.svc,
        &fx.router,
        &fx.project_id,
        1,
        ContentRating::Explicit,
    )
    .await;
    let mut writer_called = false;
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            writer_called = true;
        })
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placements).await;
    assert!(
        result.is_err() && !writer_called && after == before,
        "an unrefreshed run saved a General draft for an Explicit plan: {result:?}, unchanged state {}",
        after == before
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_refreshed_host_handoff_accepts_a_compatible_plan_replacement() {
    use spindle_harness::artifacts::SceneGenerationArtifact;
    let fx = mining_run_fixture("", Some("disabled")).await;
    let first = execute_next(&fx).await;
    assert!(
        first["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    replace_host_handoff_plan(
        &fx.svc,
        &fx.router,
        &fx.project_id,
        1,
        ContentRating::General,
    )
    .await;
    let refreshed = execute_next(&fx).await;
    assert!(
        refreshed["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let saved = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {})
        .await
        .unwrap();
    assert_eq!(saved.status, "saved");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, scenes, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].scene_id.as_deref(), Some(saved.scene_id.as_str()));
    let artifact = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let artifact: SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(artifact).unwrap()).unwrap();
    assert_eq!(artifact.source_revision.as_deref(), Some("1"));
    reopened
        .verify_authoring_manuscript_revision(
            &fx.run_id,
            &saved.scene_id,
            artifact.manuscript_revision.as_deref(),
        )
        .await
        .unwrap();
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_agent_draft_retry_cannot_reuse_a_package_for_the_replaced_plan() {
    use spindle_harness::artifacts::SceneGenerationArtifact;
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER a2_interrupt_manuscript BEFORE INSERT ON scene
             BEGIN SELECT RAISE(ABORT, 'interrupt manuscript save'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let execute_args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(format!("{:?}", failed.content).contains("interrupt manuscript save"));
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "pending");
    assert!(rows[0].scene_id.is_none());
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let old_path = root.join(rows[0].scene_artifact_path.as_ref().unwrap());
    let old_bytes = std::fs::read(&old_path).unwrap();
    let old: SceneGenerationArtifact = serde_json::from_slice(&old_bytes).unwrap();
    assert_eq!(old.source_revision.as_deref(), Some("0"));
    let plan_id = replace_host_handoff_plan(
        &fx._svc,
        &fx.router,
        &fx.project_id,
        1,
        ContentRating::Explicit,
    )
    .await;
    assert_eq!(
        repo.get_chapter_plan(&plan_id).await.unwrap().plan_revision,
        Some(1)
    );
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER a2_interrupt_manuscript")?;
            Ok(())
        })
        .await
        .unwrap();

    let retried = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(retried.is_error, Some(false), "{retried:?}");
    assert_eq!(
        count_draft_dispatches(&fx.dispatch_log),
        2,
        "the old plan's package was reused"
    );
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let path = root.join(rows[0].scene_artifact_path.as_ref().unwrap());
    assert_ne!(path, old_path);
    assert_eq!(std::fs::read(old_path).unwrap(), old_bytes);
    let current: SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(current.source_revision.as_deref(), Some("1"));
    assert_ne!(current.generation_id, old.generation_id);
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        current.package.unwrap().full_text
    );
    repo.verify_authoring_manuscript_revision(
        &fx.run_id,
        scene_id,
        current.manuscript_revision.as_deref(),
    )
    .await
    .unwrap();
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_plan_replacement_advances_the_effective_branch_and_book_only() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    plan_second_book_for_artifact_test(&fx).await;
    let parent = repo.get_active_branch(&fx.project_id).await.unwrap();
    let initial = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap();
    assert!(initial.iter().all(|plan| plan.plan_revision.is_none()));
    let parent_plan_id = replace_host_handoff_plan(
        &fx.svc,
        &fx.router,
        &fx.project_id,
        1,
        ContentRating::General,
    )
    .await;
    let parent_plan = repo.get_chapter_plan(&parent_plan_id).await.unwrap();
    let child = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "alternate chapter plan".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(parent.id.clone()),
        })
        .await
        .unwrap();
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
    let inherited = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap();
    assert_eq!(inherited[0].id, parent_plan_id);
    let child_plan_id =
        replace_host_handoff_plan(&fx.svc, &fx.router, &fx.project_id, 1, ContentRating::Teen)
            .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let child_plans = reopened
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap();
    let stored_parent_plan = reopened.get_chapter_plan(&parent_plan_id).await.unwrap();
    assert_eq!(child_plans[0].id, child_plan_id);
    assert_eq!(child_plans[0].branch_id, child.branch_id);
    assert_eq!(
        child_plans[0].scenes[0].content_rating,
        Some(ContentRating::Teen)
    );
    assert_eq!(child_plans[1].id, initial[1].id);
    assert_eq!(child_plans[1].plan_revision, None);
    assert_eq!(stored_parent_plan.branch_id, parent.id);
    assert_eq!(
        stored_parent_plan.scenes[0].content_rating,
        Some(ContentRating::General)
    );
    assert_eq!(stored_parent_plan.plan_revision, parent_plan.plan_revision);
    assert_eq!(stored_parent_plan.plan_revision, Some(1));
    assert_eq!(child_plans[0].plan_revision, Some(2));
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_direct_save_refuses_removed_plan_slot() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let placements = [(&*fx.project_id, &*branch.id)];
    let (_, _, run_scenes, _, _, revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revisions.get(&1), Some(&0));
    assert!(run_scenes[0].draft_diagnostics.is_none());
    let original = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let template = &original.scenes[0];
    let plan_input = PlanChapterInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: original.pov_character_id,
        synopsis: original.synopsis,
        target_theme_ids: vec![],
        target_conflict_ids: vec![],
        target_plot_line_ids: vec![],
        scenes: vec![PlanChapterSceneInput {
            scene_order: 2,
            summary: "Mara drops the key and abandons the gate.".into(),
            character_ids: template.character_ids.clone(),
            location_id: template.location_id.clone(),
            content_rating: Some(ContentRating::Explicit),
            purpose: "establishing".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    };
    let args = serde_json::to_value(&plan_input).unwrap();
    let replan = fx
        .router
        .call_tool("plan_chapter", args.as_object())
        .await
        .unwrap();
    assert_eq!(replan.is_error, Some(false), "{replan:?}");
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    let mut writer_called = false;
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            writer_called = true;
        })
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let new_plan = reopened
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(new_plan.plan_revision, Some(1));
    assert_eq!(new_plan.scenes.len(), 1);
    assert_eq!(new_plan.scenes[0].scene_order, 2);
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placements).await;
    let manuscript = reopened
        .find_scene_by_natural_key(&fx.project_id, &branch.id, 1, 1, 1)
        .await
        .unwrap();
    let version_count = reopened
        .pool()
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM scene_version", [], |row| {
                row.get::<_, usize>(0)
            })
        })
        .await
        .unwrap();
    assert_eq!(version_count, 0);
    shutdown(fx).await;
    assert!(
        result.is_err() && !writer_called && before == after && manuscript.is_none(),
        "removed scene order accepted: {result:?}; expected unchanged state: {}; durable scene: {:?}",
        before == after,
        manuscript.map(|scene| (scene.content_rating, scene.full_text))
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_direct_save_refuses_outdated_inline_rating() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let placements = [(&*fx.project_id, &*branch.id)];
    let (_, _, run_scenes, _, _, revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revisions.get(&1), Some(&0));
    assert!(run_scenes[0].draft_diagnostics.is_none());
    let original = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let template = &original.scenes[0];
    let plan_input = PlanChapterInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: original.pov_character_id,
        synopsis: original.synopsis,
        target_theme_ids: vec![],
        target_conflict_ids: vec![],
        target_plot_line_ids: vec![],
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara drops the key and abandons the gate.".into(),
            character_ids: template.character_ids.clone(),
            location_id: template.location_id.clone(),
            content_rating: None,
            purpose: "establishing rating:explicit".into(),
            research_required: Some(false),
            ..Default::default()
        }],
    };
    let args = serde_json::to_value(&plan_input).unwrap();
    let replan = fx
        .router
        .call_tool("plan_chapter", args.as_object())
        .await
        .unwrap();
    assert_eq!(replan.is_error, Some(false), "{replan:?}");
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    let mut writer_called = false;
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            writer_called = true;
        })
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let new_plan = reopened
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(new_plan.plan_revision, Some(1));
    assert_eq!(new_plan.scenes.len(), 1);
    assert_eq!(new_plan.scenes[0].scene_order, 1);
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placements).await;
    let manuscript = reopened
        .find_scene_by_natural_key(&fx.project_id, &branch.id, 1, 1, 1)
        .await
        .unwrap();
    let version_count = reopened
        .pool()
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM scene_version", [], |row| {
                row.get::<_, usize>(0)
            })
        })
        .await
        .unwrap();
    assert_eq!(version_count, 0);
    shutdown(fx).await;
    assert!(
        result.is_err() && !writer_called && before == after && manuscript.is_none(),
        "old rating accepted: {result:?}; expected unchanged state: {}; durable scene: {:?}",
        before == after,
        manuscript.map(|scene| (scene.content_rating, scene.full_text))
    );
}

async fn replace_handoff_plan_scenes(
    fx: &MiningRunFixture,
    ratings: &[(Option<ContentRating>, &str)],
) -> String {
    let original = fx
        .svc
        .repository()
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let template = &original.scenes[0];
    let args = serde_json::to_value(PlanChapterInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: original.pov_character_id,
        synopsis: original.synopsis,
        target_theme_ids: original.target_theme_ids,
        target_conflict_ids: original.target_conflict_ids,
        target_plot_line_ids: original.target_plot_line_ids,
        scenes: ratings
            .iter()
            .map(|(rating, purpose)| PlanChapterSceneInput {
                scene_order: 1,
                summary: template.summary.clone(),
                character_ids: template.character_ids.clone(),
                location_id: template.location_id.clone(),
                content_rating: rating.clone(),
                purpose: (*purpose).to_owned(),
                research_required: template.research_required,
                ..Default::default()
            })
            .collect(),
    })
    .unwrap();
    let replan = fx
        .router
        .call_tool("plan_chapter", args.as_object())
        .await
        .unwrap();
    assert_eq!(replan.is_error, Some(false), "{replan:?}");
    replan.structured_content.unwrap()["chapter_plan_id"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_matching_inline_and_structured_override_can_start_and_save() {
    use spindle_harness::artifacts::SceneGenerationArtifact;
    for (rating, purpose) in [
        (None, "establishing RaTiNg: GeNeRaL"),
        (Some(ContentRating::General), "establishing rating:explicit"),
    ] {
        let mut fx = mining_run_fixture("", Some("disabled")).await;
        let new_plan = replace_handoff_plan_scenes(&fx, &[(rating, purpose)]).await;
        let start = serde_json::json!({
            "project_id": fx.project_id, "book_number": 1, "start_chapter": 1, "end_chapter": 1, "checkpoint_interval": 1,
        });
        let started = fx
            .router
            .call_tool("authoring_start_run", start.as_object())
            .await
            .unwrap();
        assert_eq!(started.is_error, Some(false), "{started:?}");
        let started = started.structured_content.unwrap();
        assert_eq!(started["status"], "active", "{started:?}");
        fx.run_id = started["run_id"].as_str().unwrap().to_owned();
        let pause = execute_next(&fx).await;
        assert!(
            pause["message"]
                .as_str()
                .unwrap()
                .contains("content_rating=general"),
            "{pause:?}"
        );
        let result = fx
            .router
            .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {})
            .await
            .unwrap();
        assert_eq!(result.status, "saved");
        let reopened = reopen_host_run_target_fixture(&fx).await;
        assert_eq!(
            reopened
                .get_scene(&result.scene_id)
                .await
                .unwrap()
                .content_rating,
            "General"
        );
        assert_eq!(
            reopened
                .get_chapter_plan(&new_plan)
                .await
                .unwrap()
                .plan_revision,
            Some(1)
        );
        let artifact_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
        let artifact: SceneGenerationArtifact =
            serde_json::from_slice(&std::fs::read(artifact_path).unwrap()).unwrap();
        assert_eq!(artifact.source_revision.as_deref(), Some("1"));
        reopened
            .verify_authoring_manuscript_revision(
                &fx.run_id,
                &result.scene_id,
                artifact.manuscript_revision.as_deref(),
            )
            .await
            .unwrap();
        shutdown(fx).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_genuinely_planless_legacy_run_saves_its_recorded_scene() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    repo.delete_chapter_plans_for_chapter(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {})
        .await
        .unwrap();
    assert_eq!(result.status, "saved");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert!(
        reopened
            .list_chapter_plans_by_project(&fx.project_id)
            .await
            .unwrap()
            .is_empty()
    );
    let (_, _, rows, _, _, revisions) = reopened
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert!(revisions.is_empty());
    assert_eq!(rows[0].scene_id.as_deref(), Some(result.scene_id.as_str()));
    assert_eq!(
        reopened
            .get_scene(&result.scene_id)
            .await
            .unwrap()
            .full_text,
        host_run_target_save(&fx).full_text
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_planless_handoff_uses_the_run_manifest() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    repo.delete_chapter_plans_for_chapter(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();

    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{pause:?}"
    );
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, scenes, _, _, revisions) = reopened
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert!(revisions.is_empty());
    let diagnostics = scenes[0].draft_diagnostics.as_ref().unwrap();
    assert_eq!(diagnostics["handoff_plan"], "run_manifest");
    assert!(diagnostics.get("handoff_plan_revision").is_none());
    let saved = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {})
        .await;
    assert!(
        saved.is_ok(),
        "a fresh handoff in a planless run was rejected: {saved:?}"
    );
    let saved = saved.unwrap();
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, scenes, _, _, revisions) = reopened
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert!(revisions.is_empty());
    assert_eq!(scenes[0].scene_id.as_deref(), Some(saved.scene_id.as_str()));
    assert_eq!(
        reopened.get_scene(&saved.scene_id).await.unwrap().full_text,
        host_run_target_save(&fx).full_text
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_previous_real_handoff_refuses_a_deleted_plan() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{pause:?}"
    );
    let (_, _, scenes, _, _, revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(revisions.get(&1), Some(&0));
    assert_eq!(
        scenes[0].draft_diagnostics.as_ref().unwrap()["handoff_plan_revision"],
        0
    );
    repo.delete_chapter_plans_for_chapter(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    let placement = [(&*fx.project_id, &*branch.id)];
    let before = host_run_target_snapshot(repo, &fx.run_id, &placement).await;
    let refused = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            panic!("a handoff for a removed plan reached the writer");
        })
        .await
        .unwrap_err();
    assert!(format!("{refused:#}").contains("chapter plan is missing"));
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert_eq!(
        host_run_target_snapshot(&reopened, &fx.run_id, &placement).await,
        before
    );
    shutdown(fx).await;
}

async fn captured_plan_to_recreate(fx: &MiningRunFixture) -> (String, PlanChapterInput) {
    let plan = fx
        .svc
        .repository()
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let scene = &plan.scenes[0];
    (
        plan.id,
        PlanChapterInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: plan.pov_character_id,
            synopsis: plan.synopsis,
            target_theme_ids: plan.target_theme_ids,
            target_conflict_ids: plan.target_conflict_ids,
            target_plot_line_ids: plan.target_plot_line_ids,
            scenes: vec![PlanChapterSceneInput {
                scene_order: scene.scene_order,
                summary: scene.summary.clone(),
                character_ids: scene.character_ids.clone(),
                location_id: scene.location_id.clone(),
                content_rating: scene.content_rating.clone(),
                purpose: scene.purpose.clone(),
                research_required: scene.research_required,
                ..Default::default()
            }],
        },
    )
}

async fn create_replacement_for_handoff(
    fx: &MiningRunFixture,
    original_id: &str,
    replacement: &PlanChapterInput,
) -> String {
    let result = fx
        .router
        .call_tool(
            "plan_chapter",
            serde_json::to_value(replacement).unwrap().as_object(),
        )
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let plan_id = result.structured_content.unwrap()["chapter_plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(plan_id, original_id);
    assert_eq!(
        fx.svc
            .repository()
            .get_chapter_plan(&plan_id)
            .await
            .unwrap()
            .plan_revision,
        None
    );
    plan_id
}

async fn check_handoff_after_recreation(planless_handoff: bool) {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let (original_id, replacement) = captured_plan_to_recreate(&fx).await;
    if !planless_handoff {
        let pause = execute_next(&fx).await;
        assert!(
            pause["message"]
                .as_str()
                .unwrap()
                .contains("Host draft required"),
            "{pause:?}"
        );
    }
    repo.delete_chapter_plans_for_chapter(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    if planless_handoff {
        let pause = execute_next(&fx).await;
        assert!(
            pause["message"]
                .as_str()
                .unwrap()
                .contains("Host draft required"),
            "{pause:?}"
        );
    }
    let replacement_id = create_replacement_for_handoff(&fx, &original_id, &replacement).await;
    let placement = [(&*fx.project_id, &*branch.id)];
    let before = host_run_target_snapshot(repo, &fx.run_id, &placement).await;
    let mut reached_writer = false;
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            reached_writer = true;
        })
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert_eq!(
        reopened
            .get_chapter_plan(&replacement_id)
            .await
            .unwrap()
            .plan_revision,
        None
    );
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placement).await;
    assert!(
        result.is_err() && !reached_writer && before == after,
        "handoff crossed replacement at logical revision 0: {result:?}, unchanged state {}",
        before == after
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_planless_handoff_refuses_a_new_plan_at_logical_zero() {
    check_handoff_after_recreation(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_real_handoff_refuses_a_recreated_plan_at_same_revision() {
    check_handoff_after_recreation(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_reseed_does_not_discard_planless_handoff_identity() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let (original_id, replacement) = captured_plan_to_recreate(&fx).await;
    repo.delete_chapter_plans_for_chapter(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{pause:?}"
    );
    create_replacement_for_handoff(&fx, &original_id, &replacement).await;

    let replacements: Vec<_> = replacement
        .scenes
        .iter()
        .cloned()
        .map(|scene| (Some(scene.scene_order), scene))
        .collect();
    assert_eq!(
        repo.reseed_authoring_runs_for_chapter_plan(
            &fx.project_id,
            &branch.id,
            1,
            1,
            &replacement.synopsis,
            replacement.pov_character_id.as_deref(),
            &replacements,
            0,
        )
        .await
        .unwrap(),
        1
    );
    let placements = [(&*fx.project_id, &*branch.id)];
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {})
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert!(
        result.is_err()
            && host_run_target_snapshot(&reopened, &fx.run_id, &placements).await == before,
        "reseeding consumed the old planless handoff without refreshing it: {result:?}"
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_writer_rejects_recreated_plan_even_after_fresh_handoff() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let (original_id, replacement) = captured_plan_to_recreate(&fx).await;
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{pause:?}"
    );
    let placement = [(&*fx.project_id, &*branch.id)];
    let mut before_writer = None;
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {
            repo.delete_chapter_plans_for_chapter(&fx.project_id, &branch.id, 1, 1)
                .await
                .unwrap();
            create_replacement_for_handoff(&fx, &original_id, &replacement).await;
            let refreshed = execute_next(&fx).await;
            assert!(
                refreshed["message"]
                    .as_str()
                    .unwrap()
                    .contains("Host draft required"),
                "{refreshed:?}"
            );
            before_writer = Some(host_run_target_snapshot(repo, &fx.run_id, &placement).await);
        })
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placement).await;
    assert!(
        result.is_err() && Some(after) == before_writer,
        "in-flight save used a fresh handoff to cross a same-revision replacement: {result:?}"
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_execute_next_does_not_refresh_stale_inline_rating() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    replace_handoff_plan_scenes(&fx, &[(None, "establishing ExPliCiT rating")]).await;
    let result = execute_next(&fx).await;
    assert_eq!(result["status"], "blocked", "{result:?}");
    let repo = reopen_host_run_target_fixture(&fx).await;
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    assert!(
        repo.find_scene_by_natural_key(&fx.project_id, &branch.id, 1, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    assert!(!run_artifacts_root(&fx.svc, &fx.run_id).await.exists());
    shutdown(fx).await;
}

async fn assert_invalid_handoff_scene_rejected(ratings: &[(Option<ContentRating>, &str)]) {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let placements = [(&*fx.project_id, &*branch.id)];
    let plan_id = replace_handoff_plan_scenes(&fx, ratings).await;
    let before = host_run_target_snapshot(repo, &fx.run_id, &placements).await;
    let result = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(host_run_target_save(&fx), || async {})
        .await;
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let after = host_run_target_snapshot(&reopened, &fx.run_id, &placements).await;
    assert_eq!(
        reopened
            .get_chapter_plan(&plan_id)
            .await
            .unwrap()
            .plan_revision,
        Some(1)
    );
    assert!(
        result.is_err() && before == after,
        "invalid planned scene resolved from {ratings:?}: {result:?}; unchanged state {}",
        before == after
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_direct_save_rejects_missing_effective_rating() {
    assert_invalid_handoff_scene_rejected(&[(None, "advance the plot")]).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_direct_save_rejects_duplicate_slots() {
    assert_invalid_handoff_scene_rejected(&[
        (Some(ContentRating::General), "first"),
        (Some(ContentRating::General), "duplicate"),
    ])
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_reseed_honors_the_same_inline_metadata_as_run_creation() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let plan_id = replace_handoff_plan_scenes(&fx, &[(None, "rating: explicit")]).await;
    let plan = repo.get_chapter_plan(&plan_id).await.unwrap();
    let seed = &plan.scenes[0];
    let scenes = [(
        Some(seed.scene_order),
        PlanChapterSceneInput {
            scene_order: seed.scene_order,
            summary: seed.summary.clone(),
            character_ids: seed.character_ids.clone(),
            purpose: seed.purpose.clone(),
            location_id: seed.location_id.clone(),
            content_rating: seed.content_rating.clone(),
            research_required: seed.research_required,
            ..Default::default()
        },
    )];
    assert_eq!(
        repo.reseed_authoring_runs_for_chapter_plan(
            &fx.project_id,
            &branch.id,
            1,
            1,
            &plan.synopsis,
            plan.pov_character_id.as_deref(),
            &scenes,
            plan.plan_revision.unwrap()
        )
        .await
        .unwrap(),
        1
    );
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, rows, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rows[0].content_rating, "explicit");
    assert!(rows[0].scene_id.is_none());
    assert!(rows[0].scene_artifact_path.is_none());
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_agent_retry_does_not_reuse_same_revision_recreated_plan() {
    use spindle_harness::artifacts::SceneGenerationArtifact;

    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    let original = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(original.plan_revision, None);
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER host_run_target_interrupt BEFORE INSERT ON scene
         BEGIN SELECT RAISE(ABORT, 'interrupt A2 agent manuscript'); END;",
            )
        })
        .await
        .unwrap();
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true));
    assert!(
        format!("{failed:?}").contains("interrupt A2 agent manuscript"),
        "{failed:?}"
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let (_, _, staged, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(staged[0].phase, "pending");
    assert!(staged[0].scene_id.is_none());
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let old_path = root.join(staged[0].scene_artifact_path.as_ref().unwrap());
    let old_bytes = std::fs::read(&old_path).unwrap();
    let old: SceneGenerationArtifact = serde_json::from_slice(&old_bytes).unwrap();
    assert_eq!(old.source_revision.as_deref(), Some("0"));

    repo.delete_chapter_plans_for_chapter(&fx.project_id, &original.branch_id, 1, 1)
        .await
        .unwrap();
    let planned = &original.scenes[0];
    let input = PlanChapterInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: original.pov_character_id.clone(),
        synopsis: original.synopsis.clone(),
        target_theme_ids: original.target_theme_ids.clone(),
        target_conflict_ids: original.target_conflict_ids.clone(),
        target_plot_line_ids: original.target_plot_line_ids.clone(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "The sentry flees the collapsing gate for the ridge.".into(),
            character_ids: planned.character_ids.clone(),
            location_id: planned.location_id.clone(),
            content_rating: planned.content_rating.clone(),
            purpose: planned.purpose.clone(),
            research_required: planned.research_required,
            ..Default::default()
        }],
    };
    let replacement = fx
        .router
        .call_tool(
            "plan_chapter",
            serde_json::to_value(input).unwrap().as_object(),
        )
        .await
        .unwrap();
    assert_eq!(replacement.is_error, Some(false), "{replacement:?}");
    let replacement_id = replacement.structured_content.unwrap()["chapter_plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let current = repo.get_chapter_plan(&replacement_id).await.unwrap();
    assert_ne!(current.id, original.id);
    assert_eq!(current.plan_revision, original.plan_revision);
    assert_ne!(current.scenes[0].summary, planned.summary);
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER host_run_target_interrupt"))
        .await
        .unwrap();

    let retry = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retry.is_error, Some(false), "{retry:?}");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        retry.structured_content.as_ref().unwrap()["executed_action"],
        "draft book scene 1.1",
        "{retry:?}"
    );
    assert_eq!(rows[0].phase, "draft_saved");
    let reopened = Repository::new(
        SqlitePool::open(&fx._tmp.path().join("draft_parse.db"))
            .await
            .unwrap(),
        repo.data_dir().to_path_buf(),
    );
    let (_, _, reopened_rows, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reopened_rows[0].scene_id, rows[0].scene_id);
    let durable = reopened
        .get_scene(rows[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    let now: SceneGenerationArtifact = serde_json::from_slice(
        &std::fs::read(root.join(rows[0].scene_artifact_path.as_ref().unwrap())).unwrap(),
    )
    .unwrap();
    let calls = count_draft_dispatches(&fx.dispatch_log);
    assert_eq!(now.package.as_ref().unwrap().full_text, durable.full_text);
    reopened
        .verify_authoring_manuscript_revision(
            &fx.run_id,
            &durable.id,
            now.manuscript_revision.as_deref(),
        )
        .await
        .unwrap();

    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    assert_eq!(
        calls, 2,
        "reused generation {:?} from former plan {:?} for plan {:?}; selected generation {:?}; durable prose {:?}",
        old.generation_id, original.id, current.id, now.generation_id, durable.full_text
    );
    assert_ne!(now.generation_id, old.generation_id);
    assert_ne!(now.source_plan, old.source_plan);
    assert!(now.prompt.contains(&current.scenes[0].summary));
    assert_eq!(std::fs::read(&old_path).unwrap(), old_bytes);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_agent_retry_does_not_reuse_generation_after_restore_and_replan() {
    use spindle_harness::artifacts::SceneGenerationArtifact;

    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    let original = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(original.plan_revision, None);
    let checkpoint_id = fx
        ._svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "Before the two incompatible plans".into(),
            description: None,
        })
        .await
        .unwrap()
        .save_point_id;
    let plan_scene = &original.scenes[0];
    let mut input = PlanChapterInput {
        project_id: fx.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: original.pov_character_id.clone(),
        synopsis: original.synopsis.clone(),
        target_theme_ids: original.target_theme_ids.clone(),
        target_conflict_ids: original.target_conflict_ids.clone(),
        target_plot_line_ids: original.target_plot_line_ids.clone(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "The sentry bars the gate and stays on watch.".into(),
            character_ids: plan_scene.character_ids.clone(),
            location_id: plan_scene.location_id.clone(),
            content_rating: plan_scene.content_rating.clone(),
            purpose: plan_scene.purpose.clone(),
            research_required: plan_scene.research_required,
            ..Default::default()
        }],
    };
    let outgoing = fx
        .router
        .call_tool(
            "plan_chapter",
            serde_json::to_value(&input).unwrap().as_object(),
        )
        .await
        .unwrap();
    assert_eq!(outgoing.is_error, Some(false), "{outgoing:?}");
    let outgoing_id = outgoing.structured_content.unwrap()["chapter_plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let staged_plan = repo.get_chapter_plan(&outgoing_id).await.unwrap();
    assert_eq!(staged_plan.plan_revision, Some(1));
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER host_run_target_interrupt BEFORE INSERT ON scene
         BEGIN SELECT RAISE(ABORT, 'interrupt A2 agent manuscript'); END;",
            )
        })
        .await
        .unwrap();
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true));
    assert!(
        format!("{failed:?}").contains("interrupt A2 agent manuscript"),
        "{failed:?}"
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let (_, _, staged, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(staged[0].phase, "pending");
    assert!(staged[0].scene_id.is_none());
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let old_path = root.join(staged[0].scene_artifact_path.as_ref().unwrap());
    let old_bytes = std::fs::read(&old_path).unwrap();
    let old: SceneGenerationArtifact = serde_json::from_slice(&old_bytes).unwrap();
    assert_eq!(old.source_revision.as_deref(), Some("1"));

    assert!(
        old.prompt.contains(&input.scenes[0].summary),
        "{:?}",
        old.prompt
    );
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER host_run_target_interrupt"))
        .await
        .unwrap();
    let restored = fx
        ._svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: checkpoint_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let rewound = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    assert_eq!(rewound.id, original.id);
    assert_eq!(rewound.plan_revision, None);
    let (_, _, after_restore, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        after_restore[0].scene_artifact_path,
        staged[0].scene_artifact_path
    );

    input.scenes[0].summary = "The sentry flees the collapsing gate for the ridge.".into();
    let replacement = fx
        .router
        .call_tool(
            "plan_chapter",
            serde_json::to_value(input).unwrap().as_object(),
        )
        .await
        .unwrap();
    assert_eq!(replacement.is_error, Some(false), "{replacement:?}");
    let replacement_id = replacement.structured_content.unwrap()["chapter_plan_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let current = repo.get_chapter_plan(&replacement_id).await.unwrap();
    assert_ne!(current.id, staged_plan.id);
    assert_eq!(current.plan_revision, staged_plan.plan_revision);
    assert_ne!(current.scenes[0].summary, staged_plan.scenes[0].summary);

    let retry = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retry.is_error, Some(false), "{retry:?}");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        retry.structured_content.as_ref().unwrap()["executed_action"],
        "draft book scene 1.1",
        "{retry:?}"
    );
    assert_eq!(rows[0].phase, "draft_saved");
    let reopened = Repository::new(
        SqlitePool::open(&fx._tmp.path().join("draft_parse.db"))
            .await
            .unwrap(),
        repo.data_dir().to_path_buf(),
    );
    let (_, _, reopened_rows, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reopened_rows[0].scene_id, rows[0].scene_id);
    let durable = reopened
        .get_scene(rows[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    let now: SceneGenerationArtifact = serde_json::from_slice(
        &std::fs::read(root.join(rows[0].scene_artifact_path.as_ref().unwrap())).unwrap(),
    )
    .unwrap();
    let calls = count_draft_dispatches(&fx.dispatch_log);
    assert_eq!(now.package.as_ref().unwrap().full_text, durable.full_text);
    reopened
        .verify_authoring_manuscript_revision(
            &fx.run_id,
            &durable.id,
            now.manuscript_revision.as_deref(),
        )
        .await
        .unwrap();

    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    assert_eq!(
        calls, 2,
        "reused generation {:?} from former plan {:?} for plan {:?}; selected generation {:?}; durable prose {:?}",
        old.generation_id, staged_plan.id, current.id, now.generation_id, durable.full_text
    );
    assert_ne!(now.generation_id, old.generation_id);
    assert_ne!(now.source_plan, old.source_plan);
    assert!(now.prompt.contains(&current.scenes[0].summary));
    assert_eq!(std::fs::read(&old_path).unwrap(), old_bytes);
}

async fn stage_unsaved_agent_package(
    fx: &DraftParseFixture,
) -> (serde_json::Value, std::path::PathBuf, Vec<u8>) {
    let repo = fx._svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER host_run_target_interrupt BEFORE INSERT ON scene
             BEGIN SELECT RAISE(ABORT, 'interrupt A2 agent manuscript'); END;",
            )
        })
        .await
        .unwrap();
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(format!("{failed:?}").contains("interrupt A2 agent manuscript"));
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(scenes[0].phase, "pending");
    assert!(scenes[0].scene_id.is_none());
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let staged_path = root.join(scenes[0].scene_artifact_path.as_ref().unwrap());
    let bytes = std::fs::read(&staged_path).unwrap();
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER host_run_target_interrupt"))
        .await
        .unwrap();
    (args, staged_path, bytes)
}

async fn reopen_authoring_repository(fx: &DraftParseFixture) -> Repository {
    Repository::new(
        SqlitePool::open(&fx._tmp.path().join("draft_parse.db"))
            .await
            .unwrap(),
        fx._svc.repository().data_dir().to_path_buf(),
    )
}

async fn change_scene_summary_in_same_plan_row(repo: &Repository, id: &str, summary: &str) {
    let id = id.to_owned();
    let summary = summary.to_owned();
    repo.pool()
        .write(move |conn| {
            assert_eq!(conn.execute(
            "UPDATE chapter_plan SET scenes = json_set(scenes, '$[0].summary', ?1) WHERE id = ?2",
            [&summary, &id],
        )?, 1);
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_agent_retry_distinguishes_changed_content_at_same_plan_id_and_revision() {
    use spindle_harness::artifacts::SceneGenerationArtifact;
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    let original = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let (args, old_path, old_bytes) = stage_unsaved_agent_package(&fx).await;
    let old: SceneGenerationArtifact = serde_json::from_slice(&old_bytes).unwrap();
    assert!(old.prompt.contains(&original.scenes[0].summary));
    let replacement = "Mara finds a collapsed stair where the sentry waited.";
    change_scene_summary_in_same_plan_row(repo, &original.id, replacement).await;
    let current = repo.get_chapter_plan(&original.id).await.unwrap();
    assert_eq!(current.plan_revision, original.plan_revision);
    assert_eq!(current.scenes[0].summary, replacement);
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let reopened = reopen_authoring_repository(&fx).await;
    let (_, _, scenes, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let durable = reopened
        .get_scene(scenes[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    let path = run_artifacts_root(&fx._svc, &fx.run_id)
        .await
        .join(scenes[0].scene_artifact_path.as_ref().unwrap());
    let saved: SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(saved.package.as_ref().unwrap().full_text, durable.full_text);
    assert_eq!(std::fs::read(old_path).unwrap(), old_bytes);
    assert_eq!(
        count_draft_dispatches(&fx.dispatch_log),
        2,
        "same ID and revision reused stale prose from {:?}",
        old.generation_id
    );
    assert!(saved.prompt.contains(replacement));
    assert_ne!(saved.generation_id, old.generation_id);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_exact_plan_agent_retry_reuses_the_staged_package_after_restart() {
    use spindle_harness::artifacts::SceneGenerationArtifact;
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let (args, old_path, old_bytes) = stage_unsaved_agent_package(&fx).await;
    let original: SceneGenerationArtifact = serde_json::from_slice(&old_bytes).unwrap();
    let reopened = reopen_authoring_repository(&fx).await;
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert!(old_path.ends_with(pending[0].scene_artifact_path.as_ref().unwrap()));
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    let restarted = SqliteSpindleService::new(reopened.clone());
    restarted
        .configure_agents(spindle_core::models::ConfigureAgentsInput {
            config_path: Some(
                fx._tmp
                    .path()
                    .join("config.toml")
                    .to_string_lossy()
                    .into_owned(),
            ),
        })
        .unwrap();
    let dispatches = restarted
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let (ct, server_handle) = launch_draft_parse_server(&restarted).await;
    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        restarted.clone(),
        Some("workflow-authoring".to_owned()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let result = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved[0].phase, "draft_saved");
    let current_path = run_artifacts_root(&restarted, &fx.run_id)
        .await
        .join(saved[0].scene_artifact_path.as_ref().unwrap());
    let artifact: SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(current_path).unwrap()).unwrap();
    let scene_id = saved[0].scene_id.as_deref().unwrap();
    assert_eq!(
        reopened.get_scene(scene_id).await.unwrap().full_text,
        original.package.unwrap().full_text
    );
    assert_eq!(artifact.generation_id, original.generation_id);
    assert!(original.source_plan.is_some());
    assert_eq!(artifact.source_plan, original.source_plan);
    assert_eq!(count_draft_dispatches(&dispatches), 0);
    assert_eq!(std::fs::read(old_path).unwrap(), old_bytes);
    reopened
        .verify_authoring_manuscript_revision(
            &fx.run_id,
            scene_id,
            artifact.manuscript_revision.as_deref(),
        )
        .await
        .unwrap();
    ct.cancel();
    server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_writer_rejects_the_staged_draft_if_the_original_plan_content_changes() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let (args, old_path, old_bytes) = stage_unsaved_agent_package(&fx).await;
    repo.pool().write(|conn| {
        conn.execute_batch("CREATE TRIGGER host_run_target_change_plan BEFORE INSERT ON scene
             BEGIN
                 UPDATE chapter_plan SET scenes = json_set(scenes, '$[0].summary', 'A new summary at the same revision');
             END;")
    }).await.unwrap();
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    let reopened = reopen_authoring_repository(&fx).await;
    let (_, _, rows, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let live_plan = reopened.get_chapter_plan(&plan.id).await.unwrap();
    assert!(
        result.is_error == Some(true)
            && rows[0].scene_id.is_none()
            && live_plan.scenes[0].summary == plan.scenes[0].summary,
        "same-row refresh crossed the manuscript boundary: {result:?}; durable scene pointer {:?}; plan {:?}",
        rows[0].scene_id,
        live_plan.scenes[0].summary
    );
    assert_eq!(rows[0].phase, "pending");
    assert!(old_path.ends_with(rows[0].scene_artifact_path.as_ref().unwrap()));
    assert_eq!(std::fs::read(old_path).unwrap(), old_bytes);
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_planless_agent_retry_reuses_a_manifest_draft() {
    use spindle_harness::artifacts::SceneGenerationArtifact;
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    repo.delete_chapter_plans_for_chapter(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    let (args, old_path, old_bytes) = stage_unsaved_agent_package(&fx).await;
    let original: SceneGenerationArtifact = serde_json::from_slice(&old_bytes).unwrap();
    assert_eq!(
        original.source_plan,
        Some(spindle_core::models::AuthoringDraftPlan::RunManifest)
    );
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let reopened = reopen_authoring_repository(&fx).await;
    let (_, _, scenes, _, _, plans) = reopened
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert!(plans.is_empty());
    assert_eq!(scenes[0].phase, "draft_saved");
    let durable = reopened
        .get_scene(scenes[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(durable.full_text, original.package.unwrap().full_text);
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    assert_eq!(std::fs::read(old_path).unwrap(), old_bytes);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_budgeted_briefing_trims_plan_without_invalidating_current_draft() {
    use spindle_core::models::{ContextFormat, GetChapterBriefingInput};
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    change_scene_summary_in_same_plan_row(
        repo,
        &plan.id,
        &"Mara walks past the gate at dawn. ".repeat(6000),
    )
    .await;
    let scene = &plan.scenes[0];
    let brief = fx
        ._svc
        .get_chapter_briefing(GetChapterBriefingInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            character_ids: scene.character_ids.clone(),
            location_id: scene.location_id.clone(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(12000),
            recent_chapter_limit: Some(2),
            token_budget: Some(12000),
        })
        .await
        .unwrap();
    assert!(
        brief.chapter_plan.is_none(),
        "the fixture must trim the chapter plan"
    );
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let reopened = reopen_authoring_repository(&fx).await;
    let (_, _, rows, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(rows[0].phase, "draft_saved");
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_plan_preparation_preserves_closing_beat_and_canon() {
    use spindle_core::models::{CreateWorldRuleInput, PrepareSceneOutput};

    let fx = draft_parse_fixture(&"The watch continues until sunrise. ".repeat(1500)).await;
    let repo = fx._svc.repository();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let closing_beat = "End when Mara offers the sentry her place by the fire.";
    let rule = "The bronze bell only rings at dawn. ".repeat(8);
    fx._svc
        .create_world_rule(CreateWorldRuleInput {
            project_id: fx.project_id.clone(),
            rule_name: "Bell law".into(),
            rule_type: "magic".into(),
            description: rule.clone(),
            scan_pattern: None,
            relevance_tags: Vec::new(),
            established_in: None,
        })
        .await
        .unwrap();
    let oversized_beat = "The sentry looks over the meadow. ".repeat(1700);
    let plan_id = plan.id.clone();
    repo.pool()
        .write(move |conn| {
            let beats = serde_json::json!([oversized_beat, closing_beat]).to_string();
            conn.execute(
                "UPDATE chapter_plan SET scenes = json_set(scenes, '$[0].beat_structure', json(?1)) WHERE id = ?2",
                [&beats, &plan_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let router = fx.router.with_profile(Some("full".into()));
    let mut request = serde_json::json!({
        "project_id": fx.project_id, "branch_id": plan.branch_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "intent": "draft", "budget_tokens": 1200,
    });
    let result = router
        .call_tool("prepare_scene", request.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let prepared: PrepareSceneOutput =
        serde_json::from_value(result.structured_content.unwrap()).unwrap();
    assert!(prepared.coverage.estimated_tokens <= 1200);
    assert!(
        prepared
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "planned_guidance")
    );
    assert_eq!(prepared.scene_purpose.expected_beats, [closing_beat]);
    assert!(prepared.scene_purpose.chapter_synopsis.is_none());
    assert_eq!(
        prepared.scene_purpose.planned_purpose.as_deref(),
        Some("establishing")
    );
    assert_eq!(
        prepared.scene_purpose.scene_summary.as_deref(),
        Some("Mara takes the watch")
    );
    assert!(prepared.scene_purpose.chapter_placement.unwrap().is_closer);
    assert_eq!(
        prepared.scene_purpose.content_rating,
        ContentRating::Explicit
    );
    assert!(
        prepared
            .hard_constraints
            .iter()
            .any(|c| c.id == "Bell law" && c.statement == rule)
    );

    let mut too_small = request.clone();
    too_small["budget_tokens"] = serde_json::json!(40);
    let refusal = router
        .call_tool("prepare_scene", too_small.as_object())
        .await
        .unwrap();
    assert_eq!(refusal.is_error, Some(true), "{refusal:?}");
    assert!(format!("{:?}", refusal.content).contains("too small to fit hard constraints"));

    request["approved_context"] = serde_json::json!({
        "expected_preparation_id": prepared.preparation_id,
        "expected_context_revision_token": prepared.context_revision_token,
        "max_content_rating": "explicit",
    });
    let result = router
        .call_tool("prepare_scene", request.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    assert_eq!(
        result.structured_content.unwrap()["scene_purpose"]["expected_beats"],
        serde_json::json!([closing_beat])
    );

    // The approved request still guards edits to plan text it could not disclose.
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE chapter_plan SET synopsis = synopsis || ' The sentry arrives early.' WHERE id = ?1",
                [plan.id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let stale = router
        .call_tool("prepare_scene", request.as_object())
        .await
        .unwrap();
    assert_eq!(stale.is_error, Some(true), "{stale:?}");
    assert!(stale.structured_content.is_none());
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_plan_reports_omitted_guidance_to_the_draft_agent() {
    use spindle_adapters::ai::DispatchRecord;

    let oversized_synopsis = "Until daylight, the sentry patrols the stone wall. ".repeat(3000);
    let fx = draft_parse_fixture(&oversized_synopsis).await;
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    {
        let dispatches = fx.dispatch_log.lock().unwrap();
        let prompts = dispatches
            .iter()
            .filter_map(|record| match record {
                DispatchRecord::Dispatch { route, prompt, .. } if route == "draft" => Some(prompt),
                _ => None,
            })
            .collect::<Vec<_>>();
        assert_eq!(prompts.len(), 1);
        assert!(prompts[0].contains("Mara takes the watch"));
        assert!(!prompts[0].contains("Until daylight, the sentry patrols"));
        assert!(prompts[0].contains("The preparation budget omitted some planned guidance."));
    }
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn oversized_plan_revision_preserves_full_saved_prose_and_rating() {
    use spindle_core::models::{PrepareSceneOutput, SaveSceneDraftInput};

    let fx = draft_parse_fixture(&"The late shift is about to change. ".repeat(1500)).await;
    let repo = fx._svc.repository();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let plan_id = plan.id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE chapter_plan SET scenes = json_set(scenes, '$[0].content_rating', 'general') WHERE id = ?1",
                [plan_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let incumbent = "The sentry studied the names in the ledger by candlelight. ".repeat(52)
        + "\n\nAt the bottom, in ink still wet, was Maëlys.";
    let saved = fx
        ._svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            summary: "The watch ledger gains an entry.".into(),
            full_text: incumbent.clone(),
            content_rating: ContentRating::Mature,
            ..Default::default()
        })
        .await
        .unwrap();

    let router = fx.router.with_profile(Some("full".into()));
    let mut request = serde_json::json!({
        "project_id": fx.project_id, "branch_id": plan.branch_id, "scene_id": saved.scene_id,
        "intent": "revise", "budget_tokens": 900,
    });
    let result = router
        .call_tool("prepare_scene", request.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let prepared: PrepareSceneOutput =
        serde_json::from_value(result.structured_content.unwrap()).unwrap();
    assert!(prepared.coverage.estimated_tokens <= 900);
    assert!(
        prepared
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "planned_guidance")
    );
    assert_eq!(prepared.scene_id.as_deref(), Some(saved.scene_id.as_str()));
    assert_eq!(prepared.existing_prose.as_deref(), Some(incumbent.as_str()));
    assert_eq!(prepared.scene_purpose.content_rating, ContentRating::Mature);

    request["approved_context"] = serde_json::json!({
        "expected_preparation_id": prepared.preparation_id,
        "expected_context_revision_token": prepared.context_revision_token,
        "max_content_rating": "general",
    });
    let denied = router
        .call_tool("prepare_scene", request.as_object())
        .await
        .unwrap();
    assert_eq!(denied.is_error, Some(true), "{denied:?}");
    assert!(denied.structured_content.is_none());
    let durable = repo.get_scene(&saved.scene_id).await.unwrap();
    assert_eq!(durable.full_text, incumbent);
    assert_eq!(durable.content_rating, ContentRating::Mature.as_db_str());
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incumbent_budget_threshold_preserves_revision_source() {
    assert_incumbent_budget_threshold("revise").await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn incumbent_budget_threshold_preserves_continuation_source() {
    assert_incumbent_budget_threshold("continue").await;
}

async fn assert_incumbent_budget_threshold(intent: &str) {
    use spindle_core::models::{CreateWorldRuleInput, PrepareSceneOutput};

    let synopsis = "The sentry circles the tower until daylight. ".repeat(112);
    let fx = draft_parse_fixture(&synopsis).await;
    let repo = fx._svc.repository();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let closing = "End when Mara gives Maëlys the watch bell.";
    let plan_id = plan.id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE chapter_plan SET scenes = json_set(scenes, '$[0].content_rating', 'general', '$[0].beat_structure', json(?1)) WHERE id = ?2",
                [serde_json::json!([closing]).to_string(), plan_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let rule = "The bronze bell rings only at dawn, even if the gate is open.";
    fx._svc
        .create_world_rule(CreateWorldRuleInput {
            project_id: fx.project_id.clone(),
            rule_name: "Bell law".into(),
            rule_type: "magic".into(),
            description: rule.into(),
            scan_pattern: None,
            relevance_tags: Vec::new(),
            established_in: None,
        })
        .await
        .unwrap();
    let incumbent = "Mara kept one hand on the rail and waited for the boards to dry. ".repeat(30)
        + "\n\nWhen Maëlys climbed the last step, Mara held out the bell.";
    let saved = fx
        ._svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            summary: "Mara gives Maëlys the bell.".into(),
            full_text: incumbent.clone(),
            content_rating: ContentRating::Mature,
            ..Default::default()
        })
        .await
        .unwrap();
    let router = fx.router.with_profile(Some("full".into()));
    let request = serde_json::json!({
        "project_id": fx.project_id, "branch_id": plan.branch_id, "scene_id": saved.scene_id,
        "intent": intent, "budget_tokens": 9000,
    });
    let input = serde_json::from_value(request.clone()).unwrap();
    let roomy = fx._svc.prepare_scene(input).await.unwrap();
    assert_eq!(
        roomy.scene_purpose.chapter_synopsis.as_deref(),
        Some(synopsis.as_str())
    );
    assert_eq!(roomy.existing_prose.as_deref(), Some(incumbent.as_str()));
    assert!(!roomy.scene.characters.is_empty());

    // At this budget the full plan, compulsory prefix, and saved text fit,
    // while some supplementary material must make way.
    let prose_chars = incumbent.chars().count();
    let prose_tokens = prose_chars / 4;
    let plan_threshold = roomy.coverage.hard_constraint_tokens + prose_tokens;
    let mut omitted_plan = None;
    for budget in plan_threshold - 2..=plan_threshold + 4 {
        let mut args = request.clone();
        args["budget_tokens"] = serde_json::json!(budget);
        let result = router
            .call_tool("prepare_scene", args.as_object())
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false), "budget {budget}: {result:?}");
        let prepared: PrepareSceneOutput =
            serde_json::from_value(result.structured_content.unwrap()).unwrap();
        assert!(prepared.coverage.estimated_tokens <= budget);
        assert_eq!(prepared.scene_purpose.expected_beats, [closing]);
        assert_eq!(prepared.scene_purpose.content_rating, ContentRating::Mature);
        assert!(
            prepared
                .hard_constraints
                .iter()
                .any(|c| c.id == "Bell law" && c.statement == rule)
        );
        assert!(
            prepared.existing_prose.as_deref() == Some(incumbent.as_str()),
            "{intent} retained {} of {prose_chars} characters at budget {budget}, compulsory prefix {}, omissions {:?}",
            prepared
                .existing_prose
                .as_deref()
                .map_or(0, |text| text.chars().count()),
            prepared.coverage.hard_constraint_tokens,
            prepared.coverage.truncated_sections,
        );
        assert!(
            prepared.coverage.estimated_tokens
                >= prepared.coverage.hard_constraint_tokens + prose_tokens
        );
        let truncated = &prepared.coverage.truncated_sections;
        assert!(!truncated.iter().any(|section| section == "existing_prose"));
        assert!(
            !prepared
                .coverage
                .unavailable_passes
                .iter()
                .any(|pass| pass.pass == "existing_prose")
        );
        if budget < plan_threshold {
            assert!(prepared.scene_purpose.chapter_synopsis.is_none());
            assert!(
                truncated
                    .iter()
                    .any(|section| section == "planned_guidance")
            );
            assert!(
                prepared
                    .coverage
                    .unavailable_passes
                    .iter()
                    .any(|pass| pass.pass == "planned_guidance")
            );
            omitted_plan = Some((args, prepared));
        } else {
            assert_eq!(
                prepared.scene_purpose.chapter_synopsis.as_deref(),
                Some(synopsis.as_str())
            );
            assert!(truncated.iter().any(|section| section == "characters"));
            assert!(prepared.scene.characters.is_empty());
        }
    }

    let (mut replay_args, omitted_plan) = omitted_plan.unwrap();
    replay_args["approved_context"] = serde_json::json!({
        "expected_preparation_id": omitted_plan.preparation_id,
        "expected_context_revision_token": omitted_plan.context_revision_token,
        "max_content_rating": "mature",
    });
    let replay = router
        .call_tool("prepare_scene", replay_args.as_object())
        .await
        .unwrap();
    assert_eq!(replay.is_error, Some(false), "{replay:?}");
    assert_eq!(
        replay.structured_content.unwrap(),
        serde_json::to_value(&omitted_plan).unwrap()
    );

    let mut too_small = request.clone();
    too_small["budget_tokens"] = serde_json::json!(prose_tokens - 12);
    let partial = router
        .call_tool("prepare_scene", too_small.as_object())
        .await
        .unwrap();
    assert_eq!(partial.is_error, Some(false), "{partial:?}");
    let partial: PrepareSceneOutput =
        serde_json::from_value(partial.structured_content.unwrap()).unwrap();
    assert!(partial.coverage.estimated_tokens <= partial.coverage.budget_tokens);
    assert!(
        partial
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "existing_prose")
    );
    assert!(
        partial
            .hard_constraints
            .iter()
            .any(|c| c.id == "Bell law" && c.statement == rule)
    );
    assert_ne!(partial.existing_prose.as_deref(), Some(incumbent.as_str()));
    if intent == "revise" {
        assert!(
            partial
                .coverage
                .unavailable_passes
                .iter()
                .any(|pass| pass.pass == "existing_prose")
        );
    }

    too_small["budget_tokens"] = serde_json::json!(12);
    let refused = router
        .call_tool("prepare_scene", too_small.as_object())
        .await
        .unwrap();
    assert_eq!(refused.is_error, Some(true), "{refused:?}");
    assert!(format!("{:?}", refused.content).contains("too small to fit hard constraints"));
    assert!(refused.structured_content.is_none());

    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE chapter_plan SET synopsis = synopsis || ' The chapel door stays shut.' WHERE id = ?1",
                [plan.id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let stale = router
        .call_tool("prepare_scene", replay_args.as_object())
        .await
        .unwrap();
    assert_eq!(stale.is_error, Some(true), "{stale:?}");
    assert!(stale.structured_content.is_none());
    assert_eq!(
        repo.get_scene(&saved.scene_id).await.unwrap().full_text,
        incumbent
    );
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_report_pointer_commit_preserves_the_previously_selected_report() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "The river kept the secret.").await;
    for action in [
        "commit scene changes",
        "annotate beats",
        "save summary",
        "run checkpoint",
    ] {
        let result = execute_next(&fx).await;
        assert!(
            result["executed_action"].as_str().unwrap().contains(action),
            "{result:?}"
        );
    }
    let repo = fx.svc.repository();
    let (run, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let original_rel = checkpoints[0].report_artifact_path.clone().unwrap();
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let original_path = root.join(&original_rel);
    let original = std::fs::read(&original_path).unwrap();
    let report: serde_json::Value = serde_json::from_slice(&original).unwrap();
    assert_eq!(
        report["deep_consistency_status"],
        "pending_deep_consistency"
    );
    assert_eq!(report["owner"]["run_id"], fx.run_id);

    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER interrupt_a1_report_pointer
            BEFORE UPDATE OF report_artifact_path ON authoring_checkpoint
            BEGIN SELECT RAISE(ABORT, 'interrupt report pointer'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let audit = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "start_chapter": 1,
        "end_chapter": 1, "deep_consistency": {"issues": [], "status": "complete"}
    });
    let failed = fx
        .router
        .call_tool("authoring_record_checkpoint_audit", audit.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(format!("{:?}", failed.content).contains("interrupt report pointer"));

    let reopened = Repository::with_model_router(
        SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    );
    let (_, _, _, retained) = reopened.get_authoring_run(&run.id).await.unwrap().unwrap();
    assert_eq!(
        retained[0].report_artifact_path.as_deref(),
        Some(original_rel.as_str())
    );
    assert_eq!(std::fs::read(&original_path).unwrap(), original);
    let orphan: Vec<_> = std::fs::read_dir(original_path.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().path())
        .filter(|path| path != &original_path)
        .collect();
    assert_eq!(
        orphan.len(),
        1,
        "a complete file was published before SQLite refused the pointer"
    );
    let orphan_report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&orphan[0]).unwrap()).unwrap();
    assert_eq!(orphan_report["owner"], report["owner"]);
    assert_eq!(orphan_report["deep_consistency_status"], "complete");

    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER interrupt_a1_report_pointer")?;
            Ok(())
        })
        .await
        .unwrap();
    let retried = fx
        .router
        .call_tool("authoring_record_checkpoint_audit", audit.as_object())
        .await
        .unwrap();
    assert_eq!(retried.is_error, Some(false), "{retried:?}");
    let (_, _, _, selected) = reopened.get_authoring_run(&run.id).await.unwrap().unwrap();
    assert_eq!(
        root.join(selected[0].report_artifact_path.as_ref().unwrap()),
        orphan[0]
    );
    assert_eq!(std::fs::read(original_path).unwrap(), original);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ownerless_legacy_scene_package_requires_deliberate_recovery() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara remembered the way home.").await;
    let repo = fx.svc.repository();
    let (mut run, chapters, mut scenes, checkpoints) =
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let original = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let mut unowned: serde_json::Value =
        serde_json::from_slice(&std::fs::read(original).unwrap()).unwrap();
    unowned.as_object_mut().unwrap().remove("owner");
    unowned["package"]["full_text"] = serde_json::json!("Unverified prose from an unknown run.");
    let legacy_rel = "scenes/chapter-0001/scene-001.json";
    let legacy = fx.data_dir.join("artifacts").join(legacy_rel);
    std::fs::create_dir_all(legacy.parent().unwrap()).unwrap();
    let legacy_bytes = serde_json::to_vec_pretty(&unowned).unwrap();
    std::fs::write(&legacy, &legacy_bytes).unwrap();
    run.artifacts_dir = "../artifacts".to_owned();
    let scene_id = scenes[0].scene_id.clone().unwrap();
    scenes[0].scene_artifact_path = Some(legacy_rel.to_owned());
    repo.save_authoring_run(run, chapters, scenes, checkpoints)
        .await
        .unwrap();

    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let refused = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(refused.is_error, Some(true), "{refused:?}");
    assert!(format!("{:?}", refused.content).contains("legacy artifact ownership is ambiguous"));
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(scenes[0].phase, "draft_saved");
    assert_eq!(scenes[0].scene_artifact_path.as_deref(), Some(legacy_rel));
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().full_text,
        "Mara remembered the way home."
    );
    assert_eq!(std::fs::read(&legacy).unwrap(), legacy_bytes);

    let reconstruct = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "full_text": "_keep_existing_",
        "summary": "Mara finds the old road.", "content_rating": "general",
        "continuity_notes": ["No new canon facts."]
    });
    let restored = fx
        .router
        .call_tool("authoring_save_scene_draft", reconstruct.as_object())
        .await
        .unwrap();
    assert_eq!(restored.is_error, Some(false), "{restored:?}");
    let recovered = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    assert_ne!(recovered, legacy);
    let artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(recovered).unwrap()).unwrap();
    assert_eq!(artifact["owner"]["run_id"], fx.run_id);
    assert_eq!(
        artifact["package"]["full_text"],
        "Mara remembered the way home."
    );
    let commit = execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{commit:?}"
    );
    assert_eq!(std::fs::read(legacy).unwrap(), legacy_bytes);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interleaved_book_and_branch_runs_reopen_with_their_own_review_artifacts() {
    use spindle_adapters::ai::{DispatchRecord, reader_test_support::ReaderHttpFixture};

    let reader = ReaderHttpFixture::start().await;
    let reader_route = reader.route_config("reader_sim", "fixture-reader", &["general"]);
    let extra = format!(
        r#"
[[agents]]
id = "a1-review"
name = "A1 review"
provider = "cli"
endpoint = "{}"
model = "default"
ratings = ["general"]

[[routing]]
route = "review"
agent = "a1-review"

{reader_route}
"#,
        universal_mock_agent_path().display()
    );
    let mut fx = mining_run_fixture(&extra, Some("disabled")).await;
    let repo = fx.svc.repository();
    let calls = repo.model_router().install_dispatch_recorder().unwrap();
    let first_id = fx.run_id.clone();
    let (mut first, chapters, scenes, checkpoints) =
        repo.get_authoring_run(&first_id).await.unwrap().unwrap();
    first.checkpoint_policy = Some("auto_advisory".to_owned());
    repo.save_authoring_run(first, chapters, scenes, checkpoints)
        .await
        .unwrap();
    let main_branch = repo.get_active_branch(&fx.project_id).await.unwrap().id;
    let red = "MOCK_READER_DIP. Mara returns to the market with the red key. She waits until the shopkeeper returns from the gate before telling him what the key opens.";
    let green = "MOCK_READER_NOTES_ECHO. Soren tends the green lamp on the bridge. He lowers it toward the water so the crew can see where to tie up their boat.";
    host_draft_and_save_scene_1(&fx, red).await;
    assert!(
        execute_next(&fx).await["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );

    let alternate = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "alternate watch".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(main_branch.clone()),
        })
        .await
        .unwrap()
        .branch_id;
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: alternate.clone(),
        })
        .await
        .unwrap();
    plan_second_book_for_artifact_test(&fx).await;
    let start = serde_json::json!({"project_id": fx.project_id,"book_number": 2,"start_chapter": 1,
        "end_chapter": 1,"checkpoint_interval": 1,"checkpoint_policy": "auto_advisory"});
    let started = fx
        .router
        .call_tool("authoring_start_run", start.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(started["status"], "active", "{started:?}");
    let second_id = started["run_id"].as_str().unwrap().to_owned();
    fx.run_id = second_id.clone();
    assert!(
        execute_next(&fx).await["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let draft = serde_json::json!({"project_id": fx.project_id,"run_id": second_id,"book_number": 2,
        "chapter_number": 1,"scene_order": 1,"content_rating": "general","full_text": green,
        "summary": "Soren tends the green lamp.","continuity_notes": ["No new canon facts."]});
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", draft.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");

    for (branch, id, needs_commit) in [
        (&alternate, &second_id, true),
        (&main_branch, &first_id, false),
    ] {
        fx.run_id.clone_from(id);
        fx.svc
            .switch_branch(SwitchBranchInput {
                project_id: fx.project_id.clone(),
                branch_id: branch.clone(),
            })
            .await
            .unwrap();
        if needs_commit {
            let commit = execute_next(&fx).await;
            assert!(
                commit["executed_action"]
                    .as_str()
                    .unwrap()
                    .contains("commit scene changes"),
                "{commit:?}"
            );
        }
        for action in [
            "annotate beats",
            "save summary",
            "run checkpoint",
            "auto-checkpoint approved",
        ] {
            let result = execute_next(&fx).await;
            assert!(
                result["executed_action"].as_str().unwrap().contains(action),
                "{result:?}"
            );
        }
    }
    let reopened = Repository::with_model_router(
        SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    );
    for (id, branch, book, prose, engagement, notes_text) in [
        (
            &first_id,
            &main_branch,
            1,
            red,
            "dipping",
            "second market scene",
        ),
        (&second_id, &alternate, 2, green, "steady", "PRIOR:"),
    ] {
        let (run, chapters, scenes, checkpoints) =
            reopened.get_authoring_run(id).await.unwrap().unwrap();
        assert_eq!(run.status, "completed");
        let root = spindle_adapters::workspace::runtime_dir(&fx.data_dir).join(run.artifacts_dir);
        let read = |relative: &str| {
            serde_json::from_slice::<serde_json::Value>(
                &std::fs::read(root.join(relative)).unwrap(),
            )
            .unwrap()
        };
        let scene = read(scenes[0].scene_artifact_path.as_deref().unwrap());
        assert_eq!(scene["package"]["full_text"], prose);
        assert!(scene["commit_output"].is_object());
        assert_eq!(
            reopened
                .get_scene(scenes[0].scene_id.as_deref().unwrap())
                .await
                .unwrap()
                .full_text,
            prose
        );
        let summary = read(chapters[0].summary_artifact_path.as_deref().unwrap());
        assert!(summary["save_summary_output"].is_object());
        let report = read(checkpoints[0].report_artifact_path.as_deref().unwrap());
        assert_eq!(report["sampled_review_status"], "complete");
        assert_eq!(report["sampled_reviews"].as_array().unwrap().len(), 1);
        assert_eq!(
            report["reader_sim"]["chapters"][0]["engagement"],
            engagement
        );
        let notes = read(
            report["reader_sim"]["notes_artifact_path"]
                .as_str()
                .unwrap(),
        );
        assert_eq!(notes["updated_through_chapter"], 1);
        assert!(notes["notes"].as_str().unwrap().contains(notes_text));
        assert_eq!(notes["history"].as_array().unwrap().len(), 1);
        for value in [&scene, &summary, &report, &notes] {
            assert_eq!(value["owner"]["run_id"], *id);
            assert_eq!(value["owner"]["branch_id"], *branch);
            assert_eq!(value["owner"]["book_number"], book);
        }
    }
    assert_eq!(
        calls
            .lock()
            .unwrap()
            .iter()
            .filter(|entry| matches!(entry,
        DispatchRecord::Dispatch { prompt, .. } if prompt.contains("cumulative reader simulation")))
            .count(),
        2
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_retained_package_cannot_commit_against_newer_manuscript_prose() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara carried an unmarked key.").await;
    let repo = fx.svc.repository();
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let old_pointer = scenes[0].scene_artifact_path.clone();
    let scene_id = scenes[0].scene_id.clone().unwrap();
    let prior_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let prior_generation = std::fs::read(&prior_path).unwrap();

    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER interrupt_a1_scene_pointer
            BEFORE INSERT ON authoring_run_scene
            BEGIN SELECT RAISE(ABORT, 'interrupt draft artifact selection'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let save = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1, "content_rating": "general",
        "full_text": "Mara left the sealed letter on the shelf.", "summary": "Mara hides the letter.",
        "continuity_notes": ["The scene no longer mentions the key."]});
    let failed = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(format!("{:?}", failed.content).contains("interrupt draft artifact selection"));
    let (_, _, after_failure, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(after_failure[0].scene_artifact_path, old_pointer);
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().full_text,
        save["full_text"]
    );
    assert_eq!(std::fs::read(&prior_path).unwrap(), prior_generation);
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER interrupt_a1_scene_pointer")?;
            Ok(())
        })
        .await
        .unwrap();

    let run_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let commit = fx
        .router
        .call_tool("authoring_execute_next", run_args.as_object())
        .await
        .unwrap();
    assert_eq!(
        commit.is_error,
        Some(true),
        "the old continuity package must not commit against newer prose: {commit:?}"
    );
    let (_, _, blocked, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(blocked[0].phase, "draft_saved");
    assert_eq!(blocked[0].scene_artifact_path, old_pointer);
    assert_eq!(std::fs::read(prior_path).unwrap(), prior_generation);

    let repaired = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(repaired.is_error, Some(false), "{repaired:?}");
    let finished = execute_next(&fx).await;
    assert!(
        finished["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{finished:?}"
    );
    shutdown(fx).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_package_after_same_prose_save() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara carried an unmarked key.").await;
    let repo = fx.svc.repository();
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let old_pointer = scenes[0].scene_artifact_path.clone();
    let scene_id = scenes[0].scene_id.clone().unwrap();
    let prior_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let prior_generation = std::fs::read(&prior_path).unwrap();

    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER interrupt_a1_scene_pointer
            BEFORE INSERT ON authoring_run_scene
            BEGIN SELECT RAISE(ABORT, 'interrupt draft artifact selection'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let save = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1, "content_rating": "general",
        "full_text": "Mara carried an unmarked key.", "summary": "The key belongs to a different door.",
        "continuity_notes": ["The key opens the eastern door, not the western one."]});
    let failed = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(format!("{:?}", failed.content).contains("interrupt draft artifact selection"));
    let (_, _, after_failure, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(after_failure[0].scene_artifact_path, old_pointer);
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().full_text,
        save["full_text"]
    );
    assert_eq!(std::fs::read(&prior_path).unwrap(), prior_generation);
    assert_ne!(
        serde_json::from_slice::<serde_json::Value>(&prior_generation).unwrap()["package"]["continuity_notes"],
        save["continuity_notes"]
    );
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().summary,
        save["summary"]
    );
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER interrupt_a1_scene_pointer")?;
            Ok(())
        })
        .await
        .unwrap();

    let run_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let commit = fx
        .router
        .call_tool("authoring_execute_next", run_args.as_object())
        .await
        .unwrap();
    assert_eq!(
        commit.is_error,
        Some(true),
        "the old continuity package must not commit after an interrupted same-prose save: {commit:?}"
    );
    let (_, _, blocked, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(blocked[0].phase, "draft_saved");
    assert_eq!(blocked[0].scene_artifact_path, old_pointer);
    assert_eq!(std::fs::read(prior_path).unwrap(), prior_generation);

    let repaired = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(repaired.is_error, Some(false), "{repaired:?}");
    let finished = execute_next(&fx).await;
    assert!(
        finished["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{finished:?}"
    );
    shutdown(fx).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn retry_does_not_repeat_a_committed_character_state() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let character_id = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()[0]
        .scenes[0]
        .character_ids[0]
        .clone();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let save = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1, "content_rating": "general",
        "full_text": "Mara carried an unmarked key.", "summary": "Mara retrieves the key.",
        "character_states": [{"character_id": character_id, "changes": {"notes": ["Carries the key."]}}]});
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = scenes[0].scene_id.clone().unwrap();
    let pointer = scenes[0].scene_artifact_path.clone();
    let count = || {
        let scene_id = scene_id.clone();
        repo.pool().read(move |conn| {
            let n: usize = conn.query_row(
                "SELECT COUNT(*) FROM progression_event WHERE kind = 'character_state_commit' AND source_scene_id = ?1",
                [scene_id],
                |r| r.get(0),
            )?;
            Ok(n)
        })
    };
    assert_eq!(count().await.unwrap(), 0);
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER interrupt_a1_commit_pointer BEFORE INSERT ON authoring_run_scene
            BEGIN SELECT RAISE(ABORT, 'interrupt commit artifact selection'); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(format!("{:?}", failed.content).contains("interrupt commit artifact selection"));
    assert_eq!(count().await.unwrap(), 1);
    let (_, _, retained, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(retained[0].scene_artifact_path, pointer);
    assert_eq!(retained[0].phase, "draft_saved");
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER interrupt_a1_commit_pointer")?;
            Ok(())
        })
        .await
        .unwrap();
    let retried = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retried.is_error, Some(false), "{retried:?}");
    assert_eq!(
        count().await.unwrap(),
        1,
        "retry must reuse the completed continuity commit"
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn completed_model_draft_survives_a_manuscript_save_failure() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER interrupt_a1_manuscript BEFORE INSERT ON scene
          BEGIN
            SELECT CASE WHEN NOT EXISTS (SELECT 1 FROM authoring_run_scene WHERE scene_artifact_path IS NOT NULL)
                THEN RAISE(ABORT, 'completed package was not durable before manuscript save') END;
            SELECT RAISE(ABORT, 'interrupt manuscript save');
          END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let first = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(first.is_error, Some(true), "{first:?}");
    assert!(format!("{:?}", first.content).contains("interrupt manuscript save"));
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "pending");
    assert!(rows[0].scene_id.is_none());
    let before = rows[0].scene_artifact_path.clone();
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER interrupt_a1_manuscript")?;
            Ok(())
        })
        .await
        .unwrap();
    let retried = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retried.is_error, Some(false), "{retried:?}");
    assert_eq!(
        count_draft_dispatches(&fx.dispatch_log),
        1,
        "the complete model package should be reused"
    );
    let before = before.expect("complete package was selected before manuscript failure");
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let generated: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(root.join(before)).unwrap()).unwrap();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let saved = repo
        .get_scene(rows[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(saved.full_text, generated.package.unwrap().full_text);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_publisher_cannot_attach_over_a_second_writer() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara carried the same key.").await;
    let body = |notes: &str| {
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1, "content_rating": "general",
        "full_text": "Mara carried the same key.", "summary": "s", "continuity_notes": [notes]})
    };
    let (staged_tx, staged_rx) = tokio::sync::oneshot::channel();
    let (continue_tx, continue_rx) = tokio::sync::oneshot::channel();
    let late = fx.router.handle_authoring_save_scene_draft_with_seams(
        serde_json::from_value(body("first writer's continuity package")).unwrap(),
        || async {},
        || async {
            staged_tx.send(()).unwrap();
            continue_rx.await.unwrap();
        },
    );
    let winner = async {
        staged_rx.await.unwrap();
        let winner = fx
            .router
            .call_tool(
                "authoring_save_scene_draft",
                body("second writer's continuity package").as_object(),
            )
            .await
            .unwrap();
        continue_tx.send(()).unwrap();
        winner
    };
    let (late, winner) = tokio::join!(late, winner);
    assert_eq!(winner.is_error, Some(false), "{winner:?}");
    let late = late.unwrap_err();
    assert!(
        format!("{late:#}").contains("manuscript revision differs"),
        "{late:#}"
    );
    let selected = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let package: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(selected).unwrap()).unwrap();
    assert_eq!(
        package.package.unwrap().continuity_notes,
        ["second writer's continuity package"]
    );
    let commit = execute_next(&fx).await;
    assert!(
        commit["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{commit:?}"
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn concurrent_continuity_reuses_the_receipt_and_rejects_a_branch_switch() {
    use spindle_adapters::sqlite::repository::{AuthoringArtifactGuard, AuthoringWriteTarget};
    use spindle_core::models::{CommitContinuityGate, CommitSceneChangesInput};

    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let (_, _, planned, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let character_id = &planned[0].character_ids[0];
    let save = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1, "content_rating": "general",
        "full_text": "Mara sets an unmarked key on the table.", "summary": "Mara puts down her key.",
        "character_states": [{"character_id": character_id, "changes": {"notes": ["Mara put down the key."]}}]});
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    let (run, _, scenes, _, _, plans) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let scene_id = scenes[0].scene_id.clone().unwrap();
    let artifact_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let artifact: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(artifact_path).unwrap()).unwrap();
    let guard = AuthoringArtifactGuard {
        target: AuthoringWriteTarget {
            run_id: run.id,
            project_id: run.project_id.clone(),
            branch_id: run.active_branch_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            expected_phase: "draft_saved".to_string(),
            expected_scene_id: Some(scene_id.clone()),
            replacement_for_revision: None,
            plan_revision: plans.get(&1).copied(),
            handoff_plan: None,
            draft_plan: None,
        },
        scene_id: scene_id.clone(),
        revision: artifact.manuscript_revision,
        selected_path: scenes[0].scene_artifact_path.clone(),
    };
    let package = artifact.package.unwrap();
    let input = CommitSceneChangesInput {
        project_id: fx.project_id.clone(),
        scene_id: scene_id.clone(),
        character_states: package.character_states,
        canonical_facts: package.canonical_facts,
        relationship_updates: package.relationship_updates,
        accept_world_rule_risks: true,
        accept_continuity_risks: false,
        continuity_gate: Some(CommitContinuityGate::WarnOnly),
    };
    let count = || {
        let scene_id = scene_id.clone();
        repo.pool().read(move |conn| conn.query_row(
            "SELECT COUNT(*) FROM progression_event WHERE kind = 'character_state_commit' AND source_scene_id = ?1",
            [scene_id], |row| row.get::<_, usize>(0),
        ))
    };
    let child = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "inherited draft".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(run.active_branch_id.clone()),
        })
        .await
        .unwrap();
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: child.branch_id,
        })
        .await
        .unwrap();
    let refused = fx
        .svc
        .commit_authoring_scene_changes(input.clone(), guard.clone())
        .await
        .unwrap_err();
    assert!(
        format!("{refused:#}").contains("active branch"),
        "{refused:#}"
    );
    assert_eq!(count().await.unwrap(), 0);

    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: run.active_branch_id,
        })
        .await
        .unwrap();
    let (first, second) = tokio::join!(
        fx.svc
            .commit_authoring_scene_changes(input.clone(), guard.clone()),
        fx.svc.commit_authoring_scene_changes(input, guard),
    );
    let first = serde_json::to_value(first.unwrap()).unwrap();
    let second = serde_json::to_value(second.unwrap()).unwrap();
    assert_eq!(first, second);
    assert_eq!(first["character_states"].as_array().unwrap().len(), 1);
    assert_eq!(count().await.unwrap(), 1);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authoring_continuity_stays_on_run_branch_across_a_round_trip_switch() {
    use spindle_adapters::sqlite::repository::{AuthoringArtifactGuard, AuthoringWriteTarget};
    use spindle_core::models::{CommitContinuityGate, CommitSceneChangesInput};

    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let (_, _, planned, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let character_id = &planned[0].character_ids[0];
    let save = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1, "content_rating": "general",
        "full_text": "Mara sets an unmarked key on the table.", "summary": "Mara puts down her key.",
        "character_states": [{"character_id": character_id, "changes": {"notes": ["Mara put down the key."]}}]});
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    let (run, _, scenes, _, _, plans) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let scene_id = scenes[0].scene_id.clone().unwrap();
    let artifact_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let artifact: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(artifact_path).unwrap()).unwrap();
    let guard = AuthoringArtifactGuard {
        target: AuthoringWriteTarget {
            run_id: run.id,
            project_id: run.project_id.clone(),
            branch_id: run.active_branch_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            expected_phase: "draft_saved".to_string(),
            expected_scene_id: Some(scene_id.clone()),
            replacement_for_revision: None,
            plan_revision: plans.get(&1).copied(),
            handoff_plan: None,
            draft_plan: None,
        },
        scene_id: scene_id.clone(),
        revision: artifact.manuscript_revision,
        selected_path: scenes[0].scene_artifact_path.clone(),
    };
    let package = artifact.package.unwrap();
    let input = CommitSceneChangesInput {
        project_id: fx.project_id.clone(),
        scene_id: scene_id.clone(),
        character_states: package.character_states,
        canonical_facts: package.canonical_facts,
        relationship_updates: package.relationship_updates,
        accept_world_rule_risks: true,
        accept_continuity_risks: false,
        continuity_gate: Some(CommitContinuityGate::WarnOnly),
    };
    let child = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "inherited draft".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(run.active_branch_id.clone()),
        })
        .await
        .unwrap();
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
    let parent_branch_id = run.active_branch_id;
    let committed = fx
        .svc
        .commit_authoring_scene_changes_after_resolution(input, guard, async {
            fx.svc
                .switch_branch(SwitchBranchInput {
                    project_id: fx.project_id.clone(),
                    branch_id: parent_branch_id.clone(),
                })
                .await
                .unwrap();
        })
        .await;
    let branches = repo.pool().read(move |conn| {
        let mut events = conn.prepare("SELECT branch_id FROM progression_event WHERE kind = 'character_state_commit' AND source_scene_id = ?1")?;
        events.query_map([scene_id], |row| row.get::<_, String>(0))?.collect::<Result<Vec<_>, _>>()
    }).await.unwrap();
    assert!(committed.is_ok(), "{committed:?}");
    assert_eq!(
        branches,
        [parent_branch_id],
        "a run scoped to the parent must write exactly one progression event to its own branch"
    );
    shutdown(fx).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn explicit_authoring_receipt_and_revision_share_a_transaction() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    repo.pool().write(|conn| {
        conn.execute_batch("CREATE TRIGGER reviewer_abort_revision BEFORE UPDATE ON authoring_scene_revision
            WHEN NEW.run_id IS NOT NULL BEGIN SELECT RAISE(ABORT, 'reviewer abort authoring revision binding'); END;")?;
        Ok(())
    }).await.unwrap();
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode":"agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{:?}", failed.content).contains("reviewer abort authoring revision binding"),
        "{failed:?}"
    );
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "pending");
    assert!(rows[0].scene_id.is_none());
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let generated: spindle_harness::artifacts::SceneGenerationArtifact = serde_json::from_slice(
        &std::fs::read(root.join(rows[0].scene_artifact_path.as_ref().unwrap())).unwrap(),
    )
    .unwrap();
    let generation_id = generated
        .generation_id
        .clone()
        .expect("explicit draft generation receipt");
    assert!(
        repo.get_generation_receipt(&generation_id)
            .await
            .unwrap()
            .unwrap()
            .claimed_scene_key
            .is_none()
    );
    let scene_count = repo
        .pool()
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM scene", [], |row| {
                row.get::<_, usize>(0)
            })
        })
        .await
        .unwrap();
    assert_eq!(
        scene_count, 0,
        "scene write must roll back with revision and explicit receipt claim"
    );
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_revision")?;
            Ok(())
        })
        .await
        .unwrap();
    let retried = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retried.is_error, Some(false), "{retried:?}");
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let claimed = repo
        .get_generation_receipt(&generation_id)
        .await
        .unwrap()
        .unwrap();
    assert!(
        claimed.claimed_scene_key.is_some(),
        "explicit receipt must be claimed by the successful write"
    );
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = rows[0].scene_id.as_ref().unwrap();
    assert_eq!(rows[0].phase, "draft_saved");
    let saved = repo.get_scene(scene_id).await.unwrap();
    assert_eq!(saved.full_text, generated.package.unwrap().full_text);
    repo.verify_authoring_manuscript_revision(
        &fx.run_id,
        scene_id,
        generated.manuscript_revision.as_deref(),
    )
    .await
    .unwrap();
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

async fn committed_draft_with_interrupted_publication() -> (DraftParseFixture, serde_json::Value) {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    repo.pool().write(|conn| {
        conn.execute_batch("CREATE TRIGGER reviewer_abort_final_pointer BEFORE INSERT ON authoring_run_scene
            WHEN NEW.phase = 'draft_saved' BEGIN SELECT RAISE(ABORT, 'reviewer abort final draft pointer'); END;")?;
        Ok(())
    }).await.unwrap();
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode":"agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{:?}", failed.content).contains("reviewer abort final draft pointer"),
        "{failed:?}"
    );
    (fx, args)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authoring_recovers_the_committed_draft_after_final_pointer_failure() {
    let (fx, args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "pending");
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let generated: spindle_harness::artifacts::SceneGenerationArtifact = serde_json::from_slice(
        &std::fs::read(root.join(rows[0].scene_artifact_path.as_ref().unwrap())).unwrap(),
    )
    .unwrap();
    let revision = generated.manuscript_revision.unwrap();
    let generation_id = generated.generation_id.unwrap();
    assert!(
        repo.get_generation_receipt(&generation_id)
            .await
            .unwrap()
            .unwrap()
            .claimed_scene_key
            .is_some()
    );
    let saved_id = repo
        .pool()
        .read(|conn| {
            conn.query_row(
                "SELECT scene_id FROM authoring_scene_revision WHERE run_id IS NOT NULL",
                [],
                |row| row.get::<_, String>(0),
            )
        })
        .await
        .unwrap();
    repo.verify_authoring_manuscript_revision(&fx.run_id, &saved_id, Some(&revision))
        .await
        .unwrap();
    let blocked = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(blocked.is_error, Some(true), "{blocked:?}");
    assert!(format!("{:?}", blocked.content).contains("reviewer abort final draft pointer"));
    let pending_path = rows[0].scene_artifact_path.clone();
    let (_, _, still_pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(still_pending[0].phase, "pending");
    assert_eq!(still_pending[0].scene_artifact_path, pending_path);
    let count_receipts = || {
        repo.pool().read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM authoring_continuity_receipt",
                [],
                |r| r.get::<_, i64>(0),
            )
        })
    };
    assert_eq!(count_receipts().await.unwrap(), 0);
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            Ok(())
        })
        .await
        .unwrap();
    let retried = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retried.is_error, Some(false), "{retried:?}");
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].scene_id.as_deref(), Some(saved_id.as_str()));
    assert_eq!(rows[0].phase, "draft_saved");
    assert_eq!(rows[0].scene_artifact_path, pending_path);
    assert_eq!(count_receipts().await.unwrap(), 0);
    let continued = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(continued.is_error, Some(false), "{continued:?}");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "changes_committed");
    assert_eq!(count_receipts().await.unwrap(), 1);
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn authoring_recovery_rejects_a_staged_draft_after_a_manuscript_edit() {
    let (fx, args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let staged = rows[0].scene_artifact_path.clone().unwrap();
    let artifact_path = run_artifacts_root(&fx._svc, &fx.run_id).await.join(&staged);
    let original = std::fs::read(&artifact_path).unwrap();
    let run_id = fx.run_id.clone();

    repo.pool()
        .write(move |conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            // The ordinary manuscript trigger invalidates the authoring
            // revision even when text and scene ID stay the same.
            assert_eq!(
                conn.execute(
                    "UPDATE scene SET summary = 'Edited summary'
                 WHERE id = (SELECT scene_id FROM authoring_scene_revision WHERE run_id = ?1)",
                    [run_id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    let rejected = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert!(format!("{:?}", rejected.content).contains("saved manuscript revision differs"));
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "pending");
    assert!(rows[0].scene_id.is_none());
    assert_eq!(
        rows[0].scene_artifact_path.as_deref(),
        Some(staged.as_str())
    );
    assert_eq!(std::fs::read(&artifact_path).unwrap(), original);
    let applied = repo
        .pool()
        .read(|conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM authoring_continuity_receipt",
                [],
                |r| r.get::<_, i64>(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(applied, 0);
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_recovery_publishes_scene_and_chapter_together() {
    let (fx, args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let (_, before, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(before[0].status, "pending");
    assert_eq!(pending[0].phase, "pending");
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            Ok(())
        })
        .await
        .unwrap();

    let status_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let status = fx
        .router
        .call_tool("authoring_status", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(false), "{status:?}");
    assert_eq!(status.structured_content.unwrap()["status"], "blocked");
    let (run, chapters, still_pending, _) =
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "blocked");
    assert_eq!(chapters[0].status, "pending");
    assert_eq!(still_pending[0].phase, "pending");
    assert!(still_pending[0].scene_id.is_none());
    assert_eq!(
        still_pending[0].scene_artifact_path,
        pending[0].scene_artifact_path
    );

    let recovered = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(recovered.is_error, Some(false), "{recovered:?}");
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let (run, after, saved, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "active");
    assert_eq!(saved[0].phase, "draft_saved");
    assert!(saved[0].scene_id.is_some());
    assert_eq!(
        after[0].status, "in_progress",
        "a recovered save must update chapter and scene together"
    );
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_recovery_status_preserves_a_stale_pending_draft() {
    let (fx, args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let (_, _, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let staged = pending[0].scene_artifact_path.clone().unwrap();
    let artifact_path = run_artifacts_root(&fx._svc, &fx.run_id).await.join(&staged);
    let generation = std::fs::read(&artifact_path).unwrap();
    let run_id = fx.run_id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            assert_eq!(
                conn.execute(
                    "UPDATE scene SET summary = 'Independent edit after the draft saved'
             WHERE id = (SELECT scene_id FROM authoring_scene_revision WHERE run_id = ?1)",
                    [&run_id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    let rejected = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert!(format!("{:?}", rejected.content).contains("saved manuscript revision differs"));
    let (_, _, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(pending[0].phase, "pending");
    let status_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let status = fx
        .router
        .call_tool("authoring_status", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(false), "{status:?}");
    let status = status.structured_content.unwrap();
    assert_eq!(status["status"], "blocked");
    assert_eq!(status["chapters"][0]["status"], "pending");
    assert_eq!(status["chapters"][0]["scenes"][0]["phase"], "pending");
    let (_, _, after_status, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        after_status[0].scene_artifact_path.as_deref(),
        Some(staged.as_str())
    );
    assert_eq!(std::fs::read(artifact_path).unwrap(), generation);
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    assert_eq!(
        after_status[0].phase, "pending",
        "ordinary status observation must not publish a draft that the recovery guard has rejected"
    );
    assert!(after_status[0].scene_id.is_none());
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_recovery_preflight_preserves_an_independently_blocked_draft() {
    let (fx, args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let run_id = fx.run_id.clone();
    let (_, _, pending, _) = repo.get_authoring_run(&run_id).await.unwrap().unwrap();
    repo.pool()
        .write(move |conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            assert_eq!(
                conn.execute(
                    "UPDATE authoring_run_scene SET blocked_reason = 'Awaiting operator review'
             WHERE authoring_run_id = ?1 AND phase = 'pending'",
                    [&run_id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();

    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let output = result.structured_content.unwrap();
    assert_eq!(output["status"], "blocked");
    assert_eq!(output["executed_action"], "none");
    let (run, chapters, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "blocked");
    assert_eq!(chapters[0].status, "pending");
    assert_eq!(scenes[0].phase, "pending");
    assert!(scenes[0].scene_id.is_none());
    assert_eq!(
        scenes[0].scene_artifact_path,
        pending[0].scene_artifact_path
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_recovery_status_cannot_unpause_a_run() {
    let (fx, args) = committed_draft_with_interrupted_publication().await;
    let status_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let repo = fx._svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            Ok(())
        })
        .await
        .unwrap();
    let cancelled = fx
        .router
        .call_tool("authoring_cancel_run", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(cancelled.structured_content.unwrap()["status"], "paused");
    let status = fx
        .router
        .call_tool("authoring_status", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(status.structured_content.unwrap()["status"], "paused");
    let resumed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    let output = resumed.structured_content.unwrap();
    assert_eq!(output["status"], "paused");
    assert_eq!(output["executed_action"], "none");
    let (run, chapters, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "paused");
    assert_eq!(chapters[0].status, "pending");
    assert_eq!(scenes[0].phase, "pending");
    assert!(scenes[0].scene_id.is_none());
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

async fn use_legacy_draft_root(fx: &DraftParseFixture) {
    let run_id = fx.run_id.clone();
    fx._svc
        .repository()
        .pool()
        .write(move |conn| {
            assert_eq!(
                conn.execute(
                    "UPDATE authoring_run SET artifacts_dir = 'artifacts' WHERE id = ?1",
                    [&run_id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
}

async fn apply_draft_parse_scene_amendment(fx: &DraftParseFixture) {
    use spindle_adapters::sqlite::repository::StagePlanAmendmentParams;
    use spindle_core::models::{DecidePlanAmendmentsInput, PlanAmendmentDecisionInput};

    let repo = fx._svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let staged = repo
        .stage_plan_amendment(StagePlanAmendmentParams {
            project_id: fx.project_id.clone(),
            branch_id: branch.id,
            source_chapter: 0,
            book_number: 1,
            authoring_run_id: Some(fx.run_id.clone()),
            amendment_class: "scene_replace".into(),
            target_chapter: Some(1),
            payload: serde_json::json!({
                "scene_order": 1,
                "summary": "Mara inspects the amended signal tower",
                "purpose": "amended_signal_opening",
                "character_ids": []
            }),
            rationale: "Revise the location before drafting.".into(),
            confidence: "high".into(),
        })
        .await
        .unwrap();
    let decided = fx
        ._svc
        .decide_plan_amendments(DecidePlanAmendmentsInput {
            project_id: fx.project_id.clone(),
            decisions: vec![PlanAmendmentDecisionInput {
                amendment_id: staged.id,
                action: "apply".into(),
                edit: None,
                note: None,
            }],
            decided_by: Some("operator".into()),
        })
        .await
        .unwrap();
    assert_eq!(decided.applied_count, 1);
}

async fn save_independent_signal_scene(fx: &DraftParseFixture) -> String {
    let independent = fx
        ._svc
        .save_scene_draft(SaveSceneDraftInput {
            save_operation: None,
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara wrote the signal herself.".into(),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            summary: "Mara records the signal.".into(),
            content_rating: ContentRating::General,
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
        .await
        .unwrap();
    independent.scene_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_plan_amendment_allows_adoption_of_independent_prose() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    use_legacy_draft_root(&fx).await;
    assert_amended_run_adopts_independent_prose(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_scoped_plan_amendment_allows_adoption_of_independent_prose() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    assert_amended_run_adopts_independent_prose(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn amended_run_does_not_adopt_another_branchs_scene() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    apply_draft_parse_scene_amendment(&fx).await;
    let repo = fx._svc.repository();
    let original = repo.get_active_branch(&fx.project_id).await.unwrap();
    let alternate = fx
        ._svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "alternate signal draft".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(original.id.clone()),
        })
        .await
        .unwrap();
    fx._svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: alternate.branch_id,
        })
        .await
        .unwrap();
    let alternate_scene = save_independent_signal_scene(&fx).await;

    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let status = fx
        .router
        .call_tool("authoring_status", args.as_object())
        .await
        .unwrap();
    assert_eq!(status.structured_content.unwrap()["status"], "blocked");
    let (run, chapters, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.active_branch_id, original.id);
    assert_eq!(rows[0].scene_id, None, "alternate scene {alternate_scene}");
    assert_eq!(rows[0].phase, "pending");
    assert_eq!(rows[0].scene_artifact_path, None);
    assert_eq!(chapters[0].status, "pending");

    fx._svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: original.id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 0);
    let execute =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let resumed = fx
        .router
        .call_tool("authoring_execute_next", execute.as_object())
        .await
        .unwrap();
    assert_eq!(resumed.is_error, Some(false), "{resumed:?}");
    assert_eq!(resumed.structured_content.unwrap()["status"], "active");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let saved = repo
        .get_scene(rows[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(rows[0].phase, "draft_saved");
    assert_eq!(saved.branch_id, original.id);
    assert_ne!(saved.id, alternate_scene);
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

async fn assert_amended_run_adopts_independent_prose(fx: DraftParseFixture) {
    apply_draft_parse_scene_amendment(&fx).await;
    let repo = fx._svc.repository();
    let (_, _, reseeded, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(reseeded[0].scene_artifact_path, None);
    assert_eq!(reseeded[0].phase, "pending");

    let scene_id = save_independent_signal_scene(&fx).await;
    let status_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let status = fx
        .router
        .call_tool("authoring_status", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(false), "{status:?}");
    let response = status.structured_content.unwrap();
    let (run, chapters, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "draft_saved", "{response:?}");
    assert_eq!(rows[0].scene_id.as_deref(), Some(scene_id.as_str()));
    assert_eq!(rows[0].scene_artifact_path, None);
    assert_eq!(chapters[0].status, "in_progress");
    assert_eq!(run.status, "active");

    let execute_args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let without_package = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(without_package.is_error, Some(true), "{without_package:?}");
    assert!(
        format!("{:?}", without_package.content)
            .contains("missing its structured continuity package"),
        "{without_package:?}"
    );

    let (blocked, _, retained, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(blocked.status, "blocked");
    assert_eq!(retained[0].phase, "draft_saved");
    assert_eq!(retained[0].scene_id.as_deref(), Some(scene_id.as_str()));
    assert!(retained[0].scene_artifact_path.is_none());
    assert!(
        retained[0]
            .blocked_reason
            .as_deref()
            .unwrap()
            .contains("_keep_existing_")
    );

    let keep = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "full_text": "_keep_existing_",
        "summary": "Mara records the signal.", "content_rating": "explicit",
        "continuity_notes": ["No new canon facts."],
    });
    let repaired = fx
        .router
        .call_tool("authoring_save_scene_draft", keep.as_object())
        .await
        .unwrap();
    assert_eq!(repaired.is_error, Some(false), "{repaired:?}");
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().content_rating,
        ContentRating::Explicit.as_db_str(),
        "adoption must preserve the run's stricter approved rating"
    );
    let path = selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await;
    let artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    assert_eq!(artifact["owner"]["source_revision"], "1");
    assert_eq!(artifact["owner"]["run_id"], fx.run_id);
    assert_eq!(artifact["owner"]["branch_id"], run.active_branch_id);
    assert_eq!(
        artifact["package"]["full_text"],
        "Mara wrote the signal herself."
    );
    let committed = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(committed.is_error, Some(false), "{committed:?}");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "changes_committed");
    assert_eq!(rows[0].scene_id.as_deref(), Some(scene_id.as_str()));
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().full_text,
        "Mara wrote the signal herself."
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 0);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_legacy_selected_path_still_requires_verified_recovery() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    use_legacy_draft_root(&fx).await;
    apply_draft_parse_scene_amendment(&fx).await;
    let selected = "scenes/chapter-0001/scene-001-r1.json";
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    assert!(!root.join(selected).exists());
    let repo = fx._svc.repository();
    let run_id = fx.run_id.clone();
    repo.pool()
        .write(move |conn| {
            assert_eq!(
                conn.execute(
                    "UPDATE authoring_run_scene SET scene_artifact_path = ?1 WHERE authoring_run_id = ?2",
                    [selected, &run_id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    let scene_id = save_independent_signal_scene(&fx).await;
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let status_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let status = fx
        .router
        .call_tool("authoring_status", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(status.structured_content.unwrap()["status"], "blocked");
    let rejected = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert!(
        format!("{:?}", rejected.content).contains("No such file"),
        "{rejected:?}"
    );
    let (_, chapters, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(chapters[0].status, "pending");
    assert_eq!(rows[0].phase, "pending");
    assert_eq!(rows[0].scene_id, None);
    assert_eq!(rows[0].scene_artifact_path.as_deref(), Some(selected));
    assert!(!root.join(selected).exists());
    assert_eq!(
        repo.get_scene(&scene_id).await.unwrap().full_text,
        "Mara wrote the signal herself."
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 0);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_plan_amendment_redraft_publishes_a_new_generation_under_the_same_plan() {
    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    use_legacy_draft_root(&fx).await;
    apply_draft_parse_scene_amendment(&fx).await;
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let legacy_file = root.join("scenes/chapter-0001/scene-001-r1.json");
    std::fs::create_dir_all(legacy_file.parent().unwrap()).unwrap();
    let legacy_bytes = br#"{"package":{"full_text":"Unowned historical prose."}}"#;
    std::fs::write(&legacy_file, legacy_bytes).unwrap();

    let repo = fx._svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER abort_amended_draft BEFORE INSERT ON scene BEGIN
                     SELECT RAISE(ABORT, 'amended draft write interrupted');
                 END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode": "agent"});
    let interrupted = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(interrupted.is_error, Some(true), "{interrupted:?}");
    assert!(format!("{:?}", interrupted.content).contains("amended draft write interrupted"));
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    let previous_path = selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await;
    let previous_bytes = std::fs::read(&previous_path).unwrap();
    let previous: serde_json::Value = serde_json::from_slice(&previous_bytes).unwrap();
    assert_eq!(previous["owner"]["source_revision"], "1");
    assert!(
        previous["prompt"]
            .as_str()
            .unwrap()
            .contains("Mara inspects the amended signal tower")
    );

    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER abort_amended_draft")?;
            Ok(())
        })
        .await
        .unwrap();
    let redraft_args = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id,
        "chapter_number": 1, "scene_order": 1, "target_phase": "redraft",
    });
    let redraft = fx
        .router
        .call_tool("authoring_resolve_block", redraft_args.as_object())
        .await
        .unwrap();
    assert_eq!(redraft.is_error, Some(false), "{redraft:?}");
    let (_, _, reset, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(reset[0].phase, "pending");
    assert_eq!(reset[0].scene_id, None);
    assert_eq!(reset[0].scene_artifact_path, None);

    let generated = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(generated.is_error, Some(false), "{generated:?}");
    let current_path = selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await;
    assert_ne!(current_path, previous_path);
    assert_eq!(std::fs::read(previous_path).unwrap(), previous_bytes);
    assert_eq!(std::fs::read(legacy_file).unwrap(), legacy_bytes);
    assert!(
        current_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .starts_with("scene-001-r1.")
    );
    let current: serde_json::Value =
        serde_json::from_slice(&std::fs::read(current_path).unwrap()).unwrap();
    let (run, chapters, saved, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(chapters[0].status, "in_progress");
    assert_eq!(saved[0].phase, "draft_saved");
    assert_eq!(current["owner"]["run_id"], fx.run_id);
    assert_eq!(current["owner"]["branch_id"], run.active_branch_id);
    assert_eq!(current["owner"]["source_revision"], "1");
    assert_ne!(current["owner"]["attempt"], previous["owner"]["attempt"]);
    let saved_prose = repo
        .get_scene(saved[0].scene_id.as_deref().unwrap())
        .await
        .unwrap()
        .full_text;
    assert!(!saved_prose.trim().is_empty());
    assert_eq!(current["package"]["full_text"], saved_prose);
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 2);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_recovery_guidance_keeps_authoritative_manuscript() {
    let (fx, execute_args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let (_, _, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let root = run_artifacts_root(&fx._svc, &fx.run_id).await;
    let previous = pending[0].scene_artifact_path.as_deref().unwrap();
    let previous_bytes = std::fs::read(root.join(previous)).unwrap();
    let run_id = fx.run_id.clone();
    let scene_id = repo
        .pool()
        .read(|conn| {
            conn.query_row(
                "SELECT scene_id FROM authoring_scene_revision WHERE run_id IS NOT NULL",
                [],
                |row| row.get::<_, String>(0),
            )
        })
        .await
        .unwrap();
    let manuscript = repo.get_scene(&scene_id).await.unwrap().full_text;
    repo.pool()
        .write(move |conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            assert_eq!(
                conn.execute(
                    "UPDATE scene SET summary = 'Updated summary with unchanged prose'
             WHERE id = (SELECT scene_id FROM authoring_scene_revision WHERE run_id = ?1)",
                    [&run_id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    let rejected = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert!(format!("{:?}", rejected.content).contains("using _keep_existing_"));
    let status_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let status = fx
        .router
        .call_tool("authoring_status", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(status.structured_content.unwrap()["status"], "blocked");
    let (_, _, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert_eq!(pending[0].scene_id, None);
    assert_eq!(pending[0].scene_artifact_path.as_deref(), Some(previous));
    let keep = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "full_text": "_keep_existing_",
        "summary": "Updated summary with unchanged prose", "content_rating": "explicit",
        "continuity_notes": ["No new canon facts."],
    });
    let mut wrong_book = keep.clone();
    wrong_book["book_number"] = 2.into();
    let rejected = fx
        .router
        .call_tool("authoring_save_scene_draft", wrong_book.as_object())
        .await
        .unwrap();
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert!(format!("{:?}", rejected.content).contains("project and book"));
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let other_branch = fx
        ._svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "alternate draft placement".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(branch.id.clone()),
        })
        .await
        .unwrap();
    fx._svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: other_branch.branch_id,
        })
        .await
        .unwrap();
    let rejected = fx
        .router
        .call_tool("authoring_save_scene_draft", keep.as_object())
        .await
        .unwrap();
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert!(format!("{:?}", rejected.content).contains("active branch"));
    fx._svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: branch.id,
        })
        .await
        .unwrap();
    let repaired = fx
        .router
        .call_tool("authoring_save_scene_draft", keep.as_object())
        .await
        .unwrap();
    assert_eq!(repaired.is_error, Some(false), "{repaired:?}");
    let reopened = repo.get_scene(&scene_id).await.unwrap();
    assert_eq!(reopened.full_text, manuscript);
    let (run, chapters, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "draft_saved");
    assert_eq!(rows[0].scene_id.as_deref(), Some(scene_id.as_str()));
    assert_eq!(chapters[0].status, "in_progress");
    let selected = rows[0].scene_artifact_path.as_deref().unwrap();
    assert_ne!(selected, previous);
    let repaired_package: serde_json::Value =
        serde_json::from_slice(&std::fs::read(root.join(selected)).unwrap()).unwrap();
    assert_eq!(repaired_package["owner"]["run_id"], fx.run_id);
    assert_eq!(repaired_package["owner"]["branch_id"], run.active_branch_id);
    assert_eq!(repaired_package["owner"]["book_number"], 1);
    assert_eq!(repaired_package["package"]["full_text"], manuscript);
    assert_eq!(
        repaired_package["package"]["continuity_notes"][0],
        "No new canon facts."
    );
    assert_eq!(std::fs::read(root.join(previous)).unwrap(), previous_bytes);
    let continued = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(continued.is_error, Some(false), "{continued:?}");
    let (_, _, after, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(after[0].phase, "changes_committed");
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn staged_recovery_does_not_adopt_a_manuscript_with_a_deleted_generation() {
    let (fx, execute_args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let (_, _, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let selected = pending[0].scene_artifact_path.clone().unwrap();
    std::fs::remove_file(
        run_artifacts_root(&fx._svc, &fx.run_id)
            .await
            .join(&selected),
    )
    .unwrap();
    repo.pool()
        .write(|conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            Ok(())
        })
        .await
        .unwrap();

    let status_args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let status = fx
        .router
        .call_tool("authoring_status", status_args.as_object())
        .await
        .unwrap();
    assert_eq!(status.structured_content.unwrap()["status"], "blocked");
    let step = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(step.is_error, Some(true), "{step:?}");
    let (_, chapters, after, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(chapters[0].status, "pending");
    assert_eq!(after[0].phase, "pending");
    assert_eq!(after[0].scene_id, None);
    assert_eq!(
        after[0].scene_artifact_path.as_deref(),
        Some(selected.as_str())
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_existing_rejects_a_manuscript_edit_between_read_and_write() {
    let (fx, execute_args) = committed_draft_with_interrupted_publication().await;
    let repo = fx._svc.repository();
    let run_id = fx.run_id.clone();
    let scene_id = repo
        .pool()
        .write(move |conn| {
            conn.execute_batch("DROP TRIGGER reviewer_abort_final_pointer")?;
            conn.query_row(
                "SELECT scene_id FROM authoring_scene_revision WHERE run_id = ?1",
                [&run_id],
                |r| r.get::<_, String>(0),
            )
        })
        .await
        .unwrap();
    let resumed = fx
        .router
        .call_tool("authoring_execute_next", execute_args.as_object())
        .await
        .unwrap();
    assert_eq!(resumed.is_error, Some(false), "{resumed:?}");
    let (_, _, bound, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(bound[0].phase, "draft_saved");
    let full_text = repo.get_scene(&scene_id).await.unwrap().full_text;
    let input = serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "full_text": "_keep_existing_",
        "summary": "Keep-existing repair metadata", "content_rating": "explicit",
        "continuity_notes": ["No new canon facts."],
    }))
    .unwrap();
    let racing_scene = scene_id.clone();
    let repair = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input, || async {
            repo.pool()
                .write(move |conn| {
                    assert_eq!(
                        conn.execute(
                            "UPDATE scene SET summary = 'Racing independent summary' WHERE id = ?1",
                            [&racing_scene]
                        )?,
                        1
                    );
                    Ok(())
                })
                .await
                .unwrap();
        })
        .await;
    let current = repo.get_scene(&scene_id).await.unwrap();
    let (_, chapters, after, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
    assert_eq!(current.summary, "Racing independent summary");
    assert_eq!(current.full_text, full_text);
    assert_eq!(chapters[0].status, "in_progress");
    assert_eq!(after[0].phase, "draft_saved");
    assert_eq!(after[0].scene_id.as_deref(), Some(scene_id.as_str()));
    assert_eq!(after[0].scene_artifact_path, bound[0].scene_artifact_path);
    assert!(
        format!("{:#}", repair.unwrap_err())
            .contains("manuscript changed while keeping existing text")
    );
}

async fn publish_incomplete_continuity_artifact(fx: &MiningRunFixture) -> String {
    use spindle_harness::artifacts::{ArtifactStore, SceneGenerationArtifact};
    use spindle_harness::state::HarnessState;
    let repo = fx.svc.repository();
    let (run, chapters, mut scenes, checkpoints) =
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let selected = scenes[0].scene_artifact_path.clone().unwrap();
    let mut state = HarnessState::from_seed(
        serde_json::from_value(serde_json::json!({
            "project_id": run.project_id, "book_number": run.book_number,
            "range": {"start_chapter": 1, "end_chapter": 1}, "checkpoint_interval": 1,
            "chapters": [{"chapter_number": 1, "synopsis": chapters[0].synopsis,
                "scenes":[{"scene_order": 1, "location_id": scenes[0].location_id,
                           "content_rating": "explicit"}]}],
        }))
        .unwrap(),
        run.active_branch_id.clone(),
    );
    state.artifact_run_id = Some(run.id.clone());
    state.artifacts_dir = run.artifacts_dir.clone();
    state.chapters[0].scenes[0].scene_artifact_path = Some(selected.clone());
    let root = spindle_adapters::workspace::runtime_dir(&fx.data_dir);
    let store = ArtifactStore::for_state(&root.join("state.json"), &state);
    let mut artifact: SceneGenerationArtifact = store.load_json(&selected).unwrap();
    assert!(artifact.package.take().is_some());
    store.save_json(&selected, &artifact).unwrap();
    let new_path = store.published_path(&selected).unwrap();
    assert_ne!(new_path, selected);
    scenes[0].scene_artifact_path = Some(new_path.clone());
    repo.save_authoring_run(run, chapters, scenes, checkpoints)
        .await
        .unwrap();
    new_path
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn modified_package_fails_integrity_before_updating_run() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara left the gate.").await;
    let repo = fx.svc.repository();
    let (run, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let path = spindle_adapters::workspace::runtime_dir(&fx.data_dir)
        .join(&run.artifacts_dir)
        .join(scenes[0].scene_artifact_path.as_ref().unwrap());
    let mut saved: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    saved["package"] = serde_json::Value::Null;
    std::fs::write(path, serde_json::to_vec(&saved).unwrap()).unwrap();
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let err = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(err.is_error, Some(true), "{err:?}");
    assert!(
        format!("{err:?}").contains("stored artifact digest"),
        "{err:?}"
    );
    let (after, _, current, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(after.updated_at, run.updated_at);
    assert_eq!(current[0].blocked_reason, scenes[0].blocked_reason);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_package_block_survives_reopening_the_run() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara left the gate.").await;
    let repo = fx.svc.repository();
    let selected = publish_incomplete_continuity_artifact(&fx).await;
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let err = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(err.is_error, Some(true), "{err:?}");
    assert!(
        format!("{err:?}").contains("structured continuity package"),
        "{err:?}"
    );
    let (_, _, reopened, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        reopened[0].scene_artifact_path.as_deref(),
        Some(selected.as_str())
    );
    assert!(
        reopened[0]
            .blocked_reason
            .as_deref()
            .is_some_and(|s| s.contains("structured continuity package")),
        "Missing-package block did not survive a reload: {:?}",
        reopened[0].blocked_reason
    );
    check_continuity_repair(
        &fx,
        "structured continuity package",
        "Mara left the gate.",
        serde_json::json!({"continuity_notes": ["No canon changes."]}),
    )
    .await;
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_continuity_block_refuses_same_revision_plan_drift() {
    late_continuity_block_with_plan_drift(true).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn late_continuity_block_without_artifact_refuses_same_revision_plan_drift() {
    late_continuity_block_with_plan_drift(false).await;
}

async fn late_continuity_block_with_plan_drift(has_artifact: bool) {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara left the gate.").await;
    let repo = fx.svc.repository();
    let selected = if has_artifact {
        Some(publish_incomplete_continuity_artifact(&fx).await)
    } else {
        let (run, chapters, mut scenes, checkpoints) =
            repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
        scenes[0].scene_artifact_path = None;
        repo.save_authoring_run(run, chapters, scenes, checkpoints)
            .await
            .unwrap();
        None
    };
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let (before, _, scene_before, _, revision_before, plans_before) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let reached = std::sync::atomic::AtomicBool::new(false);
    let replacement = "The plan changes while the archived continuity diagnosis is in flight.";
    assert_ne!(plan.scenes[0].summary, replacement);
    let err = fx
        .router
        .handle_authoring_execute_next_with_seam(
            serde_json::from_value(serde_json::json!({
                "project_id": fx.project_id, "run_id": fx.run_id
            }))
            .unwrap(),
            || async {
                use std::sync::atomic::Ordering;
                assert!(!reached.swap(true, Ordering::SeqCst));
                change_scene_summary_in_same_plan_row(repo, &plan.id, replacement).await;
            },
        )
        .await
        .unwrap_err();
    assert!(reached.load(std::sync::atomic::Ordering::SeqCst));
    let reopened = Repository::new(
        SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
    );
    let (after, _, scene_after, _, revision_after, plans_after) = reopened
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(plans_before, plans_after);
    assert_eq!(
        reopened.get_chapter_plan(&plan.id).await.unwrap().scenes[0].summary,
        replacement
    );
    assert_eq!(scene_after[0].scene_id, scene_before[0].scene_id);
    let manuscript = reopened
        .get_scene(scene_after[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(manuscript.full_text, "Mara left the gate.");
    assert_eq!(scene_after[0].phase, scene_before[0].phase);
    assert_eq!(scene_after[0].scene_artifact_path, selected);
    assert_eq!(
        (
            after.status.as_str(),
            scene_after[0].blocked_reason.as_deref(),
            revision_after
        ),
        (before.status.as_str(), None, revision_before),
        "persisted a late continuity block after the plan changed: {err:#}"
    );
    assert!(
        !reopened
            .list_run_events(&fx.run_id, None, None)
            .await
            .unwrap()
            .iter()
            .any(|event| event.kind == "run_blocked")
    );

    // A fresh decision under the replacement plan can still record the diagnosis.
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let retry = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retry.is_error, Some(true), "{retry:?}");
    assert!(format!("{retry:?}").contains("structured continuity package"));
    let (run, _, scenes, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run.status, "blocked");
    assert!(
        scenes[0]
            .blocked_reason
            .as_deref()
            .is_some_and(|reason| reason.contains("structured continuity package"))
    );
    assert_eq!(scenes[0].scene_artifact_path, selected);
    shutdown(fx).await;
}

async fn check_continuity_repair(
    fx: &MiningRunFixture,
    expected: &str,
    expected_text: &str,
    package: serde_json::Value,
) {
    use crate::tools::{ToolRouter, ToolSerializationState};
    let pool = SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
        .await
        .unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        pool,
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    ));
    let repo = svc.repository();
    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".to_owned()),
        std::sync::Arc::new(ToolSerializationState::default()),
    );
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let (run, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "blocked");
    assert_eq!(scenes[0].phase, "draft_saved");
    let scene_id = scenes[0].scene_id.as_deref().unwrap();
    let reason = scenes[0].blocked_reason.as_deref().unwrap();
    assert!(
        reason.contains(expected) && reason.len() < 512 && !reason.contains("private detail"),
        "{reason}"
    );
    let status = router
        .call_tool("authoring_status", args.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(status["status"], "blocked", "{status}");
    let public = status["blocked_reason"].as_str().unwrap();
    assert!(
        public.contains(expected) && public.contains("_keep_existing_"),
        "{public}"
    );
    let retry = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    // A persisted block follows the normal execute_next blocked protocol.
    assert_eq!(retry.is_error, Some(false), "{retry:?}");
    let retry = retry.structured_content.unwrap();
    assert_eq!(retry["status"], "blocked");
    assert_eq!(retry["executed_action"], "none");
    let kinds = || async {
        repo.list_run_events(&fx.run_id, None, None)
            .await
            .unwrap()
            .into_iter()
            .map(|e| e.kind)
            .collect::<Vec<_>>()
    };
    let events = kinds().await;
    assert_eq!(
        events
            .iter()
            .filter(|k| k.as_str() == "run_blocked")
            .count(),
        1,
        "{events:?}"
    );
    assert!(!events.iter().any(|k| k == "scene_committed"));
    let mut repair = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1, "chapter_number": 1,
        "scene_order": 1, "full_text": "_keep_existing_", "content_rating": "general",
        "summary": "Mara left the gate.",
    });
    repair
        .as_object_mut()
        .unwrap()
        .extend(package.as_object().unwrap().clone());
    // A host can re-save the corrections after an interrupted request.
    for _ in 0..2 {
        let repaired = router
            .call_tool("authoring_save_scene_draft", repair.as_object())
            .await
            .unwrap();
        assert_eq!(repaired.is_error, Some(false), "{repaired:?}");
    }
    let advanced = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(advanced.is_error, Some(false), "{advanced:?}");
    let (run, _, fixed, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "active");
    assert_eq!(fixed[0].phase, "changes_committed");
    assert!(fixed[0].blocked_reason.is_none());
    assert_eq!(fixed[0].scene_id.as_deref(), Some(scene_id));
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        expected_text
    );
    let events = kinds().await;
    assert_eq!(
        events
            .iter()
            .filter(|k| k.as_str() == "scene_committed")
            .count(),
        1,
        "{events:?}"
    );
}

async fn select_partial_continuity_receipt(fx: &MiningRunFixture) -> (String, String) {
    let repo = fx.svc.repository();
    let pause = execute_next(fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let (_, _, planned, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let prose = "Mara left the gate.";
    let partner = fx.svc.create_character(serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id, "name": "Inez", "summary": "Gate keeper", "role": "supporting"
    })).unwrap()).await.unwrap().character_id;
    let save = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id,
        "book_number":1,"chapter_number":1,"scene_order":1,"content_rating":"general",
        "full_text":prose,"summary":prose,
        "character_states":[{"character_id":planned[0].character_ids[0],"changes":{"notes":["Opening the gate."]}}],
        "relationship_updates":[{"character_a_id":planned[0].character_ids[0],
            "character_b_id":partner,"trust_delta":3,"tension_delta":2,"reason":"Opened the gate together"}]});
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = scenes[0].scene_id.clone().unwrap();
    let progression = || {
        let scene_id = scene_id.clone();
        repo.pool().read(move |conn| conn.query_row(
            "SELECT COUNT(*) FROM progression_event WHERE kind='character_state_commit' AND source_scene_id=?1",
            [scene_id], |r| r.get::<_,usize>(0),
        ))
    };
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER hold_continuity_selection BEFORE INSERT ON authoring_run_scene
         BEGIN SELECT RAISE(ABORT, 'hold continuity selection'); END;",
            )
        })
        .await
        .unwrap();
    let args = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id});
    let step = || async {
        fx.router
            .call_tool("authoring_execute_next", args.as_object())
            .await
            .unwrap()
    };
    let failed = step().await;
    assert!(
        format!("{failed:?}").contains("hold continuity selection"),
        "{failed:?}"
    );
    assert_eq!(progression().await.unwrap(), 1);
    // Current SQLite commits are atomic. Simulate a prior writer's receipt
    // reporting an item error alongside a real, already committed item.
    let partner_for_receipt = partner.clone();
    repo.pool()
        .write(move |conn| {
            let n = conn.execute(
                "UPDATE authoring_continuity_receipt SET output_json = json_insert(output_json,
              '$.character_states[#]', json_object('character_id', ?1, 'error', ?2))
             WHERE finalized=1",
                [partner_for_receipt, "private detail ".repeat(100)],
            )?;
            assert_eq!(n, 1);
            Ok(())
        })
        .await
        .unwrap();
    let interrupted = step().await;
    assert!(
        format!("{interrupted:?}").contains("hold continuity selection"),
        "{interrupted:?}"
    );
    let (run, _, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "active");
    assert_eq!(
        pending[0].scene_artifact_path,
        scenes[0].scene_artifact_path
    );
    assert!(pending[0].blocked_reason.is_none());
    assert_eq!(progression().await.unwrap(), 1);
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER hold_continuity_selection"))
        .await
        .unwrap();
    let reported = step().await;
    assert_eq!(reported.is_error, Some(true));
    assert!(
        format!("{reported:?}").contains("per-item errors"),
        "{reported:?}"
    );
    let path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let artifact: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let items = artifact.commit_output.unwrap().character_states;
    assert_eq!(items.len(), 2);
    assert!(items[0].error.is_none() && items[1].error.is_some());
    (scene_id, partner)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn partial_continuity_preserves_successes_through_interrupted_publication_and_repair() {
    let fx = mining_run_fixture_with_policy("", Some("disabled"), Some("auto_advisory")).await;
    let (scene_id, partner) = select_partial_continuity_receipt(&fx).await;
    let reopened = SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
        .await
        .unwrap();
    let read_relationship = || {
        let scene_id = scene_id.clone();
        reopened.read(move |conn| {
            let mut stmt = conn.prepare(
                "SELECT delta.trust_delta, delta.tension_delta, rel.trust, rel.tension,
                        delta.updated_at, rel.updated_at
                 FROM relationship_scene_delta delta
                 JOIN relates_to rel USING (branch_id, in_id, out_id)
                 WHERE delta.scene_id = ?1 AND delta.source = 'continuity_package'",
            )?;
            let rows = stmt.query_map([scene_id], |row| {
                Ok((
                    row.get::<_, i32>(0)?,
                    row.get::<_, i32>(1)?,
                    row.get::<_, i32>(2)?,
                    row.get::<_, i32>(3)?,
                    row.get::<_, i64>(4)?,
                    row.get::<_, i64>(5)?,
                ))
            })?;
            rows.collect::<Result<Vec<_>, _>>()
        })
    };
    let before = read_relationship().await.unwrap();
    assert!(
        matches!(before.as_slice(), [(3, 2, 3, 2, _, _)]),
        "{before:?}"
    );
    check_continuity_repair(&fx, "partial results", "Mara left the gate.", serde_json::json!({
        "character_states": [{"character_id": partner, "changes": {"notes": ["Opened the gate."]}}]
    })).await;
    assert_eq!(
        read_relationship().await.unwrap(),
        before,
        "partial repair reversed or rewrote a successful relationship contribution"
    );
    let progress = || {
        let scene_id = scene_id.clone();
        reopened.read(move |conn| {
            conn.query_row(
                "SELECT COUNT(*) FROM progression_event
                 WHERE kind='character_state_commit' AND source_scene_id=?1",
                [scene_id],
                |r| r.get::<_, usize>(0),
            )
        })
    };
    assert_eq!(progress().await.unwrap(), 2);
    for action in [
        "annotate beats",
        "save summary",
        "run checkpoint",
        "auto-checkpoint approved",
    ] {
        let response = execute_next(&fx).await;
        assert!(
            response["executed_action"]
                .as_str()
                .unwrap()
                .contains(action),
            "{response}"
        );
    }
    let (done, _, _, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(done.status, "completed");
    assert_eq!(progress().await.unwrap(), 2);
    assert_eq!(read_relationship().await.unwrap(), before);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn deliberate_continuity_replacement_reverses_omitted_relationships() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let (scene_id, partner) = select_partial_continuity_receipt(&fx).await;
    let pool = SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
        .await
        .unwrap();
    let repo = Repository::with_model_router(pool, fx.data_dir.clone(), ModelRouter::local_only());
    let (run, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let character = &rows[0].character_ids[0];
    let relationship = || repo.get_relationship(&run.active_branch_id, character, &partner);
    let applied = relationship().await.unwrap();
    assert_eq!((applied.trust, applied.tension), (3, 2));

    let mut draft = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1, "chapter_number": 1,
        "scene_order": 1, "full_text": "_keep_existing_", "content_rating": "general",
        "summary": "Mara waits.", "continuity_notes": ["No remaining continuity changes."],
    });
    let repair = fx
        .router
        .call_tool("authoring_save_scene_draft", draft.as_object())
        .await
        .unwrap();
    assert_eq!(repair.is_error, Some(false), "{repair:?}");

    draft["full_text"] = serde_json::json!("Mara waits alone.");
    let replaced = fx
        .router
        .call_tool("authoring_save_scene_draft", draft.as_object())
        .await
        .unwrap();
    assert_eq!(replaced.is_error, Some(false), "{replaced:?}");
    let committed = execute_next(&fx).await;
    assert!(
        committed["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );
    let cleared = relationship().await.unwrap();
    assert_eq!((cleared.trust, cleared.tension), (0, 0));
    let contributions = repo.pool().read(move |conn| conn.query_row(
        "SELECT COUNT(*) FROM relationship_scene_delta WHERE scene_id = ?1 AND source = 'continuity_package'",
        [scene_id], |row| row.get::<_, usize>(0),
    )).await.unwrap();
    assert_eq!(contributions, 0);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_host_package_records_a_durable_repairable_block() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let (_, _, planned, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let save = serde_json::json!({
        "project_id":fx.project_id, "run_id":fx.run_id,
        "book_number":1, "chapter_number":1, "scene_order":1, "content_rating":"general",
        "full_text":"Mara left the gate.", "summary":"Mara left the gate.",
        "character_states":[
            {"character_id":planned[0].character_ids[0], "changes":{"notes":["Opening the gate."]}},
            {"character_id":"character:missing-recovery-witness", "changes":{"notes":["Second item."]}}
        ]
    });
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", save.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    let (_, _, before, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let args = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id});
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER interrupt_continuity_write BEFORE INSERT ON progression_event
         BEGIN SELECT RAISE(ABORT, 'interrupt continuity write'); END;",
            )
        })
        .await
        .unwrap();
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{failed:?}").contains("interrupt continuity write"),
        "{failed:?}"
    );
    let (after_failure, _, after_scenes, _) =
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(after_failure.status, "active");
    assert!(after_scenes[0].blocked_reason.is_none());
    assert_eq!(
        after_scenes[0].scene_artifact_path,
        before[0].scene_artifact_path
    );
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER interrupt_continuity_write"))
        .await
        .unwrap();

    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{failed:?}").contains("failed to commit scene changes"),
        "{failed:?}"
    );
    assert!(
        format!("{failed:?}").contains("character not found"),
        "{failed:?}"
    );
    let second = SqlitePool::open(&fx._tmp.path().join("test_mining.db"))
        .await
        .unwrap();
    let scene_id = before[0].scene_id.clone().unwrap();
    let (progression_count, receipt_count) = second.read(move |conn| {
        let progression_count = conn.query_row(
            "SELECT COUNT(*) FROM progression_event WHERE kind='character_state_commit' AND source_scene_id=?1",
            [&scene_id], |row| row.get::<_, i64>(0),
        )?;
        let receipt_count = conn.query_row(
            "SELECT COUNT(*) FROM authoring_continuity_receipt WHERE scene_id=?1",
            [&scene_id], |row| row.get::<_, i64>(0),
        )?;
        Ok((progression_count, receipt_count))
    }).await.unwrap();
    assert_eq!((progression_count, receipt_count), (0, 0));
    let second_repo =
        Repository::with_model_router(second, fx.data_dir.clone(), ModelRouter::local_only());
    let (run, _, scenes, _) = second_repo
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "draft_saved");
    assert_eq!(scenes[0].scene_artifact_path, before[0].scene_artifact_path);
    assert_eq!(
        run.status, "blocked",
        "permanent invalid item remains unblocked with reason {:?}",
        scenes[0].blocked_reason
    );
    check_continuity_repair(
        &fx,
        "invalid character reference",
        "Mara left the gate.",
        serde_json::json!({
            "character_states": [{"character_id": planned[0].character_ids[0],
                                  "changes": {"notes": ["Opening the gate."]}}]
        }),
    )
    .await;
    let committed_scene = before[0].scene_id.clone().unwrap();
    let (progression, receipts) = second_repo.pool().read(move |conn| {
        Ok((
            conn.query_row("SELECT COUNT(*) FROM progression_event WHERE kind='character_state_commit' AND source_scene_id=?1",
                [&committed_scene], |row| row.get::<_, i64>(0))?,
            conn.query_row("SELECT COUNT(*) FROM authoring_continuity_receipt WHERE scene_id=?1 AND finalized=1",
                [&committed_scene], |row| row.get::<_, i64>(0))?,
        ))
    }).await.unwrap();
    assert_eq!((progression, receipts), (1, 1));
    shutdown(fx).await;
}

async fn check_invalid_continuity_item(
    package: impl FnOnce(&str) -> serde_json::Value,
    detail: &str,
    reason: &str,
) {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let repo = fx.svc.repository();
    let pause = execute_next(&fx).await;
    assert!(
        pause["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let (_, _, planned, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let prose = "Mara left the gate.";
    let mut draft = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1, "chapter_number": 1,
        "scene_order": 1, "full_text": prose, "content_rating": "general", "summary": prose,
    });
    draft.as_object_mut().unwrap().extend(
        package(&planned[0].character_ids[0])
            .as_object()
            .unwrap()
            .clone(),
    );
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", draft.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");

    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert!(format!("{result:?}").contains(detail), "{result:?}");
    check_continuity_repair(
        &fx,
        reason,
        prose,
        serde_json::json!({
            "continuity_notes": ["No canon changes after reviewing the invalid item."],
        }),
    )
    .await;
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_relationship_reference_blocks_continuity() {
    check_invalid_continuity_item(
        |character| serde_json::json!({
            "relationship_updates": [{"character_a_id": character,
                "character_b_id": "character:absent-partner", "trust_delta": 1, "tension_delta": 0,
                "reason": "Mara trusted the gate keeper."}]
        }),
        "character not found",
        "invalid character reference",
    ).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn malformed_canonical_fact_blocks_continuity() {
    check_invalid_continuity_item(
        |_| serde_json::json!({"canonical_facts": [{"value": "green"}]}),
        "predicate or key is required",
        "invalid canonical fact",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn invalid_fact_supersession_blocks_continuity() {
    check_invalid_continuity_item(
        |_| {
            serde_json::json!({"canonical_facts": [{"key": "gate_color", "value": "green",
            "supersedes_fact_id": "canonical_fact:absent-predecessor"}]})
        },
        "superseded canonical_fact",
        "invalid canonical fact",
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_run_target_provider_failure_cannot_select_a_stale_plan_generation() {
    use spindle_core::models::ConfigureAgentsInput;
    use spindle_harness::artifacts::SceneGenerationArtifact;
    use std::os::unix::fs::PermissionsExt;
    use std::time::Duration;
    use tokio::io::AsyncWriteExt;

    let fx = draft_parse_fixture("The sentry waits at the gate.").await;
    let repo = fx._svc.repository();
    let original = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let (args, old_path, old_bytes) = stage_unsaved_agent_package(&fx).await;
    let old: SceneGenerationArtifact = serde_json::from_slice(&old_bytes).unwrap();
    let (_, _, prior, _, version, revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();

    change_scene_summary_in_same_plan_row(repo, &original.id, "Plan B: cross the wet bridge.")
        .await;
    let local = fx._tmp.path();
    let gate = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let agent_path = local.join("gated_agent.py");
    std::fs::write(
        &agent_path,
        format!(
            r#"#!/usr/bin/env python3
import socket
with socket.create_connection(("127.0.0.1", {port}), timeout=10) as gate:
    assert gate.recv(1) == b'!'
print('intentionally invalid JSON from plan B')
"#,
            port = gate.local_addr().unwrap().port()
        ),
    )
    .unwrap();
    std::fs::set_permissions(&agent_path, std::fs::Permissions::from_mode(0o700)).unwrap();
    let original_config_path = local.join("config.toml");
    let gated_config_path = local.join("gated.toml");
    let config = std::fs::read_to_string(&original_config_path).unwrap();
    let gated_config = config.replace(
        universal_mock_agent_path().to_str().unwrap(),
        agent_path.to_str().unwrap(),
    );
    assert_ne!(config, gated_config);
    std::fs::write(&gated_config_path, gated_config).unwrap();
    fx._svc
        .configure_agents(ConfigureAgentsInput {
            config_path: Some(gated_config_path.to_str().unwrap().into()),
        })
        .unwrap();

    let execution = fx
        .router
        .call_tool("authoring_execute_next", args.as_object());
    tokio::pin!(execution);
    let (mut provider, _) = tokio::select! {
        res = execution.as_mut() => panic!("provider did not hit the gate: {res:?}"),
        res = tokio::time::timeout(Duration::from_secs(10), gate.accept()) => res.unwrap().unwrap(),
    };
    let replacement = "Plan C: climb the ridge in daylight.";
    change_scene_summary_in_same_plan_row(repo, &original.id, replacement).await;
    provider.write_all(b"!").await.unwrap();
    let result = tokio::time::timeout(Duration::from_secs(10), execution)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 2);
    let reopened = reopen_authoring_repository(&fx).await;
    let (_, _, after, _, after_version, after_revisions) = reopened
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_revisions, revisions);
    assert_eq!(after[0].phase, "pending");
    assert!(after[0].scene_id.is_none());
    assert_eq!(
        reopened
            .get_chapter_plan(&original.id)
            .await
            .unwrap()
            .scenes[0]
            .summary,
        replacement
    );
    assert_eq!(
        after[0].scene_artifact_path, prior[0].scene_artifact_path,
        "stale provider-error generation became durable: {result:?}"
    );
    assert_eq!(after_version, version);
    assert!(
        format!("{result:?}").contains("authoring draft plan changed"),
        "{result:?}"
    );
    assert_eq!(std::fs::read(&old_path).unwrap(), old_bytes);

    fx._svc
        .configure_agents(ConfigureAgentsInput {
            config_path: Some(original_config_path.to_str().unwrap().into()),
        })
        .unwrap();
    let retry = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retry.is_error, Some(false), "{retry:?}");
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 3);
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved[0].phase, "draft_saved");
    let artifact: SceneGenerationArtifact = serde_json::from_slice(
        &std::fs::read(selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await).unwrap(),
    )
    .unwrap();
    assert_ne!(artifact.generation_id, old.generation_id);
    assert!(artifact.prompt.contains(replacement));
    assert_eq!(std::fs::read(&old_path).unwrap(), old_bytes);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_report_retry_reuses_one_save_point() {
    let fx = auto_checkpoint_fixture("auto_advisory", true, Some(1), &["general"], false, true)
        .await
        .unwrap();
    let mut action = String::new();
    for _ in 0..12 {
        action = auto_execute_next(&fx).await["next_action"]
            .as_str()
            .unwrap()
            .to_string();
        if action.starts_with("run checkpoint") {
            break;
        }
    }
    assert!(action.starts_with("run checkpoint"), "{action}");
    let repo = fx.svc.repository();
    let (run, _, _, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let artifact = spindle_adapters::workspace::runtime_dir(&fx.data_dir)
        .join(&run.artifacts_dir)
        // A1 writes an immutable digest-suffixed report. Block its parent
        // so this reaches the same report-write boundary on the new layout.
        .join("checkpoints");
    std::fs::create_dir_all(artifact.parent().unwrap()).unwrap();
    std::fs::write(&artifact, b"block checkpoint report publication").unwrap();
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    std::fs::remove_file(&artifact).unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(format!("{failed:?}").contains("artifact"), "{failed:?}");
    let success = auto_execute_next(&fx).await;
    assert!(
        success["next_action"]
            .as_str()
            .unwrap()
            .starts_with("await checkpoint review")
    );
    let points = repo
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    auto_shutdown(fx).await;
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(
        points.len(),
        1,
        "One successful checkpoint left multiple save points after report retry"
    );
    assert_eq!(points[0].id, checkpoints[0].save_point_id);
}

async fn checkpoint_ready_fixture() -> AutoCheckpointFixture {
    let fx = auto_checkpoint_fixture("manual", true, Some(1), &["general"], false, true)
        .await
        .unwrap();
    for _ in 0..12 {
        let step = auto_execute_next(&fx).await;
        if step["next_action"]
            .as_str()
            .is_some_and(|action| action.starts_with("run checkpoint"))
        {
            return fx;
        }
    }
    panic!("fixture did not reach checkpoint creation");
}

async fn reopen_checkpoint_repo(fx: &AutoCheckpointFixture) -> Repository {
    Repository::with_model_router(
        SqlitePool::open(&fx._tmp.path().join("test_auto_checkpoint.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    )
}

async fn checkpoint_sql(fx: &AutoCheckpointFixture, sql: impl Into<String>) {
    let sql = sql.into();
    let pool = SqlitePool::open(&fx._tmp.path().join("test_auto_checkpoint.db"))
        .await
        .unwrap();
    pool.write(move |conn| conn.execute_batch(&sql))
        .await
        .unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_finalization_retry_reuses_published_report() {
    let fx = checkpoint_ready_fixture().await;
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    checkpoint_sql(
        &fx,
        "CREATE TRIGGER checkpoint_test_finalization BEFORE INSERT ON authoring_checkpoint
         BEGIN SELECT RAISE(ABORT, 'checkpoint finalization interrupted'); END;",
    )
    .await;
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{failed:?}").contains("checkpoint finalization interrupted"),
        "{failed:?}"
    );

    let reports = root.join("checkpoints");
    let original = std::fs::read_dir(&reports)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let bytes = std::fs::read(&original).unwrap();
    let before: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let repo = reopen_checkpoint_repo(&fx).await;
    let (run, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(checkpoints.is_empty());
    let before_points = repo
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(before_points.len(), 1);
    assert_eq!(before["save_point"]["save_point_id"], before_points[0].id);
    assert_eq!(std::fs::read_dir(&reports).unwrap().count(), 1);

    checkpoint_sql(&fx, "DROP TRIGGER checkpoint_test_finalization;").await;
    let reopened = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(repo),
        Some("workflow-authoring".to_string()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let succeeded = reopened
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(succeeded.is_error, Some(false), "{succeeded:?}");
    assert!(
        succeeded.structured_content.unwrap()["next_action"]
            .as_str()
            .unwrap()
            .starts_with("await checkpoint review")
    );

    let repo = reopen_checkpoint_repo(&fx).await;
    let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let points = repo
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(
        points.len(),
        1,
        "retry after finalization failure created a second backup"
    );
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].save_point_id, before_points[0].id);
    assert_eq!(
        root.join(checkpoints[0].report_artifact_path.as_ref().unwrap()),
        original
    );
    assert_eq!(std::fs::read(original).unwrap(), bytes);
    assert_eq!(std::fs::read_dir(&reports).unwrap().count(), 1);
    auto_shutdown(fx).await;
}

async fn execute_standalone_checkpoint(
    path: &std::path::Path,
    state: spindle_harness::state::HarnessState,
    client: &spindle_harness::mcp::McpHarnessClient,
) -> anyhow::Result<spindle_harness::execution::ExecutionResult> {
    use spindle_harness::{execution::execute_one, plan::NextAction};

    Box::pin(execute_one(
        path,
        state,
        client,
        NextAction::RunCheckpoint {
            start_chapter: 1,
            end_chapter: 1,
        },
    ))
    .await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_standalone_report_retry_reuses_one_save_point() {
    use spindle_harness::{
        mcp::{McpHarnessClient, TransportConfig},
        state::{HarnessSeed, HarnessState},
    };

    let fx = checkpoint_ready_fixture().await;
    let repo = fx.svc.repository();
    let (run, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let state_path = fx._tmp.path().join("standalone.json");
    let seed: HarnessSeed = serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "range": {"start_chapter": 1, "end_chapter": 1},
        "checkpoint_interval": 1,
        "chapters": [{
            "chapter_number": 1,
            "synopsis": "The first watch.",
            "scenes": [{
                "scene_order": 1,
                "location_id": scenes[0].location_id,
                "content_rating": "general"
            }]
        }]
    }))
    .unwrap();
    let mut state = HarnessState::from_seed(seed.clone(), run.active_branch_id.clone());
    state.chapters[0].scenes[0].scene_id = scenes[0].scene_id.clone();
    state.save(&state_path).unwrap();
    let root = state_path.parent().unwrap().join(&state.artifacts_dir);
    std::fs::create_dir_all(&root).unwrap();
    let checkpoint_dir = root.join("checkpoints");
    std::fs::write(&checkpoint_dir, b"block standalone checkpoint report").unwrap();
    let listener = crate::internal_listener::spawn_internal_listener(fx.svc.clone())
        .await
        .unwrap();
    let url = format!("http://{}/mcp?profile=full", listener.addr());
    let transport = TransportConfig::Http { url };
    let client = McpHarnessClient::connect(&transport).await.unwrap();
    let failed = execute_standalone_checkpoint(
        &state_path,
        HarnessState::load(&state_path).unwrap(),
        &client,
    )
    .await;
    let Err(error) = failed else {
        panic!("standalone report write unexpectedly succeeded");
    };
    assert!(format!("{error:#}").contains("artifact"), "{error:#}");
    let initial_points = reopen_checkpoint_repo(&fx)
        .await
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(initial_points.len(), 1);
    drop(client);
    drop(listener);
    std::fs::remove_file(&checkpoint_dir).unwrap();

    let restarted = SqliteSpindleService::new(reopen_checkpoint_repo(&fx).await);
    let listener = crate::internal_listener::spawn_internal_listener(restarted)
        .await
        .unwrap();
    let transport = TransportConfig::Http {
        url: format!("http://{}/mcp?profile=full", listener.addr()),
    };
    let client = McpHarnessClient::connect(&transport).await.unwrap();
    let stale = HarnessState::load(&state_path).unwrap();
    let current = std::fs::read_to_string(&state_path).unwrap() + "\n";
    std::fs::write(&state_path, current).unwrap();
    let Err(error) = execute_standalone_checkpoint(&state_path, stale, &client).await else {
        panic!("stale standalone state replaced the current revision");
    };
    assert!(
        format!("{error:#}").contains("changed since it was loaded"),
        "{error:#}"
    );
    assert!(
        HarnessState::load(&state_path)
            .unwrap()
            .checkpoint_history
            .is_empty()
    );
    let published = std::fs::read_dir(&checkpoint_dir)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let published_bytes = std::fs::read(&published).unwrap();

    let retry = execute_standalone_checkpoint(
        &state_path,
        HarnessState::load(&state_path).unwrap(),
        &client,
    )
    .await
    .unwrap();
    let durable = HarnessState::load(&state_path).unwrap();
    assert_eq!(durable.checkpoint_history.len(), 1);
    let checkpoint = &durable.checkpoint_history[0];
    assert_eq!(
        retry.state.checkpoint_history[0].save_point_id,
        checkpoint.save_point_id
    );
    let points = reopen_checkpoint_repo(&fx)
        .await
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(points.len(), 1, "standalone retry created a second backup");
    assert_eq!(checkpoint.save_point_id, initial_points[0].id);
    assert_eq!(
        root.join(checkpoint.report_artifact_path.as_ref().unwrap()),
        published
    );
    assert_eq!(std::fs::read(&published).unwrap(), published_bytes);
    assert_eq!(std::fs::read_dir(&checkpoint_dir).unwrap().count(), 1);
    let report: serde_json::Value = serde_json::from_slice(&published_bytes).unwrap();
    assert_eq!(
        report["save_point"]["save_point_id"],
        checkpoint.save_point_id
    );
    let next_path = fx._tmp.path().join("new-standalone.json");
    let mut next = HarnessState::from_seed(seed, run.active_branch_id.clone());
    next.chapters[0].scenes[0].scene_id = scenes[0].scene_id.clone();
    next.save(&next_path).unwrap();
    let fresh =
        execute_standalone_checkpoint(&next_path, HarnessState::load(&next_path).unwrap(), &client)
            .await
            .unwrap();
    let fresh_id = &fresh.state.checkpoint_history[0].save_point_id;
    assert_ne!(fresh_id, &checkpoint.save_point_id);

    let manual = spindle_core::models::CreateSavePointInput {
        project_id: fx.project_id.clone(),
        name: "manual same-name snapshot".into(),
        description: None,
    };
    let manual_first = client.create_save_point(&manual).await.unwrap();
    let manual_second = client.create_save_point(&manual).await.unwrap();
    assert_ne!(manual_first.save_point_id, manual_second.save_point_id);
    let points = reopen_checkpoint_repo(&fx)
        .await
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(points.len(), 4);
    assert!(points.iter().any(|point| &point.id == fresh_id));
    drop(client);
    drop(listener);
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_persistence_failures_recover_the_reserved_id() {
    for (trigger, sqlite_error, fail, expected_reserved, expected_file, expected_point) in [
        (
            "reserve_checkpoint",
            "checkpoint reservation interrupted",
            "CREATE TRIGGER reserve_checkpoint BEFORE INSERT ON checkpoint_operation
             BEGIN SELECT RAISE(ABORT, 'checkpoint reservation interrupted'); END;",
            false, false, false,
        ),
        (
            "register_checkpoint_snapshot",
            "checkpoint snapshot registration interrupted",
            "CREATE TRIGGER register_checkpoint_snapshot BEFORE INSERT ON save_point
             BEGIN SELECT RAISE(ABORT, 'checkpoint snapshot registration interrupted'); END;",
            true, true, false,
        ),
        (
            "stage_checkpoint_report",
            "checkpoint report staging interrupted",
            "CREATE TRIGGER stage_checkpoint_report BEFORE UPDATE OF report_json ON checkpoint_operation
             BEGIN SELECT RAISE(ABORT, 'checkpoint report staging interrupted'); END;",
            true, true, true,
        ),
    ] {
        let fx = checkpoint_ready_fixture().await;
        let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
        let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
        checkpoint_sql(&fx, fail).await;
        let failed = fx.router.call_tool("authoring_execute_next", args.as_object()).await.unwrap();
        assert_eq!(failed.is_error, Some(true), "{failed:?}");
        assert!(format!("{failed:?}").contains(sqlite_error), "{failed:?}");

        let repo = reopen_checkpoint_repo(&fx).await;
        let (run, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
        let points = repo.list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id).await.unwrap();
        assert!(checkpoints.is_empty());
        assert_eq!(points.len(), usize::from(expected_point));
        assert!(!root.join("checkpoints").exists());
        let reserved = checkpoint_reservations(&fx).await;
        assert_eq!(reserved.len(), usize::from(expected_reserved));
        let snapshot_path = reserved.first().map(|id| {
            fx.data_dir.join("save-points").join(format!("{}.json", id.strip_prefix("save_point:").unwrap()))
        });
        let before = snapshot_path.as_ref().filter(|path| path.exists()).map(|path| std::fs::read(path).unwrap());
        assert_eq!(before.is_some(), expected_file);

        let clear = format!("DROP TRIGGER {trigger};");
        checkpoint_sql(&fx, clear).await;
        let reopened = crate::tools::ToolRouter::with_tool_profile_and_serialization(
            SqliteSpindleService::new(repo),
            Some("workflow-authoring".to_string()),
            std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
        );
        let retry = reopened.call_tool("authoring_execute_next", args.as_object()).await.unwrap();
        assert_eq!(retry.is_error, Some(false), "{retry:?}");
        let repo = reopen_checkpoint_repo(&fx).await;
        let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
        let points = repo.list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id).await.unwrap();
        assert_eq!(checkpoints.len(), 1);
        assert_eq!(points.len(), 1);
        assert_eq!(checkpoints[0].save_point_id, points[0].id);
        assert_eq!(checkpoint_reservations(&fx).await, [points[0].id.clone()]);
        let report = read_selected_checkpoint_report(&root, &checkpoints[0]);
        assert_eq!(report["save_point"]["save_point_id"], points[0].id);
        assert_eq!(std::fs::read_dir(root.join("checkpoints")).unwrap().count(), 1);
        if let Some(bytes) = before {
            assert_eq!(std::fs::read(snapshot_path.unwrap()).unwrap(), bytes);
        }
        auto_shutdown(fx).await;
    }
}

async fn checkpoint_reservations(fx: &AutoCheckpointFixture) -> Vec<String> {
    let pool = SqlitePool::open(&fx._tmp.path().join("test_auto_checkpoint.db"))
        .await
        .unwrap();
    pool.read(|conn| {
        conn.prepare("SELECT save_point_id FROM checkpoint_operation ORDER BY save_point_id")?
            .query_map([], |row| row.get(0))?
            .collect()
    })
    .await
    .unwrap()
}

fn read_selected_checkpoint_report(
    root: &std::path::Path,
    checkpoint: &spindle_adapters::sqlite::records::AuthoringCheckpoint,
) -> serde_json::Value {
    serde_json::from_slice(
        &std::fs::read(root.join(checkpoint.report_artifact_path.as_ref().unwrap())).unwrap(),
    )
    .unwrap()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_same_operation_race_reuses_snapshot_report_and_run_event() {
    let fx = checkpoint_ready_fixture().await;
    let repo = reopen_checkpoint_repo(&fx).await;
    let other = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(repo),
        Some("workflow-authoring".to_string()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let input: spindle_core::models::AuthoringExecuteNextInput = serde_json::from_value(
        serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"}),
    )
    .unwrap();
    let barrier = tokio::sync::Barrier::new(2);
    let first = Box::pin(fx.router.handle_authoring_execute_next_with_seam(
        input.clone(),
        || async {
            barrier.wait().await;
        },
    ));
    let second = Box::pin(
        other.handle_authoring_execute_next_with_seam(input, || async {
            barrier.wait().await;
        }),
    );
    let (first, second) = tokio::time::timeout(std::time::Duration::from_secs(15), async {
        tokio::join!(first, second)
    })
    .await
    .unwrap();
    let first = first.unwrap();
    let second = second.unwrap();
    assert!(first.next_action.starts_with("await checkpoint review"));
    assert_eq!(first.next_action, second.next_action);
    assert_eq!(
        [first, second]
            .iter()
            .filter(|result| result.executed_action.starts_with("run checkpoint"))
            .count(),
        1
    );
    let repo = reopen_checkpoint_repo(&fx).await;
    let (run, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let points = repo
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(points.len(), 1);
    assert_eq!(checkpoints[0].save_point_id, points[0].id);
    assert_eq!(checkpoint_reservations(&fx).await, [points[0].id.clone()]);
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let report = read_selected_checkpoint_report(&root, &checkpoints[0]);
    assert_eq!(report["save_point"]["save_point_id"], points[0].id);
    assert_eq!(
        std::fs::read_dir(root.join("checkpoints")).unwrap().count(),
        1
    );
    assert_eq!(
        auto_run_events(&fx)
            .await
            .iter()
            .filter(|kind| kind.as_str() == "checkpoint_created")
            .count(),
        1
    );
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_uses_a_new_generation_when_persisted_prose_changes() {
    let fx = checkpoint_ready_fixture().await;
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let repo = fx.svc.repository();
    let (run, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = scenes[0].scene_id.as_deref().unwrap();
    let original_prose = repo.get_scene(scene_id).await.unwrap().full_text;
    let revised_prose = "Mara crossed the outpost and carried the last lantern to the hillside.";
    assert_ne!(original_prose, revised_prose);

    // Change actual manuscript input in the transaction that stages the
    // report, after registration of the old snapshot and before run commit.
    checkpoint_sql(&fx, "
        CREATE TRIGGER edit_after_checkpoint_snapshot
        AFTER UPDATE OF report_json ON checkpoint_operation
        BEGIN
            UPDATE scene SET full_text = 'Mara crossed the outpost and carried the last lantern to the hillside.'
            WHERE project_id = NEW.project_id AND branch_id = NEW.branch_id;
        END;
    ").await;
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{failed:?}").contains("run changed while publishing artifacts"),
        "{failed:?}"
    );
    let old_id = checkpoint_reservations(&fx).await.remove(0);
    let reopened = reopen_checkpoint_repo(&fx).await;
    let (_, _, _, checkpoints) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert!(checkpoints.is_empty());
    assert_eq!(
        reopened.get_scene(scene_id).await.unwrap().full_text,
        revised_prose
    );
    checkpoint_sql(&fx, "DROP TRIGGER edit_after_checkpoint_snapshot;").await;

    let retry = auto_execute_next(&fx).await;
    assert!(
        retry["next_action"]
            .as_str()
            .unwrap()
            .starts_with("await checkpoint review"),
        "{retry:?}"
    );
    let reopened = reopen_checkpoint_repo(&fx).await;
    let (_, _, _, checkpoints) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let points = reopened
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(points.len(), 2);
    let new_id = &checkpoints[0].save_point_id;
    assert_ne!(new_id, &old_id);
    assert_eq!(
        read_selected_checkpoint_report(&root, &checkpoints[0])["save_point"]["save_point_id"],
        *new_id
    );
    for (id, expected_prose) in [
        (old_id.as_str(), original_prose.as_str()),
        (new_id.as_str(), revised_prose),
    ] {
        let save_point = points.iter().find(|point| point.id == id).unwrap();
        let snapshot: serde_json::Value = serde_json::from_slice(
            &std::fs::read(
                fx.data_dir
                    .join(save_point.snapshot_file_path.as_ref().unwrap()),
            )
            .unwrap(),
        )
        .unwrap();
        assert_eq!(
            snapshot["tables"]["scene"]
                .as_array()
                .unwrap()
                .iter()
                .find(|scene| scene["id"] == scene_id)
                .unwrap()["full_text"],
            expected_prose
        );
    }
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_resumes_after_snapshot_file_cannot_be_written() {
    let fx = checkpoint_ready_fixture().await;
    let snapshot_dir = fx.data_dir.join("save-points");
    std::fs::write(&snapshot_dir, b"block snapshot file publication").unwrap();
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{failed:?}").contains("failed to create save point"),
        "{failed:?}"
    );
    let reserved = checkpoint_reservations(&fx).await;
    assert_eq!(reserved.len(), 1);
    let repo = reopen_checkpoint_repo(&fx).await;
    let (run, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(checkpoints.is_empty());
    assert!(
        repo.list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        std::fs::read(&snapshot_dir).unwrap(),
        b"block snapshot file publication"
    );
    std::fs::remove_file(&snapshot_dir).unwrap();

    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(repo),
        Some("workflow-authoring".to_string()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let retry = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(retry.is_error, Some(false), "{retry:?}");
    let repo = reopen_checkpoint_repo(&fx).await;
    let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let points = repo
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].save_point_id, reserved[0]);
    assert_eq!(points[0].id, reserved[0]);
    assert_eq!(std::fs::read_dir(snapshot_dir).unwrap().count(), 1);
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    assert_eq!(
        read_selected_checkpoint_report(&root, &checkpoints[0])["save_point"]["save_point_id"],
        reserved[0]
    );
    auto_shutdown(fx).await;
}

fn assert_checkpoint_db_integrity(db: &rusqlite::Connection) -> rusqlite::Result<()> {
    let integrity: String = db.query_row("PRAGMA main.integrity_check", [], |row| row.get(0))?;
    assert_eq!(integrity, "ok");
    let violations = db
        .prepare("PRAGMA main.foreign_key_check")?
        .query_map([], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(2)?))
        })?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    assert!(violations.is_empty(), "{violations:?}");
    Ok(())
}

// Seed a genuine pre-ledger schema. Removing V73 from a newer database
// would leave a gap that the startup history check must reject.
fn seed_pre_ledger_checkpoint(fx: &AutoCheckpointFixture) -> anyhow::Result<std::path::PathBuf> {
    let legacy = fx._tmp.path().join("before_checkpoint_operations.db");
    let mut db = rusqlite::Connection::open(&legacy)?;
    spindle_adapters::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(72))
        .run(&mut db)?;
    let source = fx._tmp.path().join("test_auto_checkpoint.db");
    db.execute(
        "ATTACH DATABASE ?1 AS fixture",
        [source.to_str().expect("UTF-8 fixture path")],
    )?;
    db.pragma_update(None, "foreign_keys", true)?;
    let tx = db.transaction()?;
    tx.pragma_update(None, "defer_foreign_keys", true)?;
    for table in [
        "project",
        "bible_branch",
        "book",
        "chapter",
        "character",
        "location",
        "scene",
        "chapter_summary",
        "save_point",
        "authoring_run",
        "authoring_run_chapter",
        "authoring_run_scene",
        "authoring_scene_revision",
        "authoring_continuity_receipt",
        "authoring_checkpoint",
    ] {
        if table == "authoring_scene_revision" {
            // V63 stamps each inserted scene. Keep the original run's revision.
            tx.execute("DELETE FROM main.authoring_scene_revision", [])?;
        }
        // Project onto the columns present at V72, before replacement markers.
        let columns = tx
            .prepare(&format!("SELECT * FROM main.{table}"))?
            .column_names()
            .join(", ");
        tx.execute(
            &format!("INSERT INTO main.{table} ({columns}) SELECT {columns} FROM fixture.{table}"),
            [],
        )?;
    }
    tx.commit()?;
    db.execute_batch("DETACH DATABASE fixture;")?;
    assert_checkpoint_db_integrity(&db)?;
    let version: i64 = db.query_row(
        "SELECT max(version) FROM refinery_schema_history",
        [],
        |r| r.get(0),
    )?;
    assert_eq!(version, 72);
    let has_ledger: bool = db.query_row(
        "SELECT EXISTS(SELECT 1 FROM sqlite_schema WHERE name='checkpoint_operation')",
        [],
        |r| r.get(0),
    )?;
    assert!(!has_ledger);
    Ok(legacy)
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_reads_a_completed_operation_from_before_the_migration() {
    let fx = checkpoint_ready_fixture().await;
    let initial = auto_execute_next(&fx).await;
    let repo = fx.svc.repository();
    let (run, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(checkpoints.len(), 1);
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let report_path = root.join(checkpoints[0].report_artifact_path.as_ref().unwrap());
    let original_report = std::fs::read(&report_path).unwrap();

    assert_eq!(
        checkpoint_reservations(&fx).await,
        [checkpoints[0].save_point_id.clone()]
    );
    let legacy = seed_pre_ledger_checkpoint(&fx).unwrap();
    let restarted = Repository::with_model_router(
        SqlitePool::open(&legacy).await.unwrap(),
        fx.data_dir.clone(),
        ModelRouter::local_only(),
    );
    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(restarted.clone()),
        Some("workflow-authoring".to_string()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let result = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let summary = result.structured_content.unwrap();
    assert_eq!(summary["next_action"], initial["next_action"]);
    assert_eq!(summary["executed_action"], "none");
    let (_, _, _, checkpoints_after) = restarted
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoints_after.len(), 1);
    assert_eq!(
        checkpoints_after[0].save_point_id,
        checkpoints[0].save_point_id
    );
    assert_eq!(
        checkpoints_after[0].report_artifact_path,
        checkpoints[0].report_artifact_path
    );
    let points = restarted
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].id, checkpoints_after[0].save_point_id);
    assert_eq!(std::fs::read(report_path).unwrap(), original_report);
    let operations = restarted
        .pool()
        .read(|conn| {
            assert_checkpoint_db_integrity(conn)?;
            conn.query_row("SELECT count(*) FROM checkpoint_operation", [], |row| {
                row.get::<_, i64>(0)
            })
        })
        .await
        .unwrap();
    assert_eq!(operations, 0);
    auto_shutdown(fx).await;
}

pub(crate) async fn checkpoint_summary_edit_on_request(
    service: &SqliteSpindleService,
    project_id: &str,
    scope: &spindle_core::models::StandaloneCheckpoint,
) -> anyhow::Result<()> {
    if scope.run_id != "a5-review-in-flight-summary-edit" {
        return Ok(());
    }
    let project_id = project_id.to_owned();
    let branch_id = scope.branch_id.clone();
    service.repository().pool().write(move |conn| {
        let edited = conn.execute(
            "UPDATE chapter_summary SET summary = 'Summary committed between the resource read and the snapshot.'
             WHERE project_id = ?1 AND branch_id = ?2 AND book_number = 1 AND chapter_number = 1",
            [project_id.as_str(), branch_id.as_str()],
        )?;
        assert_eq!(edited, 1);
        Ok(())
    }).await
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_standalone_report_matches_snapshot_summary_generation() {
    use spindle_harness::{
        mcp::{McpHarnessClient, TransportConfig},
        state::{HarnessSeed, HarnessState},
    };

    let fx = checkpoint_ready_fixture().await;
    let repo = fx.svc.repository();
    let (run, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let state_path = fx._tmp.path().join("standalone-generation.json");
    let seed: HarnessSeed = serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "range": {"start_chapter": 1, "end_chapter": 1},
        "checkpoint_interval": 1,
        "chapters": [{
            "chapter_number": 1,
            "synopsis": "The first watch.",
            "scenes": [{
                "scene_order": 1,
                "location_id": scenes[0].location_id,
                "content_rating": "general"
            }]
        }]
    }))
    .unwrap();
    let mut state = HarnessState::from_seed(seed, run.active_branch_id.clone());
    state.artifact_run_id = Some("a5-review-in-flight-summary-edit".into());
    state.chapters[0].scenes[0].scene_id = scenes[0].scene_id.clone();
    state.save(&state_path).unwrap();
    let root = state_path.parent().unwrap().join(&state.artifacts_dir);
    let listener = crate::internal_listener::spawn_internal_listener(fx.svc.clone())
        .await
        .unwrap();
    let transport = TransportConfig::Http {
        url: format!("http://{}/mcp?profile=full", listener.addr()),
    };
    let client = McpHarnessClient::connect(&transport).await.unwrap();
    let old_request = serde_json::json!({
        "project_id": fx.project_id, "name": "obsolete keyed checkpoint", "description": null,
        "checkpoint": {
            "run_id": "old-checkpoint-client", "branch_id": run.active_branch_id,
            "book_number": 1, "start_chapter": 1, "end_chapter": 1
        }
    });
    let rejected = client
        .call_tool::<_, serde_json::Value>("create_save_point", &old_request)
        .await
        .unwrap_err();
    assert!(
        format!("{rejected:#}").contains("upgrade spindle-harness"),
        "{rejected:#}"
    );
    assert!(checkpoint_reservations(&fx).await.is_empty());
    execute_standalone_checkpoint(
        &state_path,
        HarnessState::load(&state_path).unwrap(),
        &client,
    )
    .await
    .unwrap();
    let durable = HarnessState::load(&state_path).unwrap();
    assert_eq!(durable.checkpoint_history.len(), 1);
    let cp = &durable.checkpoint_history[0];
    let points = reopen_checkpoint_repo(&fx)
        .await
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].id, cp.save_point_id);
    let report: serde_json::Value = serde_json::from_slice(
        &std::fs::read(root.join(cp.report_artifact_path.as_ref().unwrap())).unwrap(),
    )
    .unwrap();
    let snapshot: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            fx.data_dir
                .join(points[0].snapshot_file_path.as_ref().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    assert_eq!(report["save_point"]["save_point_id"], cp.save_point_id);
    let summary = |rows: &serde_json::Value| {
        rows.as_array()
            .unwrap()
            .iter()
            .find(|summary| summary["chapter_number"] == 1)
            .unwrap()["summary"]
            .as_str()
            .unwrap()
            .to_string()
    };
    let snapshot_summary = summary(&snapshot["tables"]["chapter_summary"]);
    assert_eq!(
        snapshot_summary,
        "Summary committed between the resource read and the snapshot."
    );
    let report_summary = summary(&report["chapter_summaries"]);
    drop(client);
    drop(listener);
    auto_shutdown(fx).await;
    assert_eq!(
        report_summary, snapshot_summary,
        "checkpoint report describes a different input generation than its backup"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_standalone_retry_rekeys_changed_inherited_summary() {
    use spindle_harness::{
        mcp::{McpHarnessClient, TransportConfig},
        state::{HarnessSeed, HarnessState},
    };

    let fx = checkpoint_ready_fixture().await;
    let repo = fx.svc.repository();
    let (run, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let branch = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "Inherited checkpoint review".to_owned(),
            branch_type: "feature".to_owned(),
            description: None,
            parent_branch_id: Some(run.active_branch_id.clone()),
        })
        .await
        .unwrap()
        .branch_id;
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: branch.clone(),
        })
        .await
        .unwrap();
    let state_path = fx._tmp.path().join("standalone-inherited-generation.json");
    let seed: HarnessSeed = serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id,
        "book_number": 1,
        "range": {"start_chapter": 1, "end_chapter": 1},
        "checkpoint_interval": 1,
        "chapters": [{
            "chapter_number": 1,
            "synopsis": "The first watch.",
            "scenes": [{
                "scene_order": 1,
                "location_id": scenes[0].location_id,
                "content_rating": "general"
            }]
        }]
    }))
    .unwrap();
    let mut state = HarnessState::from_seed(seed, branch.clone());
    state.chapters[0].scenes[0].scene_id = scenes[0].scene_id.clone();
    state.save(&state_path).unwrap();
    let root = state_path.parent().unwrap().join(&state.artifacts_dir);
    let listener = crate::internal_listener::spawn_internal_listener(fx.svc.clone())
        .await
        .unwrap();
    let transport = TransportConfig::Http {
        url: format!("http://{}/mcp?profile=full", listener.addr()),
    };
    let client = McpHarnessClient::connect(&transport).await.unwrap();

    let stale = HarnessState::load(&state_path).unwrap();
    let current = std::fs::read_to_string(&state_path).unwrap() + "\n";
    std::fs::write(&state_path, current).unwrap();
    let Err(error) = execute_standalone_checkpoint(&state_path, stale, &client).await else {
        panic!("fixture did not interrupt local state after publishing the report");
    };
    assert!(
        format!("{error:#}").contains("changed since it was loaded"),
        "{error:#}"
    );
    let reports = root.join("checkpoints");
    let first = std::fs::read_dir(&reports)
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let old: serde_json::Value = serde_json::from_slice(&std::fs::read(&first).unwrap()).unwrap();
    let summary = |report: &serde_json::Value| {
        let summary = report["chapter_summaries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|summary| summary["chapter_number"] == 1)
            .unwrap();
        assert_eq!(summary["branch_id"], run.active_branch_id);
        summary["summary"].as_str().unwrap().to_string()
    };
    let original = summary(&old);
    let changed = "Parent summary revised while child checkpoint is pending.";
    assert_ne!(original, changed);
    let parent = run.active_branch_id.clone();
    let project = fx.project_id.clone();
    repo.pool().write(move |conn| {
        let edited = conn.execute(
            "UPDATE chapter_summary SET summary = ?1 WHERE project_id = ?2 AND branch_id = ?3 AND book_number = 1 AND chapter_number = 1",
            [changed, project.as_str(), parent.as_str()],
        )?;
        assert_eq!(edited, 1);
        Ok(())
    }).await.unwrap();

    execute_standalone_checkpoint(
        &state_path,
        HarnessState::load(&state_path).unwrap(),
        &client,
    )
    .await
    .unwrap();
    let durable = HarnessState::load(&state_path).unwrap();
    let cp = &durable.checkpoint_history[0];
    let points = reopen_checkpoint_repo(&fx)
        .await
        .list_save_points_by_project_and_branch(&fx.project_id, &branch)
        .await
        .unwrap();
    assert_eq!(points.len(), 2);
    for point in &points {
        let snapshot: serde_json::Value = serde_json::from_slice(
            &std::fs::read(fx.data_dir.join(point.snapshot_file_path.as_ref().unwrap())).unwrap(),
        )
        .unwrap();
        assert_eq!(snapshot["tables"]["chapter_summary"], serde_json::json!([]));
    }
    let selected = root.join(cp.report_artifact_path.as_ref().unwrap());
    let new: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&selected).unwrap()).unwrap();
    assert_ne!(first, selected);
    assert_eq!(summary(&new), changed);
    assert_eq!(std::fs::read_dir(&reports).unwrap().count(), 2);
    assert!(points.iter().any(|point| point.id == cp.save_point_id));
    drop(client);
    drop(listener);
    auto_shutdown(fx).await;
    assert_ne!(
        old["save_point"]["save_point_id"], new["save_point"]["save_point_id"],
        "initial reports for two inherited input generations share one save point ID"
    );
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_supervisor_rechecks_inherited_summary_before_run_commit() {
    let fx = checkpoint_ready_fixture().await;
    let repo = fx.svc.repository();
    let (mut run, chapters, mut scenes, checkpoints) =
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let parent = run.active_branch_id.clone();
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    fx.svc
        .create_chapter(spindle_core::models::CreateChapterInput {
            project_id: fx.project_id.clone(),
            book_number: Some(1),
            book_id: None,
            chapter_number: Some(2),
            title: Some("Inherited chapter".into()),
        })
        .await
        .unwrap();
    let fixture = &fx;
    let save_summary = |chapter_number, summary: &'static str| async move {
        let input = serde_json::from_value(serde_json::json!({
            "project_id": fixture.project_id, "book_number": 1, "chapter_number": chapter_number,
            "summary": summary,
        }))
        .unwrap();
        fixture.svc.save_summary(input).await.unwrap();
    };
    save_summary(2, "The parent summary before checkpoint publication.").await;
    let child = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "Child checkpoint input".into(),
            branch_type: "feature".into(),
            description: None,
            parent_branch_id: Some(parent.clone()),
        })
        .await
        .unwrap()
        .branch_id;
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: child.clone(),
        })
        .await
        .unwrap();
    let scene = repo
        .get_scene(scenes[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    let new = fx.svc.save_scene_draft(serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id, "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": scene.full_text, "summary": scene.summary, "content_rating": "general",
        "tone": "solemn",
    })).unwrap()).await.unwrap();
    assert_ne!(new.scene_id, scene.id);
    save_summary(1, "The finished chapter on the child branch.").await;
    run.active_branch_id = child.clone();
    scenes[0].scene_id = Some(new.scene_id);
    repo.save_authoring_run(run, chapters, scenes, checkpoints)
        .await
        .unwrap();
    assert!(
        auto_status(&fx).await["next_action"]
            .as_str()
            .unwrap()
            .starts_with("run checkpoint")
    );

    checkpoint_sql(&fx, "CREATE TRIGGER replace_inherited_summary AFTER UPDATE OF report_json ON checkpoint_operation
     BEGIN
         UPDATE chapter_summary SET summary = 'The parent summary changed before the child run committed.'
         WHERE project_id = NEW.project_id AND branch_id = (
             SELECT parent_branch_id FROM bible_branch WHERE id = NEW.branch_id
         ) AND chapter_number = 2;
     END;").await;
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert!(
        format!("{result:?}").contains("run changed while publishing artifacts"),
        "{result:?}"
    );

    let repo = reopen_checkpoint_repo(&fx).await;
    let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(checkpoints.is_empty());
    let old = checkpoint_reservations(&fx).await;
    assert_eq!(old.len(), 1);
    checkpoint_sql(&fx, "DROP TRIGGER replace_inherited_summary;").await;
    let retry = auto_execute_next(&fx).await;
    assert!(
        retry["next_action"]
            .as_str()
            .unwrap()
            .starts_with("await checkpoint review")
    );
    let repo = reopen_checkpoint_repo(&fx).await;
    let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert_ne!(checkpoints[0].save_point_id, old[0]);
    let points = repo
        .list_save_points_by_project_and_branch(&fx.project_id, &child)
        .await
        .unwrap();
    assert_eq!(points.len(), 2);
    let report = read_selected_checkpoint_report(&root, &checkpoints[0]);
    let inherited = report["chapter_summaries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|summary| summary["chapter_number"] == 2)
        .unwrap();
    assert_eq!(inherited["branch_id"], parent);
    assert_eq!(
        inherited["summary"],
        "The parent summary changed before the child run committed."
    );
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_rechecks_timeline_endpoint_outside_lineage() {
    use spindle_core::models::{
        CheckConsistencyInput, ConsistencyScopeInput, CreateTemporalInterventionInput,
        CreateTimelineEventInput, StoryPlacement,
    };
    let fx = checkpoint_ready_fixture().await;
    let repo = fx.svc.repository();
    let (run, _, _, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
    let parent = run.active_branch_id.clone();
    let create_event = |title: &'static str, chapter_number| {
        let service = &fx.svc;
        let project_id = fx.project_id.clone();
        async move {
            service
                .create_timeline_event(CreateTimelineEventInput {
                    project_id,
                    title: title.into(),
                    event_type: "anchor".into(),
                    placement: StoryPlacement {
                        book_number: 1,
                        chapter_number,
                        scene_order: Some(1),
                        note: None,
                    },
                    summary: title.into(),
                    related_entity_ids: vec![],
                })
                .await
                .unwrap()
                .timeline_event_id
        }
    };
    let source = create_event("Lineage timeline source", 1).await;
    let child = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "Discardable timeline descendant".into(),
            branch_type: "feature".into(),
            description: None,
            parent_branch_id: Some(parent.clone()),
        })
        .await
        .unwrap()
        .branch_id;
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: child,
        })
        .await
        .unwrap();
    let target = create_event("Off-lineage timeline target", 2).await;
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: parent.clone(),
        })
        .await
        .unwrap();
    fx.svc
        .create_temporal_intervention(CreateTemporalInterventionInput {
            project_id: fx.project_id.clone(),
            title: "Cross-branch intervention".into(),
            intervention_type: "message".into(),
            source_event_id: Some(source),
            target_event_id: Some(target.clone()),
            summary: "Explicit reference to an event owned by the descendant.".into(),
            consequences: vec![],
            status: Some("planned".into()),
        })
        .await
        .unwrap();
    let audit = || {
        let service = &fx.svc;
        let project_id = fx.project_id.clone();
        async move {
            service
                .check_consistency(CheckConsistencyInput {
                    project_id,
                    scope: ConsistencyScopeInput::chapter_range(1, 1, 1, 1),
                    checks: vec!["timeline_continuity".into()],
                    severity_filter: vec![],
                    deep_check: Some(false),
                    deep_scan_offset: None,
                    semantic_mode: None,
                    semantic_host_reports: vec![],
                    subjects: vec![],
                    format: None,
                    budget_tokens: None,
                })
                .await
                .unwrap()
        }
    };
    assert!(audit().await.issues.iter().any(|issue| {
        issue
            .message
            .contains("points from an earlier event to a later one")
    }));
    checkpoint_sql(
        &fx,
        &format!(
            "CREATE TRIGGER move_off_lineage_endpoint AFTER INSERT ON checkpoint_operation
        BEGIN
            UPDATE timeline_event
            SET placement = json_set(placement, '$.chapter_number', 1)
            WHERE id = '{target}';
        END;"
        ),
    )
    .await;
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,"mode":"agent"});
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    let reopened = reopen_checkpoint_repo(&fx).await;
    let moved = reopened.get_timeline_event(&target).await.unwrap();
    assert_eq!(moved.placement.chapter_number, 1);
    assert!(!audit().await.issues.iter().any(|issue| {
        issue
            .message
            .contains("points from an earlier event to a later one")
    }));
    let (_, _, _, checkpoints) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    if let Some(checkpoint) = checkpoints.first() {
        let report = read_selected_checkpoint_report(&root, checkpoint);
        assert!(
            report["consistency"]["issues"]
                .as_array()
                .unwrap()
                .iter()
                .any(|issue| {
                    issue["message"].as_str().is_some_and(|message| {
                        message.contains("points from an earlier event to a later one")
                    })
                }),
            "{report}"
        );
        let points = reopened
            .list_save_points_by_project_and_branch(&fx.project_id, &parent)
            .await
            .unwrap();
        assert_eq!(points.len(), 1);
        assert_eq!(points[0].id, checkpoint.save_point_id);
    }
    assert!(
        checkpoints.is_empty(),
        "checkpoint finalized a report after an audit dependency changed: {result:?}"
    );
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert!(
        format!("{result:?}").contains("checkpoint inputs changed"),
        "{result:?}"
    );
    let old = checkpoint_reservations(&fx).await;
    assert_eq!(old.len(), 1);
    assert!(
        reopened
            .list_save_points_by_project_and_branch(&fx.project_id, &parent)
            .await
            .unwrap()
            .is_empty()
    );

    checkpoint_sql(&fx, "DROP TRIGGER move_off_lineage_endpoint;").await;
    let retry = auto_execute_next(&fx).await;
    assert!(
        retry["next_action"]
            .as_str()
            .unwrap()
            .starts_with("await checkpoint review")
    );
    let reopened = reopen_checkpoint_repo(&fx).await;
    let (_, _, _, checkpoints) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert_ne!(checkpoints[0].save_point_id, old[0]);
    let selected = read_selected_checkpoint_report(&root, &checkpoints[0]);
    assert!(
        !selected["consistency"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| {
                issue["message"].as_str().is_some_and(|message| {
                    message.contains("points from an earlier event to a later one")
                })
            })
    );
    let points = reopened
        .list_save_points_by_project_and_branch(&fx.project_id, &parent)
        .await
        .unwrap();
    assert_eq!(points.len(), 1);
    assert_eq!(points[0].id, checkpoints[0].save_point_id);
    let snapshot: serde_json::Value = serde_json::from_slice(
        &std::fs::read(
            fx.data_dir
                .join(points[0].snapshot_file_path.as_ref().unwrap()),
        )
        .unwrap(),
    )
    .unwrap();
    assert!(
        snapshot["tables"]["timeline_event"]
            .as_array()
            .unwrap()
            .iter()
            .all(|event| event["id"] != target)
    );
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn checkpoint_standalone_retry_rechecks_linked_file() {
    use spindle_core::models::{
        CheckConsistencyInput, ConsistencyScopeInput, PushChapterToFileInput,
    };
    use spindle_harness::{
        mcp::{McpHarnessClient, TransportConfig},
        state::{HarnessSeed, HarnessState},
    };

    let fx = checkpoint_ready_fixture().await;
    let repo = fx.svc.repository();
    let (run, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let chapter_id = repo
        .get_chapter_by_number(&fx.project_id, 1, 1)
        .await
        .unwrap()
        .id;
    let pushed = fx
        .svc
        .push_chapter_to_file(PushChapterToFileInput {
            chapter_id,
            target_path: "a5-review-chapter.txt".into(),
        })
        .await
        .unwrap();
    let path = fx._tmp.path().join("standalone-linked-file.json");
    let seed: HarnessSeed = serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id, "book_number": 1,
        "range": {"start_chapter": 1, "end_chapter": 1}, "checkpoint_interval": 1,
        "chapters": [{
            "chapter_number": 1, "synopsis": "The first watch.",
            "scenes": [{
                "scene_order": 1, "location_id": scenes[0].location_id, "content_rating": "general"
            }]
        }]
    }))
    .unwrap();
    let mut state = HarnessState::from_seed(seed, run.active_branch_id.clone());
    state.chapters[0].scenes[0].scene_id = scenes[0].scene_id.clone();
    state.save(&path).unwrap();
    let root = path.parent().unwrap().join(&state.artifacts_dir);
    let listener = crate::internal_listener::spawn_internal_listener(fx.svc.clone())
        .await
        .unwrap();
    let transport = TransportConfig::Http {
        url: format!("http://{}/mcp?profile=full", listener.addr()),
    };
    let client = McpHarnessClient::connect(&transport).await.unwrap();
    let stale = HarnessState::load(&path).unwrap();
    std::fs::write(&path, std::fs::read_to_string(&path).unwrap() + "\n").unwrap();
    let error = execute_standalone_checkpoint(&path, stale, &client)
        .await
        .err()
        .unwrap();
    assert!(
        format!("{error:#}").contains("changed since it was loaded"),
        "{error:#}"
    );
    let first_report_path = std::fs::read_dir(root.join("checkpoints"))
        .unwrap()
        .next()
        .unwrap()
        .unwrap()
        .path();
    let first: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&first_report_path).unwrap()).unwrap();
    let reports_divergence = |report: &serde_json::Value| {
        report["consistency"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| issue["check_type"] == "scene_divergence")
    };
    assert!(!reports_divergence(&first));

    let report_dir = root.join("checkpoints");
    let interrupt_local_state = || {
        let stale = HarnessState::load(&path).unwrap();
        std::fs::write(&path, std::fs::read_to_string(&path).unwrap() + "\n").unwrap();
        stale
    };

    // A retry of the same bytes still selects the existing immutable pair.
    let rejected = execute_standalone_checkpoint(&path, interrupt_local_state(), &client)
        .await
        .err()
        .unwrap();
    assert!(format!("{rejected:#}").contains("changed since it was loaded"));
    assert_eq!(std::fs::read_dir(&report_dir).unwrap().count(), 1);
    assert_eq!(
        serde_json::from_slice::<serde_json::Value>(&std::fs::read(&first_report_path).unwrap())
            .unwrap(),
        first
    );

    // Same-length edits must change the receipt independently of file size.
    let previous_bytes = std::fs::read(&pushed.target_path).unwrap();
    std::fs::write(&pushed.target_path, vec![b'X'; previous_bytes.len()]).unwrap();
    let rejected = execute_standalone_checkpoint(&path, interrupt_local_state(), &client)
        .await
        .err()
        .unwrap();
    assert!(format!("{rejected:#}").contains("changed since it was loaded"));
    let reports: Vec<_> = std::fs::read_dir(&report_dir)
        .unwrap()
        .collect::<std::io::Result<_>>()
        .unwrap();
    assert_eq!(reports.len(), 2);
    let edited_path = reports
        .iter()
        .find(|entry| entry.path() != first_report_path)
        .unwrap()
        .path();
    let edited: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&edited_path).unwrap()).unwrap();
    assert!(
        edited["consistency"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| {
                issue["check_type"] == "scene_divergence" && issue["severity"] == "error"
            }),
        "{edited}"
    );
    assert_ne!(
        edited["save_point"]["save_point_id"],
        first["save_point"]["save_point_id"]
    );

    drop(client);
    drop(listener);
    let reopened = SqliteSpindleService::new(reopen_checkpoint_repo(&fx).await);
    let listener = crate::internal_listener::spawn_internal_listener(reopened)
        .await
        .unwrap();
    let client = McpHarnessClient::connect(&TransportConfig::Http {
        url: format!("http://{}/mcp?profile=full", listener.addr()),
    })
    .await
    .unwrap();

    std::fs::remove_file(&pushed.target_path).unwrap();
    let current = fx
        .svc
        .check_consistency(CheckConsistencyInput {
            project_id: fx.project_id.clone(),
            scope: ConsistencyScopeInput::chapter_range(1, 1, 1, 1),
            checks: vec!["scene_divergence".into()],
            severity_filter: vec![],
            deep_check: Some(false),
            deep_scan_offset: None,
            semantic_mode: None,
            semantic_host_reports: vec![],
            subjects: vec![],
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(current.issues.iter().any(|issue| {
        issue.check_type == "scene_divergence" && issue.message.contains("no longer exists on disk")
    }));
    execute_standalone_checkpoint(&path, HarnessState::load(&path).unwrap(), &client)
        .await
        .unwrap();
    let durable = HarnessState::load(&path).unwrap();
    assert_eq!(durable.checkpoint_history.len(), 1);
    let checkpoint = &durable.checkpoint_history[0];
    let selected = root.join(checkpoint.report_artifact_path.as_ref().unwrap());
    let report: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&selected).unwrap()).unwrap();
    let points = reopen_checkpoint_repo(&fx)
        .await
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert!(
        points
            .iter()
            .any(|point| point.id == checkpoint.save_point_id)
    );
    assert!(
        reports_divergence(&report),
        "checkpoint retry ignored a changed report dependency: first path = {first_report_path:?}, selected = {selected:?}, first ID = {}, selected ID = {}",
        first["save_point"]["save_point_id"],
        report["save_point"]["save_point_id"]
    );
    assert!(
        report["consistency"]["issues"]
            .as_array()
            .unwrap()
            .iter()
            .any(|issue| {
                issue["check_type"] == "scene_divergence"
                    && issue["message"]
                        .as_str()
                        .unwrap()
                        .contains("no longer exists on disk")
            })
    );
    assert_eq!(points.len(), 3);
    assert_eq!(std::fs::read_dir(&report_dir).unwrap().count(), 3);
    assert_ne!(
        checkpoint.save_point_id,
        first["save_point"]["save_point_id"]
    );
    assert_ne!(
        checkpoint.save_point_id,
        edited["save_point"]["save_point_id"]
    );
    drop(client);
    drop(listener);
    auto_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_an_existing_scene_requests_a_replacement() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "The old watch ended at dawn.").await;
    let args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,
        "chapter_number":1,"scene_order":1,"target_phase":"redraft"});
    let result = fx
        .router
        .call_tool("authoring_resolve_block", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let after = status(&fx).await;
    shutdown(fx).await;
    assert_eq!(
        after["chapters"][0]["scenes"][0]["phase"], "pending",
        "Redraft was undone by reconciliation. Next action {:?}",
        after["next_action"]
    );
    assert!(
        after["next_action"]
            .as_str()
            .unwrap()
            .starts_with("draft book scene")
    );
}

async fn request_scene_redraft(router: &crate::tools::ToolRouter, project_id: &str, run_id: &str) {
    let args = serde_json::json!({"project_id":project_id,"run_id":run_id,
        "chapter_number":1,"scene_order":1,"target_phase":"redraft"});
    let result = router
        .call_tool("authoring_resolve_block", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
}

fn host_replacement_input(
    fx: &MiningRunFixture,
    offer: &serde_json::Value,
) -> spindle_core::models::AuthoringSaveSceneDraftInput {
    let mut input = host_run_target_save(fx);
    input.handoff_id = Some(
        offer["handoff_id"]
            .as_str()
            .expect("replacement handoff ID")
            .to_owned(),
    );
    input
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_host_requires_new_handoff_and_preserves_prior_revision_on_failure() {
    let mut fx = mining_run_fixture("", Some("disabled")).await;
    let old = "The old watch ended at dawn.";
    host_draft_and_save_scene_1(&fx, old).await;
    let original = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let original_bytes = std::fs::read(&original).unwrap();
    let (_, _, scenes, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let scene = scenes[0].scene_id.as_deref().unwrap();
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;

    let reopened = reopen_host_run_target_fixture(&fx).await;
    fx.router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(reopened.clone()),
        Some("workflow-authoring".to_owned()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let input = host_run_target_save(&fx);
    let err = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input.clone(), || async {})
        .await
        .expect_err("a host save must require a fresh replacement handoff");
    assert!(
        format!("{err:#}").contains("authoring_execute_next"),
        "{err:#}"
    );
    assert_eq!(reopened.get_scene(scene).await.unwrap().full_text, old);
    assert!(
        reopened
            .list_scene_versions(scene)
            .await
            .unwrap()
            .is_empty()
    );

    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{handoff:?}"
    );
    let input = host_replacement_input(&fx, &handoff);
    reopened
        .pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER reject_redraft_host BEFORE UPDATE OF full_text ON scene
         BEGIN SELECT RAISE(ABORT, 'reject redraft host'); END;",
            )
        })
        .await
        .unwrap();
    let err = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input.clone(), || async {})
        .await
        .expect_err("injected host write must fail");
    assert!(
        format!("{err:#}").contains("reject redraft host"),
        "{err:#}"
    );
    reopened
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER reject_redraft_host"))
        .await
        .unwrap();
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert_eq!(reopened.get_scene(scene).await.unwrap().full_text, old);
    assert_eq!(std::fs::read(&original).unwrap(), original_bytes);

    let save = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input.clone(), || async {})
        .await
        .unwrap();
    assert_eq!(save.scene_id, scene);
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved[0].phase, "draft_saved");
    assert_ne!(saved[0].scene_artifact_path, scenes[0].scene_artifact_path);
    assert_eq!(
        reopened.get_scene(scene).await.unwrap().full_text,
        input.full_text
    );
    let versions = reopened.list_scene_versions(scene).await.unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].full_text, old);
    assert_eq!(std::fs::read(original).unwrap(), original_bytes);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_agent_stale_retry_preserves_intervening_human_edit() {
    let fx = draft_parse_fixture("Mara looks across the courtyard.").await;
    let repo = fx._svc.repository();
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode":"agent"});
    let initial = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(initial.is_error, Some(false), "{initial:?}");
    let (_, _, before, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene = before[0].scene_id.as_deref().unwrap();
    let old = repo.get_scene(scene).await.unwrap();
    let original = selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await;
    let original_bytes = std::fs::read(&original).unwrap();
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 1);
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;

    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER reject_redraft_agent BEFORE UPDATE OF full_text ON scene
         BEGIN SELECT RAISE(ABORT, 'reject redraft agent'); END;",
            )
        })
        .await
        .unwrap();
    let failed = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{failed:?}").contains("reject redraft agent"),
        "{failed:?}"
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 2);
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER reject_redraft_agent"))
        .await
        .unwrap();
    let reopened = reopen_authoring_repository(&fx).await;
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    let staged = selected_scene_artifact(&fx._svc, &fx.run_id, 1, 1).await;
    assert_ne!(staged, original);
    let staged_bytes = std::fs::read(&staged).unwrap();
    assert_eq!(
        reopened.get_scene(scene).await.unwrap().full_text,
        old.full_text
    );

    let edit = "Mara's human editor closed the gate.";
    fx._svc
        .save_scene_draft(spindle_core::models::SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: edit.to_owned(),
            summary: old.summary.clone(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let retry = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert!(
        format!("{retry:?}").contains("changed")
            && format!("{retry:?}").contains("authoring_resolve_block"),
        "{retry:?}"
    );
    assert_eq!(count_draft_dispatches(&fx.dispatch_log), 2);
    assert_eq!(reopened.get_scene(scene).await.unwrap().full_text, edit);
    let versions = reopened.list_scene_versions(scene).await.unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].full_text, old.full_text);
    assert_eq!(std::fs::read(original).unwrap(), original_bytes);
    assert_eq!(std::fs::read(staged).unwrap(), staged_bytes);
    fx.ct.cancel();
    fx.server_handle.await.unwrap();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_agent_cannot_publish_an_unsaved_host_replacement_package() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "The old watch ended at dawn.").await;
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let repo = fx.svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER reject_staged_host BEFORE UPDATE OF full_text ON scene
         BEGIN SELECT RAISE(ABORT, 'reject staged host replacement'); END;",
            )
        })
        .await
        .unwrap();
    let input = host_replacement_input(&fx, &handoff);
    let err = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input.clone(), || async {})
        .await
        .expect_err("injected host write must fail");
    assert!(
        format!("{err:#}").contains("reject staged host replacement"),
        "{err:#}"
    );
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER reject_staged_host"))
        .await
        .unwrap();
    let staged = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let staged_bytes = std::fs::read(&staged).unwrap();
    let dispatches = repo.model_router().install_dispatch_recorder().unwrap();
    let args =
        serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id, "mode":"agent"});
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    assert_eq!(count_draft_dispatches(&dispatches), 1, "{result:?}");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved[0].phase, "draft_saved");
    assert_eq!(saved[0].replacement_for_revision, None);
    let scene = reopened
        .get_scene(saved[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    assert_ne!(scene.full_text, input.full_text);
    assert_eq!(std::fs::read(staged).unwrap(), staged_bytes);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_recovers_interrupted_host_publication_and_preserves_review_history() {
    let mut fx = mining_run_fixture("", Some("disabled")).await;
    let old = "The old watch ended at dawn.";
    host_draft_and_save_scene_1(&fx, old).await;
    for action in [
        "commit scene changes",
        "annotate beats",
        "save summary",
        "run checkpoint",
    ] {
        let result = execute_next(&fx).await;
        assert!(
            result["executed_action"].as_str().unwrap().contains(action),
            "{result:?}"
        );
    }
    let repo = fx.svc.repository();
    let (run, chapters, old_rows, checkpoints) =
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = old_rows[0].scene_id.as_deref().unwrap();
    let root = stored_run_artifacts_root(repo.data_dir(), &run.artifacts_dir);
    let original = root.join(old_rows[0].scene_artifact_path.as_deref().unwrap());
    let summary = root.join(chapters[0].summary_artifact_path.as_deref().unwrap());
    let report = root.join(checkpoints[0].report_artifact_path.as_deref().unwrap());
    let originals = [&original, &summary, &report].map(|path| std::fs::read(path).unwrap());
    let receipt_count = |repo: &Repository| {
        let run_id = fx.run_id.clone();
        let pool = repo.pool().clone();
        async move {
            pool.read(move |conn| conn.query_row(
                "SELECT count(*) FROM authoring_continuity_receipt WHERE run_id = ?1 AND finalized = 1",
                [run_id], |row| row.get::<_, usize>(0)
            )).await.unwrap()
        }
    };
    assert_eq!(receipt_count(repo).await, 1);
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let (_, chapters, rows, active_checkpoints) =
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(rows[0].replacement_for_revision.is_some());
    assert!(!chapters[0].summary_saved && chapters[0].summary_artifact_path.is_none());
    assert!(active_checkpoints.is_empty());
    assert!(
        repo.get_chapter_summary(&fx.project_id, &run.active_branch_id, 1, 1)
            .await
            .unwrap()
            .is_some()
    );
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let input = host_replacement_input(&fx, &handoff);
    let (wrote, written) = tokio::sync::oneshot::channel();
    let interrupted = fx.router.handle_authoring_save_scene_draft_with_seams(
        input.clone(),
        || async {},
        || async {
            wrote.send(()).unwrap();
            std::future::pending::<()>().await;
        },
    );
    tokio::select! {
        result = interrupted => panic!("interrupted replacement returned: {result:?}"),
        signal = written => signal.unwrap(),
    }

    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert_eq!(
        pending[0].replacement_for_revision,
        rows[0].replacement_for_revision
    );
    assert_eq!(
        reopened.get_scene(scene_id).await.unwrap().full_text,
        input.full_text
    );
    assert!(
        reopened
            .get_chapter_summary(&fx.project_id, &run.active_branch_id, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    fx.router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(reopened.clone()),
        Some("workflow-authoring".to_owned()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let recovered = execute_next(&fx).await;
    assert!(
        recovered["message"]
            .as_str()
            .unwrap()
            .contains("Recovered saved draft"),
        "{recovered:?}"
    );
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved[0].phase, "draft_saved");
    assert_eq!(saved[0].replacement_for_revision, None);
    assert_eq!(
        reopened.list_scene_versions(scene_id).await.unwrap()[0].full_text,
        old
    );
    assert_eq!(receipt_count(&reopened).await, 1);
    assert_eq!(
        [&original, &summary, &report].map(|path| std::fs::read(path).unwrap()),
        originals
    );
    let points = reopened
        .list_save_points_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert!(
        points
            .iter()
            .any(|point| point.id == checkpoints[0].save_point_id)
    );
    let committed = execute_next(&fx).await;
    assert!(
        committed["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{committed:?}"
    );
    assert_eq!(receipt_count(&reopened).await, 2);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_host_writer_checks_source_again_after_preflight() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let old = "The old watch ended at dawn.";
    host_draft_and_save_scene_1(&fx, old).await;
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let repo = fx.svc.repository();
    let (_, _, before, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();

    let edit = "The editor sent the watch to the bridge.";
    let editor = fx.svc.clone();
    let project_id = fx.project_id.clone();
    let error = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(
            host_replacement_input(&fx, &handoff),
            || async move {
                // The editor request runs outside the host operation's task-local
                // run scope and commits before the host reaches its writer.
                tokio::spawn(async move {
                    editor
                        .save_scene_draft(spindle_core::models::SaveSceneDraftInput {
                            project_id,
                            book_number: 1,
                            chapter_number: 1,
                            scene_order: 1,
                            full_text: edit.to_owned(),
                            summary: "New watch".to_owned(),
                            content_rating: ContentRating::General,
                            ..Default::default()
                        })
                        .await
                        .unwrap();
                })
                .await
                .unwrap();
            },
        )
        .await
        .expect_err("the accepted human edit must win over the stale host operation");
    assert!(
        format!("{error:#}").contains("replacement source changed"),
        "{error:#}"
    );
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert_eq!(
        pending[0].replacement_for_revision,
        before[0].replacement_for_revision
    );
    let scene_id = pending[0].scene_id.as_deref().unwrap();
    assert_eq!(reopened.get_scene(scene_id).await.unwrap().full_text, edit);
    let history = reopened.list_scene_versions(scene_id).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].full_text, old);
    let blocked = execute_next(&fx).await;
    assert_eq!(blocked["status"], "blocked");
    assert!(
        blocked["message"]
            .as_str()
            .unwrap()
            .contains("replacement source changed")
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_run_linked_commit_cannot_skip_the_replacement_handoff() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let old = "The old watch ended at dawn.";
    host_draft_and_save_scene_1(&fx, old).await;
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let before = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let scene_id = before.2[0].scene_id.as_deref().unwrap();
    let input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": "A stale commit sent the watch home.", "summary": "Changed watch",
        "content_rating": "general", "expected_phase": "pending",
    });
    let result = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert!(
        format!("{result:?}").contains("authoring_execute_next"),
        "{result:?}"
    );
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert_eq!(
        pending[0].replacement_for_revision,
        before.2[0].replacement_for_revision
    );
    assert_eq!(reopened.get_scene(scene_id).await.unwrap().full_text, old);
    assert!(
        reopened
            .list_scene_versions(scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_old_commit_receipt_cannot_advance_the_replacement() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara arrived for the old watch.").await;
    let repo = fx.svc.repository();
    let (_, _, initial, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = initial[0].scene_id.as_deref().unwrap();
    let commit = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": "The old watch ended at dawn.", "summary": "Old watch",
        "content_rating": "general", "idempotency_key": "old-watch",
    });
    let first = fx
        .router
        .call_tool("commit_scene", commit.as_object())
        .await
        .unwrap();
    assert_eq!(first.is_error, Some(false), "{first:?}");
    let receipt = first.structured_content.unwrap();
    assert_eq!(receipt["blocking_count"], 0);
    assert_eq!(receipt["version_number"], 2);
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let mut input = host_replacement_input(&fx, &handoff);
    input.full_text = "The next watch took up its lantern.".to_owned();
    let replacement = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input, || async {})
        .await
        .unwrap();
    assert_eq!(replacement.status, "updated");
    let (_, _, replaced, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(replaced[0].phase, "draft_saved");

    let replay = fx
        .router
        .call_tool("commit_scene", commit.as_object())
        .await
        .unwrap();
    assert_eq!(replay.is_error, Some(false), "{replay:?}");
    let replay = replay.structured_content.unwrap();
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(replay["operation_id"], receipt["operation_id"]);
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved[0].phase, "draft_saved");
    assert_eq!(
        reopened.get_scene(scene_id).await.unwrap().full_text,
        "The next watch took up its lantern."
    );
    assert_eq!(
        reopened.list_scene_versions(scene_id).await.unwrap().len(),
        2
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_source_revision_does_not_repeat_after_remove_and_restore() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let old = "The same prose returned from a save point.";
    let saved = fx
        .svc
        .save_scene_draft(spindle_core::models::SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: old.to_owned(),
            summary: "Old watch".to_owned(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let point = fx
        .svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "Before removal".into(),
            description: None,
        })
        .await
        .unwrap();
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let repo = fx.svc.repository();
    let (_, _, pending, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(pending[0].replacement_for_revision.is_some());
    repo.delete_scene(&saved.scene_id).await.unwrap();
    let restored = fx
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert_eq!(
        reopened.get_scene(&saved.scene_id).await.unwrap().full_text,
        old
    );
    let blocked = execute_next(&fx).await;
    assert_eq!(blocked["status"], "blocked", "{blocked:?}");
    assert!(
        blocked["message"]
            .as_str()
            .unwrap()
            .contains("replacement source changed"),
        "{blocked:?}"
    );
    let (_, _, still_pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        still_pending[0].replacement_for_revision,
        pending[0].replacement_for_revision
    );
    assert_eq!(still_pending[0].scene_artifact_path, None);
    assert!(
        reopened
            .list_scene_versions(&saved.scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    shutdown(fx).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn redraft_review_receipt_cannot_advance_after_save_point_reuses_version() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Mara arrived for the old watch.").await;
    let repo = fx.svc.repository();
    let (_, _, initial, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = initial[0].scene_id.as_deref().unwrap();
    let point = fx
        .svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "Before old composite commit".into(),
            description: None,
        })
        .await
        .unwrap();
    let commit = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": "The old watch ended at dawn.", "summary": "Old watch",
        "content_rating": "general", "idempotency_key": "old-watch",
    });
    let first = fx
        .router
        .call_tool("commit_scene", commit.as_object())
        .await
        .unwrap();
    assert_eq!(first.is_error, Some(false), "{first:?}");
    let receipt = first.structured_content.unwrap();
    assert_eq!(receipt["blocking_count"], 0);
    assert_eq!(receipt["version_number"], 2);
    let restored = fx
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        "Mara arrived for the old watch."
    );
    assert_eq!(repo.next_scene_version_number(scene_id).await.unwrap(), 1);
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let mut input = host_replacement_input(&fx, &handoff);
    input.full_text = "The next watch took up its lantern.".to_owned();
    let replacement = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input, || async {})
        .await
        .unwrap();
    assert_eq!(replacement.status, "updated");
    let (_, _, replaced, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(replaced[0].phase, "draft_saved");

    assert_eq!(repo.next_scene_version_number(scene_id).await.unwrap(), 2);
    let replay = fx
        .router
        .call_tool("commit_scene", commit.as_object())
        .await
        .unwrap();
    assert_eq!(replay.is_error, Some(false), "{replay:?}");
    let replay = replay.structured_content.unwrap();
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(replay["operation_id"], receipt["operation_id"]);
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        reopened.get_scene(scene_id).await.unwrap().full_text,
        "The next watch took up its lantern."
    );
    assert_eq!(
        reopened.list_scene_versions(scene_id).await.unwrap().len(),
        1
    );
    assert_eq!(
        saved[0].phase, "draft_saved",
        "a historical receipt advanced a different manuscript write with the same version number"
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn same_prose_commit_receipt_only_advances_its_own_write() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let text = "The old watch ended at dawn.";
    host_draft_and_save_scene_1(&fx, text).await;
    let repo = fx.svc.repository();
    let (_, _, initial, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = initial[0].scene_id.as_deref().unwrap();
    let old = serde_json::json!({
        "project_id":fx.project_id, "run_id":fx.run_id, "scene_id":scene_id,
        "full_text":text, "summary":"s", "tone":"grim", "content_rating":"general",
        "idempotency_key":"same-prose-old",
    });
    let first = fx
        .svc
        .commit_scene(serde_json::from_value(old.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(first.blocking_count, 0);
    assert_eq!(first.version_number, 1);
    let mut newer = old.clone();
    newer.as_object_mut().unwrap().remove("idempotency_key");
    let second = fx
        .svc
        .commit_scene(serde_json::from_value(newer).unwrap())
        .await
        .unwrap();
    assert_eq!(second.blocking_count, 0);
    assert!(!second.idempotent_replay);
    assert_eq!(second.version_number, first.version_number);
    assert_ne!(first.operation_id, second.operation_id);

    let result = fx
        .router
        .call_tool("commit_scene", old.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let replay = result.structured_content.unwrap();
    assert_eq!(replay["operation_id"], first.operation_id);
    assert_eq!(replay["idempotent_replay"], true);
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(reopened.get_scene(scene_id).await.unwrap().full_text, text);
    assert!(
        reopened
            .list_scene_versions(scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(pending[0].phase, "draft_saved");
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn fresh_unkeyed_commit_cannot_advance_after_an_intervening_manuscript_write() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let old = "Mara waited for the old watch.";
    let text = "The watch raised its lantern.";
    host_draft_and_save_scene_1(&fx, old).await;
    let repo = fx.svc.repository();
    let (_, _, initial, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = initial[0].scene_id.as_deref().unwrap();
    // Composite activity is logged after the scene transaction and before the
    // run handoff. Publish another write to the same prose in that interval.
    repo.pool().write(|conn| conn.execute_batch(
        "CREATE TRIGGER relink_scene_before_run_publication AFTER INSERT ON session_activity
         WHEN NEW.kind = 'scene_committed'
         BEGIN
           UPDATE scene SET full_text = full_text, updated_at = updated_at + 1 WHERE id = NEW.subject_id;
         END;",
    )).await.unwrap();
    let input = serde_json::json!({
        "project_id":fx.project_id, "run_id":fx.run_id, "scene_id":scene_id,
        "full_text":text, "summary":"New watch", "content_rating":"general",
    });
    let result = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let output = result.structured_content.unwrap();
    assert_eq!(output["version_number"], 2);
    assert_eq!(output["idempotent_replay"], false);
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let scene = reopened.get_scene(scene_id).await.unwrap();
    assert_eq!(scene.full_text, text);
    let history = reopened.list_scene_versions(scene_id).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].full_text, old);
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "draft_saved");
    repo.pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER relink_scene_before_run_publication"))
        .await
        .unwrap();
    let current = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(current.is_error, Some(false), "{current:?}");
    let current = current.structured_content.unwrap();
    assert_eq!(current["version_number"], 2);
    assert_ne!(current["operation_id"], output["operation_id"]);
    let (_, _, advanced, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(advanced[0].phase, "beats_annotated");
    assert_eq!(
        reopened.list_scene_versions(scene_id).await.unwrap().len(),
        1
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_run_commit_receipt_is_readable_without_attaching_to_unproven_prose() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let text = "Mara raised the lantern on her watch.";
    let input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "full_text": text, "summary": "Old watch",
        "content_rating": "general", "idempotency_key": "legacy-composite",
    });
    let receipt = fx
        .svc
        .commit_scene(serde_json::from_value(input.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(receipt.blocking_count, 0);
    assert_eq!(receipt.version_number, 1);
    let repo = fx.svc.repository();
    let scene_id = receipt.scene_id.clone();
    // A pre-stamp receipt can have a current version number and an intact
    // payload without establishing which live write actually produced them.
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "DELETE FROM authoring_scene_revision WHERE scene_id = ?1",
                [&scene_id],
            )
        })
        .await
        .unwrap();
    let result = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let replay = result.structured_content.unwrap();
    assert_eq!(replay["operation_id"], receipt.operation_id);
    assert_eq!(replay["idempotent_replay"], true);
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert_eq!(pending[0].scene_id, None);
    assert_eq!(
        reopened
            .get_scene(&receipt.scene_id)
            .await
            .unwrap()
            .full_text,
        text
    );
    assert!(
        reopened
            .list_scene_versions(&receipt.scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        reopened
            .find_scene_commit_receipt("legacy-composite")
            .await
            .unwrap()
            .is_some()
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_same_prose_commit_receipt_cannot_advance_after_restore_rewinds_beats() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let text = "The restored watch waited under a dim lantern.";
    host_draft_and_save_scene_1(&fx, text).await;
    let repo = fx.svc.repository();
    let (run, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    let point = fx
        .svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "Before same-prose commit annotates a beat".into(),
            description: None,
        })
        .await
        .unwrap();
    let input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": text, "summary": "s", "tone": "grim", "content_rating": "general",
        "beat_annotations": [{"beat_type": "decision", "summary": "Continue the watch."}],
        "idempotency_key": "rewound-same-prose-beat",
    });
    // Call the service directly to commit the manuscript and beat before the
    // MCP phase handoff, as if publication had been interrupted.
    let commit = fx
        .svc
        .commit_scene(serde_json::from_value(input.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(commit.blocking_count, 0);
    assert_eq!(commit.version_number, 1);
    assert_eq!(commit.beat_count, 1);
    assert_eq!(
        repo.list_scene_beat_annotations_by_project_and_branch(
            &fx.project_id,
            &run.active_branch_id,
        )
        .await
        .unwrap()
        .len(),
        1
    );
    assert_eq!(
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap().2[0].phase,
        "draft_saved"
    );

    let restore = fx
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restore.status, "restored");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let scene = reopened.get_scene(scene_id).await.unwrap();
    assert_eq!(scene.full_text, text);
    assert_eq!(scene.summary, "s");
    assert_eq!(scene.tone.as_deref(), Some("grim"));
    assert!(
        reopened
            .list_scene_versions(scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert!(
        reopened
            .list_scene_beat_annotations_by_project_and_branch(
                &fx.project_id,
                &run.active_branch_id,
            )
            .await
            .unwrap()
            .is_empty()
    );
    let result = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let receipt = result.structured_content.unwrap();
    assert_eq!(receipt["idempotent_replay"], true);
    assert_eq!(receipt["operation_id"], commit.operation_id);
    assert!(
        reopened
            .list_scene_beat_annotations_by_project_and_branch(
                &fx.project_id,
                &run.active_branch_id,
            )
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        reopened
            .get_authoring_run(&fx.run_id)
            .await
            .unwrap()
            .unwrap()
            .2[0]
            .phase,
        "draft_saved",
        "the rewound composite commit must not advance after its beat was removed"
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_interrupted_host_replacement_recovers_run_scene_metadata() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "The old watch waited.").await;
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let mut input = host_replacement_input(&fx, &handoff);
    input.full_text = "The new watch laughed at the stars.".to_owned();
    input.tone = Some("playful".to_owned());
    input.source_path = Some("working/chapter-one-new-watch.md".to_owned());
    let (wrote, written) = tokio::sync::oneshot::channel();
    let interrupted = fx.router.handle_authoring_save_scene_draft_with_seams(
        input.clone(),
        || async {},
        || async {
            wrote.send(()).unwrap();
            std::future::pending::<()>().await;
        },
    );
    tokio::select! {
        result = interrupted => panic!("interrupted replacement returned: {result:?}"),
        signal = written => signal.unwrap(),
    }
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(reopened.clone()),
        Some("workflow-authoring".to_owned()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let args = serde_json::json!({"run_id": fx.run_id, "project_id": fx.project_id});
    reopened.pool().write(|conn| {
        conn.execute_batch(
            "CREATE TRIGGER interrupt_metadata_publish BEFORE INSERT ON authoring_run_scene
             WHEN NEW.phase = 'draft_saved' BEGIN SELECT RAISE(ABORT, 'interrupt metadata publication'); END;"
        )
    }).await.unwrap();
    let failed = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(failed.is_error, Some(true), "{failed:?}");
    assert!(
        format!("{failed:?}").contains("interrupt metadata publication"),
        "{failed:?}"
    );
    let (_, _, pending, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(pending[0].phase, "pending");
    assert!(pending[0].replacement_for_revision.is_some());
    assert_eq!(pending[0].tone.as_deref(), Some("grim"));
    assert_eq!(pending[0].source_path, None);
    reopened
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER interrupt_metadata_publish"))
        .await
        .unwrap();

    let recovered = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(recovered.is_error, Some(false), "{recovered:?}");
    assert!(
        recovered.structured_content.unwrap()["message"]
            .as_str()
            .unwrap()
            .contains("Recovered saved draft")
    );
    let (_, _, rows, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let row = &rows[0];
    assert_eq!(row.phase, "draft_saved");
    assert_eq!(row.replacement_for_revision, None);
    let manuscript = reopened
        .get_scene(row.scene_id.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(manuscript.full_text, input.full_text);
    assert_eq!(manuscript.tone, input.tone);
    assert_eq!(
        (&row.tone, &row.source_path),
        (&input.tone, &input.source_path)
    );
    let continued = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(continued.is_error, Some(false), "{continued:?}");
    assert!(
        continued.structured_content.unwrap()["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes")
    );
    let (_, _, advanced, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        (&advanced[0].tone, &advanced[0].source_path),
        (&input.tone, &input.source_path)
    );
    assert_eq!(
        reopened
            .list_scene_versions(&manuscript.id)
            .await
            .unwrap()
            .len(),
        1
    );

    // An uninterrupted replacement uses the same artifact metadata mapping,
    // including when the host explicitly omits both optional fields.
    request_scene_redraft(&router, &fx.project_id, &fx.run_id).await;
    let handoff = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(handoff.is_error, Some(false), "{handoff:?}");
    let handoff = handoff.structured_content.unwrap();
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    let mut cleared = host_replacement_input(&fx, &handoff);
    cleared.tone = None;
    cleared.source_path = None;
    cleared.full_text = "The next watch listened for the bell.".to_owned();
    let saved = router
        .handle_authoring_save_scene_draft_with_seam(cleared, || async {})
        .await
        .unwrap();
    assert_eq!(saved.scene_id, manuscript.id);
    let (_, _, current, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current[0].phase, "draft_saved");
    assert_eq!((&current[0].tone, &current[0].source_path), (&None, &None));
    assert_eq!(reopened.get_scene(&manuscript.id).await.unwrap().tone, None);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restoring_same_prose_preserves_the_existing_draft_stamp() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let text = "The watch kept its lantern burning.";
    host_draft_and_save_scene_1(&fx, text).await;
    let repo = fx.svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    let original_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let original_bytes = std::fs::read(&original_path).unwrap();
    let original: spindle_harness::artifacts::SceneGenerationArtifact =
        serde_json::from_slice(&original_bytes).unwrap();
    let point = fx
        .svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "Before continuity-only commit".into(),
            description: None,
        })
        .await
        .unwrap();
    let input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": text, "summary": "s", "tone": "grim", "content_rating": "general",
        "beat_annotations": [{"beat_type": "decision", "summary": "Keep the lantern lit."}],
        "idempotency_key": "restore-preserves-draft-stamp",
    });
    let committed = fx
        .svc
        .commit_scene(serde_json::from_value(input).unwrap())
        .await
        .unwrap();
    assert_eq!(committed.blocking_count, 0);
    assert_eq!(committed.version_number, 1);
    let restored = fx
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    reopened
        .verify_authoring_manuscript_revision(
            &fx.run_id,
            scene_id,
            original.manuscript_revision.as_deref(),
        )
        .await
        .expect("rewinding a composite handoff must preserve the unchanged draft's write stamp");
    let step = execute_next(&fx).await;
    assert!(
        step["executed_action"]
            .as_str()
            .unwrap()
            .contains("commit scene changes"),
        "{step:?}"
    );
    assert_eq!(reopened.get_scene(scene_id).await.unwrap().full_text, text);
    assert!(
        reopened
            .list_scene_versions(scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(std::fs::read(original_path).unwrap(), original_bytes);
    shutdown(fx).await;
}
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_round_two_exact_restore_leaves_live_receipt_recoverable() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let text = "The restored watch waited under a dim lantern.";
    host_draft_and_save_scene_1(&fx, text).await;
    let repo = fx.svc.repository();
    let (run, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    let input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": text, "summary": "s", "tone": "grim", "content_rating": "general",
        "beat_annotations": [{"beat_type": "decision", "summary": "Continue the watch."}],
        "idempotency_key": "unchanged-same-prose-beat",
    });
    // Call the service directly to commit the manuscript and beat before the
    // MCP phase handoff, as if publication had been interrupted.
    let commit = fx
        .svc
        .commit_scene(serde_json::from_value(input.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(commit.blocking_count, 0);
    assert_eq!(commit.version_number, 1);
    assert_eq!(commit.beat_count, 1);
    assert_eq!(
        repo.list_scene_beat_annotations_by_project_and_branch(
            &fx.project_id,
            &run.active_branch_id,
        )
        .await
        .unwrap()
        .len(),
        1
    );
    assert_eq!(
        repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap().2[0].phase,
        "draft_saved"
    );

    let point = fx
        .svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "After composite commit completes".into(),
            description: None,
        })
        .await
        .unwrap();
    let restore = fx
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restore.status, "restored");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let scene = reopened.get_scene(scene_id).await.unwrap();
    assert_eq!(scene.full_text, text);
    assert_eq!(scene.summary, "s");
    assert_eq!(scene.tone.as_deref(), Some("grim"));
    assert!(
        reopened
            .list_scene_versions(scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        reopened
            .list_scene_beat_annotations_by_project_and_branch(
                &fx.project_id,
                &run.active_branch_id,
            )
            .await
            .unwrap()
            .len(),
        1
    );
    let result = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let receipt = result.structured_content.unwrap();
    assert_eq!(receipt["idempotent_replay"], true);
    assert_eq!(receipt["operation_id"], commit.operation_id);
    assert_eq!(
        reopened
            .list_scene_beat_annotations_by_project_and_branch(
                &fx.project_id,
                &run.active_branch_id,
            )
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        reopened
            .get_authoring_run(&fx.run_id)
            .await
            .unwrap()
            .unwrap()
            .2[0]
            .phase,
        "beats_annotated",
        "a receipt whose composite effects survived should recover the interrupted handoff"
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restoring_another_scenes_beat_leaves_the_live_receipt_recoverable() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let text = "Mara tended the lantern on her watch.";
    host_draft_and_save_scene_1(&fx, text).await;
    let repo = fx.svc.repository();
    let (run, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    let next_text = "The next watch took its place.";
    let other = fx
        .svc
        .save_scene_draft(spindle_core::models::SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: next_text.to_owned(),
            summary: "Next watch".to_owned(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": text, "summary": "s", "tone": "grim", "content_rating": "general",
        "beat_annotations": [{"beat_type": "decision", "summary": "Tend the lantern."}],
        "idempotency_key": "watch-before-unrelated-rewind",
    });
    let commit = fx
        .svc
        .commit_scene(serde_json::from_value(input.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(commit.blocking_count, 0);
    assert_eq!(commit.beat_count, 1);
    let point = fx
        .svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "Before the other scene's annotation".into(),
            description: None,
        })
        .await
        .unwrap();
    let second_payload = serde_json::json!({
        "project_id": fx.project_id, "scene_id": other.scene_id, "full_text": next_text,
        "summary": "Next watch", "content_rating": "general",
        "beat_annotations": [{"beat_type":"decision", "summary":"Start a new watch."}],
    });
    let second = fx
        .svc
        .commit_scene(serde_json::from_value(second_payload).unwrap())
        .await
        .unwrap();
    assert_eq!(second.blocking_count, 0);
    assert_eq!(second.beat_count, 1);
    assert_eq!(
        repo.list_scene_beat_annotations_by_project_and_branch(
            &fx.project_id,
            &run.active_branch_id
        )
        .await
        .unwrap()
        .len(),
        2
    );
    let restored = fx
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let remaining = reopened
        .list_scene_beat_annotations_by_project_and_branch(&fx.project_id, &run.active_branch_id)
        .await
        .unwrap();
    assert_eq!(remaining.len(), 1);
    assert_eq!(remaining[0].scene_id, scene_id);
    assert_eq!(
        reopened.get_scene(&other.scene_id).await.unwrap().full_text,
        next_text
    );
    let result = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let replay = result.structured_content.unwrap();
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(replay["operation_id"], commit.operation_id);
    let (_, _, advanced, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(advanced[0].phase, "beats_annotated");
    assert_eq!(
        reopened
            .list_scene_beat_annotations_by_project_and_branch(
                &fx.project_id,
                &run.active_branch_id
            )
            .await
            .unwrap()
            .len(),
        1
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn restoring_away_shared_continuity_invalidates_the_live_handoff() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let text = "Mara tended the amber lantern on her watch.";
    host_draft_and_save_scene_1(&fx, text).await;
    let repo = fx.svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    let point = fx
        .svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: fx.project_id.clone(),
            name: "Before the lantern continuity".into(),
            description: None,
        })
        .await
        .unwrap();
    let input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "scene_id": scene_id,
        "full_text": text, "summary": "s", "tone": "grim", "content_rating": "general",
        "continuity": {
            "canonical_facts": [{"subject_table": "project", "predicate": "lantern_color",
                "value_text": "amber", "value_kind": "string"}]
        },
        "idempotency_key": "lantern-continuity-before-rewind",
    });
    let commit = fx
        .svc
        .commit_scene(serde_json::from_value(input.clone()).unwrap())
        .await
        .unwrap();
    assert_eq!(commit.blocking_count, 0);
    assert_eq!(commit.beat_count, 0);
    assert_eq!(commit.applied.canonical_fact_ids.len(), 1);
    let fact_id = &commit.applied.canonical_fact_ids[0];
    assert_eq!(
        repo.get_canonical_fact(fact_id).await.unwrap().predicate,
        "lantern_color"
    );
    let restored = fx
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: fx.project_id.clone(),
            save_point_id: point.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let reopened = reopen_host_run_target_fixture(&fx).await;
    assert_eq!(reopened.get_scene(scene_id).await.unwrap().full_text, text);
    assert!(reopened.get_canonical_fact(fact_id).await.is_err());
    let result = fx
        .router
        .call_tool("commit_scene", input.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let replay = result.structured_content.unwrap();
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(replay["operation_id"], commit.operation_id);
    let (_, _, saved, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(saved[0].phase, "draft_saved");
    assert!(reopened.get_canonical_fact(fact_id).await.is_err());
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn summary_adoption_preserves_the_author_review_and_row_identity() {
    let fx = mining_run_fixture("", None).await;
    host_draft_and_save_scene_1(&fx, "Mara stands the first watch at the gate.").await;
    for expected in ["commit scene changes", "annotate beats"] {
        let step = execute_next(&fx).await;
        assert!(
            step["executed_action"].as_str().unwrap().contains(expected),
            "{step:?}"
        );
    }
    let branch = fx
        .svc
        .repository()
        .get_active_branch(&fx.project_id)
        .await
        .unwrap();
    let arc_id = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1J";
    let save_args = serde_json::json!({
        "project_id": fx.project_id, "book_number": 1, "chapter_number": 1,
        "summary": "The old summary.", "arc_advances":[arc_id,"earlier note"]
    });
    let saved = fx
        .router
        .call_tool("save_summary", save_args.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    let step = execute_next(&fx).await;
    let row = fx
        .svc
        .repository()
        .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(
        row.arc_advances.iter().any(|v| v == arc_id),
        "{step:?} {row:?}"
    );
    assert!(
        step["executed_action"]
            .as_str()
            .unwrap()
            .contains("run checkpoint"),
        "{step:?}"
    );
    assert_eq!(row.summary, "The old summary.");
    assert_eq!(row.arc_advances, [arc_id, "earlier note"]);
    assert_eq!(
        saved.structured_content.unwrap()["chapter_summary_id"],
        row.id
    );
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn summary_invalidation_reports_the_actual_displaced_row_and_spares_a_newer_review() {
    let fx = mining_run_fixture("", None).await;
    host_draft_and_save_scene_1(&fx, "First-pass prose at the gate.").await;
    for _ in 0..6 {
        if execute_next(&fx).await["executed_action"]
            .as_str()
            .unwrap_or_default()
            .contains("run checkpoint")
        {
            break;
        }
    }

    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let summary = |label: &str, id: &str| {
        serde_json::from_value::<spindle_core::models::SaveSummaryInput>(serde_json::json!({
            "project_id":fx.project_id,"book_number":1,"chapter_number":1,
            "summary":label, "arc_advances":[id]
        }))
        .unwrap()
    };
    let old = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1J";
    let current = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1K";
    let later = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1M";
    fx.svc
        .save_summary(summary("First pass.", old))
        .await
        .unwrap();
    let edited = fx
        .router
        .handle_authoring_save_scene_draft_with_seams(
            serde_json::from_value(serde_json::json!({
                "project_id":fx.project_id, "run_id":fx.run_id, "book_number":1,
                "chapter_number":1, "scene_order":1, "content_rating":"general",
                "full_text":"A gust hit the gate. Mara let go.",
                "summary":"Mara makes a choice.",
                "continuity_notes":["Only the prose changed."]
            }))
            .unwrap(),
            || async {
                fx.svc
                    .save_summary(summary("Before the prose write.", current))
                    .await
                    .unwrap();
            },
            || async {
                fx.svc
                    .save_summary(summary("After the prose write.", later))
                    .await
                    .unwrap();
            },
        )
        .await
        .unwrap();

    let row = repo
        .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    let warnings = edited.save_output.pacing_warnings.join(" ");
    assert!(
        warnings.contains(current)
            && !warnings.contains(old)
            && !warnings.contains(later)
            && row.as_ref().is_some_and(|row| row.arc_advances == [later]),
        "warnings {warnings:?}, current row {row:?}"
    );
    shutdown(fx).await;
}

async fn host_review_recovery_summary(
    fx: &MiningRunFixture,
    label: &str,
    advances: &[&str],
) -> String {
    fx.svc
        .save_summary(
            serde_json::from_value(serde_json::json!({
                "project_id": fx.project_id, "book_number": 1, "chapter_number": 1,
                "summary": label, "arc_advances": advances,
            }))
            .unwrap(),
        )
        .await
        .unwrap()
        .chapter_summary_id
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_review_recovery_keep_existing_preserves_review_of_the_same_manuscript() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let prose = "Mara matches the watch to the wind.";
    host_draft_and_save_scene_1(&fx, prose).await;
    let id = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1J";
    let review = host_review_recovery_summary(&fx, "Review of the exact manuscript.", &[id]).await;

    let mut input = host_run_target_save(&fx);
    input.full_text = "_keep_existing_".into();
    let response = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input, || async {})
        .await
        .unwrap();
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let scene = repo.get_scene(&response.scene_id).await.unwrap();
    let after = repo
        .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    let warnings = response.save_output.pacing_warnings;
    shutdown(fx).await;
    assert_eq!(scene.full_text, prose);
    assert_eq!(
        after.as_ref().map(|summary| summary.id.as_str()),
        Some(review.as_str()),
        "{warnings:?}"
    );
    assert_eq!(after.unwrap().arc_advances, [id]);
    assert!(!warnings.join(" ").contains(id));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_review_recovery_newer_review_survives_publication_and_run_can_continue() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "First watch.").await;
    for expected in ["commit scene changes", "annotate beats", "save summary"] {
        let outcome = execute_next(&fx).await;
        assert!(
            outcome["executed_action"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{outcome:?}"
        );
    }
    let old = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1J";
    let new = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1K";
    host_review_recovery_summary(&fx, "Earlier review.", &[old]).await;
    let response = fx
        .router
        .handle_authoring_save_scene_draft_with_seams(
            host_run_target_save(&fx),
            || async {},
            || async {
                host_review_recovery_summary(&fx, "Newer review.", &[new]).await;
            },
        )
        .await
        .unwrap();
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
        .unwrap();
    assert_eq!(row.arc_advances, [new]);
    assert!(response.save_output.pacing_warnings.join(" ").contains(old));
    let args = serde_json::json!({"run_id": fx.run_id, "project_id": fx.project_id});
    let status = fx
        .router
        .call_tool("authoring_status", args.as_object())
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(false), "{status:?}");
    for expected in ["commit scene changes", "annotate beats", "run checkpoint"] {
        let advanced = fx
            .router
            .call_tool("authoring_execute_next", args.as_object())
            .await
            .unwrap();
        assert_eq!(advanced.is_error, Some(false), "{advanced:?}");
        let advanced = advanced.structured_content.unwrap();
        assert!(
            advanced["executed_action"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{advanced:?}"
        );
    }
    let after = fx
        .svc
        .repository()
        .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap()
        .unwrap();
    shutdown(fx).await;
    assert_eq!(after.id, row.id);
    assert_eq!(after.summary, "Newer review.");
    assert_eq!(after.arc_advances, [new]);
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_review_recovery_does_not_adopt_a_review_after_prose_changes() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "A reviewed passage.").await;
    let review = host_review_recovery_summary(&fx, "Review of the first text.", &[]).await;
    for expected in ["commit scene changes", "annotate beats"] {
        let advanced = execute_next(&fx).await;
        assert!(
            advanced["executed_action"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{advanced:?}"
        );
    }
    fx.svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "An independently edited passage.".into(),
            summary: "Changed outside the run.".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();

    let outcome = execute_next(&fx).await;
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let current = repo
        .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap()
        .unwrap();
    let (_, chapters, _, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(!chapters[0].summary_saved);
    assert_eq!(outcome["next_action"], "blocked", "{outcome}");
    assert_eq!(current.id, review);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_review_recovery_interrupted_host_replacement_retains_displacement_notice() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    host_draft_and_save_scene_1(&fx, "Old version.").await;
    let old = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1J";
    let private_review = "Private directions for the next review.";
    let private_note = "An unstructured observation for the author.";
    host_review_recovery_summary(&fx, private_review, &[old, private_note]).await;
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let handoff = execute_next(&fx).await;
    let input = host_replacement_input(&fx, &handoff);
    let (wrote, written) = tokio::sync::oneshot::channel();
    let interrupted = fx.router.handle_authoring_save_scene_draft_with_seams(
        input.clone(),
        || async {},
        || async {
            wrote.send(()).unwrap();
            std::future::pending::<()>().await;
        },
    );
    tokio::select! {
        result = interrupted => panic!("publication wasn't interrupted: {result:?}"),
        signal = written => signal.unwrap(),
    }
    let reopened = reopen_host_run_target_fixture(&fx).await;
    let branch = reopened.get_active_branch(&fx.project_id).await.unwrap();
    assert!(
        reopened
            .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(reopened.clone()),
        Some("workflow-authoring".to_owned()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let args = serde_json::json!({"run_id": fx.run_id, "project_id": fx.project_id});
    let recovered = router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(recovered.is_error, Some(false), "{recovered:?}");
    let (_, _, scenes, _) = reopened
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "draft_saved");
    assert_eq!(
        reopened
            .get_scene(scenes[0].scene_id.as_deref().unwrap())
            .await
            .unwrap()
            .full_text,
        input.full_text
    );
    let received = recovered.structured_content.unwrap();
    shutdown(fx).await;
    let message = received["message"].as_str().unwrap();
    assert!(message.contains(old), "{received}");
    assert!(!message.contains(private_review));
    assert!(!message.contains(private_note));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_review_recovery_interrupted_ordinary_host_publication_keeps_the_later_review() {
    let fx = verify_run_fixture(true, Some(2)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let args = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let offer = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(offer["handoff_id"].is_string());
    let text = "The warden shared a lamp with the next watch.";
    let mut input = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "handoff_id": offer["handoff_id"],
        "book_number": 1, "chapter_number": 1, "scene_order": 1, "full_text": text,
        "summary": "The warden shares.", "content_rating": "general",
        "tone": "solemn", "continuity_notes": ["No durable changes."],
    });
    let review = |summary: &str, id: &str| {
        fx.svc.save_summary(
            serde_json::from_value(serde_json::json!({
                "project_id": fx.project_id, "book_number": 1, "chapter_number": 1,
                "summary": summary, "arc_advances": [id],
            }))
            .unwrap(),
        )
    };
    let old = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1J";
    let new = "character_arc:01J7R8JEE9805TRBS3ZM9P5E1K";
    review("Earlier review.", old).await.unwrap();
    let (wrote, written) = tokio::sync::oneshot::channel();
    let interrupted = fx.router.handle_authoring_save_scene_draft_with_seams(
        serde_json::from_value(input.clone()).unwrap(),
        || async {},
        || async {
            wrote.send(()).unwrap();
            std::future::pending::<()>().await;
        },
    );
    tokio::select! {
        result = interrupted => panic!("publication wasn't interrupted: {result:?}"),
        signal = written => signal.unwrap(),
    }
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    assert!(
        repo.get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    let accepted = repo
        .list_authoring_scene_sources(&fx.project_id, &branch.id, 1)
        .await
        .unwrap()
        .into_iter()
        .find(|scene| scene.chapter_number == 1 && scene.scene_order == 1)
        .unwrap();
    let (_, accepted_revision) = repo.get_scene_draft_source(&accepted.id).await.unwrap();
    let latest = review("Review of the committed manuscript.", new)
        .await
        .unwrap()
        .chapter_summary_id;
    input["handoff_id"] = serde_json::Value::Null;
    input["full_text"] = "_keep_existing_".into();
    let repo = Repository::new(
        SqlitePool::open(&fx._tmp.path().join("test_verify.db"))
            .await
            .unwrap(),
        fx.data_dir.clone(),
    );
    let router = crate::tools::ToolRouter::with_tool_profile_and_serialization(
        SqliteSpindleService::new(repo.clone()),
        Some("workflow-authoring".to_owned()),
        std::sync::Arc::new(crate::tools::ToolSerializationState::default()),
    );
    let output = router
        .call_tool("authoring_save_scene_draft", input.as_object())
        .await
        .unwrap();
    assert_eq!(output.is_error, Some(false), "{output:?}");
    let received = output.structured_content.unwrap();
    let current = repo
        .get_chapter_summary(&fx.project_id, &branch.id, 1, 1)
        .await
        .unwrap();
    let manuscript = repo
        .get_scene(received["scene_id"].as_str().unwrap())
        .await
        .unwrap();
    assert_eq!(manuscript.full_text, text);
    assert_eq!(manuscript.id, accepted.id);
    let (_, published_revision) = repo.get_scene_draft_source(&accepted.id).await.unwrap();
    assert_eq!(accepted_revision, published_revision);

    assert_eq!(
        current.as_ref().map(|row| row.id.as_str()),
        Some(latest.as_str()),
        "receipt: {}",
        received["save_output"]["pacing_warnings"]
    );
    assert!(
        received["save_output"]["pacing_warnings"]
            .to_string()
            .contains(old)
    );
    assert!(
        !received["save_output"]["pacing_warnings"]
            .to_string()
            .contains(new)
    );
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn summary_host_rewrite_masks_parent_after_a_deliberately_empty_local_review() {
    use spindle_core::models::{CreateCharacterArcInput, SetArcPacingConstraintsInput};

    let mut fx = mining_run_fixture("", Some("disabled")).await;
    let character = fx.svc.create_character(serde_json::from_value(serde_json::json!({
        "project_id": fx.project_id, "name":"Dena", "role":"supporting", "summary":"A sentry."
    })).unwrap()).await.unwrap();
    let arc = fx
        .svc
        .create_character_arc(CreateCharacterArcInput {
            project_id: fx.project_id.clone(),
            character_id: character.character_id,
            arc_type: "growth".into(),
            starting_state: "Afraid".into(),
            ending_state: "Steady".into(),
            milestones: Vec::new(),
            thematic_purpose: "Change".into(),
            connected_theme_ids: Vec::new(),
        })
        .await
        .unwrap();
    let id = arc.character_arc_id.as_str();
    let parent = fx
        .svc
        .repository()
        .get_active_branch(&fx.project_id)
        .await
        .unwrap();
    let (_, _, plan_scenes, _) = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let character_id = fx
        .svc
        .repository()
        .list_characters_by_project(&fx.project_id)
        .await
        .unwrap()
        .into_iter()
        .find(|character| character.name == "Dena")
        .unwrap()
        .id;
    let parent_review = host_review_recovery_summary(&fx, "Dena accepted the watch.", &[id]).await;
    let child = fx
        .svc
        .create_branch(CreateBranchInput {
            project_id: fx.project_id.clone(),
            name: "Other crossing".into(),
            branch_type: "feature".into(),
            description: None,
            parent_branch_id: Some(parent.id.clone()),
        })
        .await
        .unwrap()
        .branch_id;
    fx.svc
        .switch_branch(SwitchBranchInput {
            project_id: fx.project_id.clone(),
            branch_id: child.clone(),
        })
        .await
        .unwrap();
    fx.svc
        .plan_chapter(PlanChapterInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(character_id.clone()),
            synopsis: "Dena stays home.".into(),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![PlanChapterSceneInput {
                scene_order: 1,
                summary: "Dena stays home.".into(),
                beat_structure: Vec::new(),
                character_ids: vec![character_id],
                location_id: Some(plan_scenes[0].location_id.clone()),
                content_rating: Some(ContentRating::General),
                purpose: "establishing".into(),
                research_required: Some(false),
                ..Default::default()
            }],
        })
        .await
        .unwrap();
    let tracker_id = fx
        .svc
        .set_arc_pacing_constraints(SetArcPacingConstraintsInput {
            project_id: fx.project_id.clone(),
            character_arc_id: id.to_owned(),
            per_book_budget: BTreeMap::from([("1".into(), 0.25)]),
            max_progress_per_chapter: Some(0.125),
            milestone_spacing: None,
            sprint_allowance: None,
            regression_budget: None,
        })
        .await
        .unwrap()
        .pacing_tracker_id;
    let seed = serde_json::json!({"project_id": fx.project_id, "book_number": 1,
        "start_chapter": 1, "end_chapter": 1, "checkpoint_interval": 1});
    let started = fx
        .router
        .call_tool("authoring_start_run", seed.as_object())
        .await
        .unwrap();
    assert_eq!(started.is_error, Some(false), "{started:?}");
    fx.run_id = started.structured_content.unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{handoff}"
    );
    host_review_recovery_summary(&fx, "Dena stayed home.", &[]).await;
    let repo = fx.svc.repository();
    assert_eq!(
        repo.get_pacing_tracker(&tracker_id)
            .await
            .unwrap()
            .current_progress,
        0.0
    );
    let mut input = host_run_target_save(&fx);
    input.full_text = "Dena never approached the gate.".into();
    let saved = fx
        .router
        .handle_authoring_save_scene_draft_with_seam(input, || async {})
        .await
        .unwrap();
    let repo = fx.svc.repository();
    let parent_after = repo
        .get_chapter_summary(&fx.project_id, &parent.id, 1, 1)
        .await
        .unwrap()
        .unwrap();
    let after = repo
        .get_chapter_summary(&fx.project_id, &child, 1, 1)
        .await
        .unwrap();
    let listed = repo
        .list_chapter_summaries_by_project_and_branch(&fx.project_id, &child)
        .await
        .unwrap();
    let digests = repo
        .list_book_digests_by_project_and_branch(&fx.project_id, &child)
        .await
        .unwrap();
    let scheduler_rows = repo
        .authoring_summary_snapshot(&fx.project_id, &child, 1, 1, 1)
        .await
        .unwrap();
    assert!(
        scheduler_rows.is_empty(),
        "scheduler counted an invalidated review {scheduler_rows:?}"
    );
    let all = repo
        .list_all_chapter_summaries(&fx.project_id)
        .await
        .unwrap();
    let progress = repo
        .get_pacing_tracker(&tracker_id)
        .await
        .unwrap()
        .current_progress;
    for expected in ["commit scene changes", "annotate beats", "save summary"] {
        let outcome = execute_next(&fx).await;
        assert!(
            outcome["executed_action"]
                .as_str()
                .unwrap()
                .contains(expected),
            "{outcome:?}"
        );
    }
    let generated = repo
        .get_chapter_summary(&fx.project_id, &child, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(generated.branch_id, child);
    let regenerated_progress = repo
        .get_pacing_tracker(&tracker_id)
        .await
        .unwrap()
        .current_progress;
    let warnings = saved.save_output.pacing_warnings;
    shutdown(fx).await;
    // The fixture contributes an advisory note. Only an actual arc
    // identifier would claim confirmed progress.
    assert_eq!(generated.arc_advances, ["Scene 1: No new facts."]);
    assert_eq!(regenerated_progress, 0.0);
    assert!(
        digests
            .iter()
            .all(|d| d.last_chapter_covered == 0 && d.synopsis.is_empty()),
        "stale digest {digests:?}"
    );
    assert_eq!(parent_after.id, parent_review);
    assert_eq!(
        progress, 0.0,
        "child saw {after:?}; generated {generated:?}; warnings {warnings:?}"
    );
    assert!(after.is_none(), "stale review {after:?}");
    assert!(listed.is_empty(), "stale list {listed:?}");
    assert_eq!(
        all.iter().map(|s| &s.id).collect::<Vec<_>>(),
        [&parent_review]
    );
    assert_ne!(generated.summary, "Dena accepted the watch.");
    assert!(!warnings.iter().any(|s| s.contains(id)));
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn summary_host_rewrite_keeps_other_chapters_in_the_book_digest() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let handoff = execute_next(&fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{handoff}"
    );
    let second = fx
        .svc
        .save_summary(
            serde_json::from_value(serde_json::json!({
                "project_id": fx.project_id, "book_number": 1, "chapter_number": 2,
                "summary": "The quay is deserted."
            }))
            .unwrap(),
        )
        .await
        .unwrap()
        .chapter_summary_id;
    host_review_recovery_summary(&fx, "The original crossing.", &[]).await;
    let mut input = host_run_target_save(&fx);
    input.full_text = "Dena did not cross the river.".into();
    fx.router
        .handle_authoring_save_scene_draft_with_seam(input, || async {})
        .await
        .unwrap();
    let repo = fx.svc.repository();
    let branch = repo.get_active_branch(&fx.project_id).await.unwrap();
    let digests = repo
        .list_book_digests_by_project_and_branch(&fx.project_id, &branch.id)
        .await
        .unwrap();
    assert_eq!(digests.len(), 1);
    assert_eq!(digests[0].last_chapter_covered, 2);
    assert_eq!(digests[0].synopsis, "Ch 2: The quay is deserted.");
    let summaries = repo
        .list_all_chapter_summaries(&fx.project_id)
        .await
        .unwrap();
    assert_eq!(
        summaries.iter().map(|s| &s.id).collect::<Vec<_>>(),
        [&second]
    );
    shutdown(fx).await;
}
