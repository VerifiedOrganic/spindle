use tempfile::tempdir;
use tokio::time::{Duration, timeout};

use spindle_adapters::ModelRouter;
use spindle_adapters::SqlitePool;
use spindle_adapters::sqlite::Repository as SpindleRepository;

use super::*;

fn structured_json(result: CallToolResult) -> Value {
    assert_eq!(result.is_error, Some(false));
    result.structured_content.expect("structured content")
}

async fn router() -> ToolRouter {
    let temp = tempdir().expect("temp dir");
    let db = SqlitePool::open(&temp.path().join("router.db"))
        .await
        .expect("db init");
    let data_dir = temp.path().to_path_buf();
    let mut router = ToolRouter::with_tool_profile_and_serialization(
        SpindleService::new(SpindleRepository::with_model_router(
            db,
            data_dir,
            ModelRouter::local_only(),
        )),
        None,
        Arc::new(ToolSerializationState::default()),
    );
    router.hold_temp_dir(temp);
    router
}

/// A fresh repository + a persisted `active` authoring run, for driving the
/// journal emitter directly (deterministic step-event trace tests).
async fn repo_with_run() -> (tempfile::TempDir, SpindleRepository, String) {
    use spindle_core::models::{CreateProjectInput, ReaderContract};
    let temp = tempdir().expect("temp dir");
    let db = SqlitePool::open(&temp.path().join("trace.db"))
        .await
        .expect("db init");
    let data_dir = temp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = SpindleRepository::with_model_router(db, data_dir, ModelRouter::local_only());
    let (project, branch, _book, _chapter) = repo
        .create_project(&CreateProjectInput {
            name: "Trace".into(),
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
    let run_id = format!(
        "authoring_run:{}",
        ulid::Ulid::new().to_string().to_lowercase()
    );
    let now = chrono::Utc::now();
    repo.save_authoring_run(
        spindle_adapters::sqlite::records::AuthoringRun {
            id: run_id.clone(),
            project_id: project.id.clone(),
            active_branch_id: branch.id,
            book_number: 1,
            start_chapter: 1,
            end_chapter: 1,
            checkpoint_interval: 1,
            last_checkpoint_end_chapter: 0,
            artifacts_dir: "../artifacts".into(),
            editorial_directives: Vec::new(),
            status: "active".into(),
            created_at: now,
            updated_at: now,
            mining_policy: Some("propose_all".into()),
            max_revise_attempts: Some(1),
            checkpoint_policy: None,
            replan_policy: None,
            draft_mode: None,
        },
        Vec::new(),
        Vec::new(),
        Vec::new(),
    )
    .await
    .unwrap();
    (temp, repo, run_id)
}

/// Build a single-scene [`HarnessState`] snapshot with the given per-scene
/// status fields, for driving `authoring_emit_step_events`.
fn trace_state(
    scene_id: &str,
    phase: ScenePhase,
    verify_status: Option<&str>,
    verify_detail: Option<&str>,
    mine_status: Option<&str>,
    mine_detail: Option<&str>,
    revise_attempts: i32,
) -> HarnessState {
    use spindle_harness::state::{ChapterState, ChapterStatus, SceneState};
    let scene = SceneState {
        scene_order: 1,
        location_id: "location:x".into(),
        phase,
        scene_id: Some(scene_id.into()),
        verify_status: verify_status.map(str::to_string),
        verify_detail: verify_detail.map(str::to_string),
        mine_status: mine_status.map(str::to_string),
        mine_detail: mine_detail.map(str::to_string),
        revise_attempts,
        ..SceneState::default()
    };
    let mut state = HarnessState::from_seed(
        spindle_harness::state::HarnessSeed {
            project_id: "project:x".into(),
            book_number: 1,
            range: spindle_harness::state::ChapterRange {
                start_chapter: 1,
                end_chapter: 1,
            },
            checkpoint_interval: 1,
            editorial_directives: Vec::new(),
            mining_policy: None,
            max_revise_attempts: None,
            checkpoint_policy: None,
            replan_policy: None,
            draft_mode: None,
            editorial: None,
            editorial_controller_path: None,
            chapters: Vec::new(),
        },
        "bible_branch:x".into(),
    );
    state.chapters = vec![ChapterState {
        chapter_number: 1,
        planned: true,
        synopsis: "s".into(),
        pov_character_id: None,
        status: ChapterStatus::InProgress,
        scenes: vec![scene],
        summary_saved: false,
        summary_artifact_path: None,
        replan_status: None,
        replan_detail: None,
    }];
    state
}

/// Recursively collect every `format` string value present anywhere in a
/// schema JSON tree, tagged with the JSON-pointer-ish path where it lives.
/// Used by the interop-sweep tests to name offenders precisely.
fn collect_null_enum_paths(value: &Value, path: &str, out: &mut Vec<String>) {
    match value {
        Value::Object(map) => {
            if let Some(Value::Array(items)) = map.get("enum")
                && items.iter().any(Value::is_null)
            {
                out.push(format!("{path}/enum"));
            }
            for (key, child) in map {
                collect_null_enum_paths(child, &format!("{path}/{key}"), out);
            }
        }
        Value::Array(items) => {
            for (idx, item) in items.iter().enumerate() {
                collect_null_enum_paths(item, &format!("{path}[{idx}]"), out);
            }
        }
        _ => {}
    }
}

fn collect_format_values(value: &Value, path: &str, out: &mut Vec<(String, String)>) {
    match value {
        Value::Object(map) => {
            for (k, v) in map {
                if k == "format"
                    && let Value::String(s) = v
                {
                    out.push((format!("{path}/format"), s.clone()));
                }
                collect_format_values(v, &format!("{path}/{k}"), out);
            }
        }
        Value::Array(arr) => {
            for (i, v) in arr.iter().enumerate() {
                collect_format_values(v, &format!("{path}/{i}"), out);
            }
        }
        _ => {}
    }
}

/// The denylist of schemars' non-standard numeric `format` values that
/// strict JSON-Schema clients (Kimi Code et al.) warn about.
fn is_denylisted_numeric_format(s: &str) -> bool {
    matches!(s, "float" | "double")
        || (s
            .strip_prefix("int")
            .or_else(|| s.strip_prefix("uint"))
            .is_some_and(|rest| {
                // `int`/`uint` alone, or followed only by digits (int8..64, uint8..64)
                rest.is_empty() || rest.chars().all(|c| c.is_ascii_digit())
            })
            && (s.starts_with("int") || s.starts_with("uint")))
}

async fn prepare_run_project(router: &ToolRouter, name: &str) -> String {
    let args = serde_json::to_value(CreateProjectInput {
        name: name.to_string(),
        project_type: "novel".to_string(),
        genre: "fantasy".to_string(),
        reader_contract: ReaderContract {
            promise: "Chapter overflow regression.".to_string(),
            style_notes: vec![],
            boundaries: vec![],
        },
    })
    .expect("project args");
    let project: CreateProjectOutput = serde_json::from_value(structured_json(
        router
            .call_tool("create_project", Some(args.as_object().unwrap()))
            .await
            .expect("create project"),
    ))
    .expect("decode project");
    project.project_id
}

#[tokio::test]
async fn editorial_queue_tool_shows_the_requested_branchs_undrafted_scene() {
    use spindle_adapters::ai::reader_test_support::ReaderHttpFixture;
    use spindle_core::models::{PlanChapterInput, PlanChapterSceneInput, SaveSceneDraftInput};
    use spindle_core::serial::ReadEpisodeInput;

    let router = router().await;
    let project_id = prepare_run_project(&router, "Editorial preview").await;
    let service = router.service();
    let repo = service.repository();
    let reader_config = tempdir().unwrap();
    ReaderHttpFixture::install(repo.model_router(), reader_config.path(), "reader_sim").await;
    let main = repo.get_active_branch(&project_id).await.unwrap().id;
    let alternate = repo
        .create_branch(&project_id, &main, "Alternate", "revision", None)
        .await
        .unwrap()
        .id;
    let plan = |gap| PlanChapterInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        synopsis: "The price of a bargain".into(),
        pov_character_id: None,
        target_theme_ids: vec![],
        target_conflict_ids: vec![],
        target_plot_line_ids: vec![],
        scenes: [1, gap]
            .into_iter()
            .map(|scene_order| PlanChapterSceneInput {
                scene_order,
                purpose: "Test the bargain".into(),
                ..Default::default()
            })
            .collect(),
    };
    service.plan_chapter(plan(2)).await.unwrap();
    let prose = "MOCK_READER_DIP. Mara went back to the market and bargained for the same key.";
    service
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: prose.into(),
            summary: "Mara bargained.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    service
        .read_episode(ReadEpisodeInput {
            project_id: project_id.clone(),
            branch_id: Some(main.clone()),
            book_number: 1,
            chapter_number: 1,
            force: false,
        })
        .await
        .unwrap();
    repo.switch_active_branch(&project_id, &alternate)
        .await
        .unwrap();
    service.plan_chapter(plan(3)).await.unwrap();

    let args = serde_json::json!({"project_id": project_id, "branch_id": main});
    let queue = structured_json(
        router
            .call_tool("get_editorial_queue", args.as_object())
            .await
            .unwrap(),
    );
    let row = &queue["items"][0];
    assert!(row["chapter_preview"].is_null());
    let args = serde_json::json!({
        "project_id": project_id, "branch_id": main, "preview_item_id": row["item"]["id"],
    });
    let preview = structured_json(
        router
            .call_tool("get_editorial_queue", args.as_object())
            .await
            .unwrap(),
    );
    let preview = &preview["items"][0];
    assert_eq!(preview["item"]["branch_id"], main);
    assert_eq!(preview["current_source_hash"], row["current_source_hash"]);
    let markdown = preview["chapter_preview"]["markdown"].as_str().unwrap();
    assert!(markdown.contains(prose));
    assert!(
        markdown.contains("[Scene 1.2 not yet drafted]"),
        "{markdown}"
    );
    assert!(!markdown.contains("Scene 1.3"), "{markdown}");
}

fn has_range_message(missing: &[serde_json::Value]) -> bool {
    missing.iter().any(|val| {
        val.as_str()
            .is_some_and(|text| text.contains("chapter range out of bounds"))
    })
}

fn has_span_message(missing: &[serde_json::Value]) -> bool {
    missing.iter().any(|val| {
        val.as_str()
            .is_some_and(|text| text.contains("exceeding the per-call maximum of 1000 chapters"))
    })
}

#[path = "authoring/tests.rs"]
mod authoring;
#[path = "canon/tests.rs"]
mod canon;
#[path = "catalog/tests.rs"]
mod catalog;
#[path = "dispatch/tests.rs"]
mod dispatch;
#[path = "export/tests.rs"]
mod export;
#[path = "journal/tests.rs"]
mod journal;
#[path = "schema/tests.rs"]
mod schema;
#[path = "serialization/tests.rs"]
mod serialization;
#[path = "session/tests.rs"]
mod session;
#[path = "skills/tests.rs"]
mod skills;
#[path = "style/tests.rs"]
mod style;

#[path = "alignment/tests.rs"]
mod alignment;

#[path = "quality/tests.rs"]
mod quality;

#[path = "profiles/tests.rs"]
mod profile_generation;

#[path = "schema/discovery_tests.rs"]
mod slim_discovery;

#[path = "prepare_scene/tests.rs"]
mod prepare_scene;

#[path = "commit_scene/tests.rs"]
mod commit_scene;

#[tokio::test]
async fn import_placement_target_is_forwarded_and_exposed_by_the_tool() {
    use spindle_adapters::sqlite::repository::CreateImportSessionParams;

    let router = router().await;
    let project_id = prepare_run_project(&router, "Import placement").await;
    let repo = router.service().repository();
    let branch = repo.get_active_branch(&project_id).await.unwrap();
    let session = repo
        .create_import_session(CreateImportSessionParams {
            project_id: Some(project_id.clone()),
            target_branch_id: Some(branch.id.clone()),
            source_format: None,
            active_pass: "structural_analysis".into(),
            progress: serde_json::json!({}),
            session_status: "ready_to_hydrate".into(),
            hydrate_mode: "existing_project".into(),
            source_count: 0,
        })
        .await
        .unwrap();

    let mut arguments = serde_json::json!({
        "project_id": project_id,
        "session_id": session.id,
        "placement_target": {"hydrate_mode": "existing_project", "target_project_id": "project:missing"},
    }).as_object().unwrap().clone();
    let response = router
        .call_tool("import_apply_review_decisions", Some(&arguments))
        .await
        .unwrap();
    assert_eq!(
        response.is_error,
        Some(true),
        "the supplied destination must reach the service"
    );
    arguments.insert(
        "placement_target".into(),
        serde_json::json!({
            "hydrate_mode": "existing_project",
            "target_project_id": project_id,
            "target_branch_id": branch.id,
        }),
    );
    let response = router
        .call_tool("import_apply_review_decisions", Some(&arguments))
        .await
        .unwrap();
    let applied = structured_json(response);
    assert_eq!(applied["session_id"], session.id);
    let tool = router
        .list_tools()
        .into_iter()
        .find(|tool| tool.name == "import_apply_review_decisions")
        .unwrap();
    let schema = serde_json::to_value(tool.input_schema).unwrap();
    let choices = schema["properties"]["placement_target"]["anyOf"]
        .as_array()
        .expect("both placement layouts must remain discoverable");
    assert_eq!(choices.len(), 2);
    for (tag, expected) in [
        (
            "new_project",
            "Validate against a fresh project layout. Hydration creates the project.",
        ),
        (
            "existing_project",
            "Validate against an existing project's chapter layout.",
        ),
    ] {
        let variant = choices
            .iter()
            .find(|v| v["properties"]["hydrate_mode"]["enum"] == serde_json::json!([tag]))
            .unwrap_or_else(|| panic!("missing layout {tag} in {schema}"));
        let mode = &variant["properties"]["hydrate_mode"];
        assert_eq!(mode["description"], expected, "{variant}");
        assert_eq!(variant["description"], expected, "{variant}");
    }
    assert!(
        schema["required"]
            .as_array()
            .unwrap()
            .iter()
            .all(|item| item != "placement_target")
    );
}

#[tokio::test]
async fn search_bible_discloses_field_support_and_returns_only_requested_hits() {
    let router = router().await;
    let project = prepare_run_project(&router, "Search through MCP").await;
    let character = router
        .service
        .create_character(
            serde_json::from_value(serde_json::json!({
                "project_id": project, "name":"Elia", "summary":"A cartographer.", "role":"guide",
                "aliases":["Northstar"]
            }))
            .unwrap(),
        )
        .await
        .unwrap();
    let mut args = serde_json::json!({
        "project_id":project,"query":"Northstar","subject_table":"character",
        "field":"name","mode":"fuzzy","limit":1,"format":"markdown","budget_tokens":400
    });
    let out = structured_json(
        router
            .call_tool("search_bible", args.as_object())
            .await
            .unwrap(),
    );
    assert_eq!(out["results"][0]["entity_id"], character.character_id);
    assert!(out["markdown"].as_str().unwrap().contains("Northstar"));
    args["field"] = serde_json::json!("content");
    let excluded = structured_json(
        router
            .call_tool("search_bible", args.as_object())
            .await
            .unwrap(),
    );
    assert_eq!(excluded["results"], serde_json::json!([]));
    args["mode"] = serde_json::json!("semantic");
    let unsupported = router
        .call_tool("search_bible", args.as_object())
        .await
        .unwrap();
    assert_eq!(unsupported.is_error, Some(true));
    assert!(format!("{:?}", unsupported.content).contains("field"));
    let tool = router
        .list_tools()
        .into_iter()
        .find(|tool| tool.name == "search_bible")
        .unwrap();
    let schema = serde_json::to_value(tool.input_schema).unwrap();
    let properties = &schema["properties"];
    let help = |key: &str| {
        properties[key]["description"]
            .as_str()
            .unwrap_or("")
            .to_lowercase()
    };
    assert!(
        help("mode").contains("fuzzy") && help("mode").contains("alias"),
        "{schema}"
    );
    assert!(
        help("field").contains("semantic") && help("field").contains("tags"),
        "{schema}"
    );
    let subjects = help("subject_table");
    for table in [
        "scene",
        "character",
        "location",
        "world_rule",
        "faction",
        "religion",
        "economy",
        "plot_line",
        "term",
        "conflict",
        "theme",
        "motif",
        "narrative_promise",
    ] {
        assert!(subjects.contains(table), "missing {table} in {subjects}");
    }
    let field = help("field");
    for rule in [
        "scene",
        "no name",
        "world_rule",
        "faction",
        "religion",
        "whole",
    ] {
        assert!(field.contains(rule), "missing {rule} in {field}");
    }
}
