use super::{http_test_router, spawn_http_capture_server};
use crate::sqlite::{Repository, SqlitePool, SqliteSpindleService};
use spindle_core::models::{
    ContentRating, ContinueGenerationInput, CreateProjectInput, GetModelUsageInput,
    GetModelUsageOutput, ReaderContract, SaveSceneDraftInput, SaveSceneDraftOperation,
    TestAgentInput, TestAgentOutput,
};
use std::path::Path;

pub(super) fn responses(entries: &[(&str, &str, u32)]) -> Vec<(u16, String)> {
    entries
        .iter()
        .map(|(output, finish, tokens)| {
            (
                200,
                serde_json::json!({
                    "choices": [{"message": {"content": output}, "finish_reason": finish}],
                    "usage": {"prompt_tokens": tokens, "completion_tokens": 5}
                })
                .to_string(),
            )
        })
        .collect()
}

pub(super) async fn service(path: &Path, endpoint: &str) -> SqliteSpindleService {
    SqliteSpindleService::new(Repository::with_model_router(
        SqlitePool::open(&path.join("lineage.db")).await.unwrap(),
        path.into(),
        http_test_router(endpoint),
    ))
}

pub(super) async fn project(svc: &SqliteSpindleService, name: &str) -> String {
    svc.create_project(CreateProjectInput {
        name: name.into(),
        genre: "fantasy".into(),
        project_type: "novel".into(),
        reader_contract: ReaderContract {
            promise: "A tense escape.".into(),
            style_notes: Vec::new(),
            boundaries: Vec::new(),
        },
    })
    .await
    .unwrap()
    .project_id
}

pub(super) async fn start(
    svc: &SqliteSpindleService,
    project: &str,
    prompt: &str,
    template: Option<&str>,
) -> TestAgentOutput {
    let output = svc
        .test_agent(TestAgentInput {
            agent_id: "test-agent".into(),
            route: Some("draft".into()),
            rating: Some("general".into()),
            test_prompt: Some(prompt.into()),
            project_id: Some(project.into()),
            prompt_template_id: template.map(str::to_owned),
            ..Default::default()
        })
        .await
        .unwrap();
    assert!(output.truncated);
    output
}

pub(super) fn continuation(
    project: Option<&str>,
    prior: &str,
    parent: Option<String>,
) -> ContinueGenerationInput {
    ContinueGenerationInput {
        route: "draft".into(),
        original_prompt: "Draft the scene.".into(),
        prior_output: prior.into(),
        parent_generation_id: parent,
        rating: Some("general".into()),
        project_id: project.map(str::to_owned),
        ..Default::default()
    }
}

pub(super) fn draft(
    project: &str,
    order: i32,
    text: &str,
    generation_id: Option<String>,
) -> SaveSceneDraftInput {
    SaveSceneDraftInput {
        project_id: project.into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: order,
        full_text: text.into(),
        summary: "Mara continues.".into(),
        content_rating: ContentRating::General,
        generation_id,
        ..Default::default()
    }
}

async fn legacy_generation_db(path: &Path) -> rusqlite::Connection {
    // Pool initialization registers the vec0 module for later raw connections.
    let _warm = SqlitePool::open(&path.join("warm.db")).await.unwrap();
    let mut conn = rusqlite::Connection::open(path.join("lineage.db")).unwrap();
    crate::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(71))
        .run(&mut conn)
        .unwrap();
    conn
}

pub(super) async fn usage(
    svc: &SqliteSpindleService,
    project: &str,
    scene: Option<String>,
) -> GetModelUsageOutput {
    svc.get_model_usage(GetModelUsageInput {
        project_id: Some(project.into()),
        scene_id: scene,
        ..Default::default()
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn continuation_lineage_distinguishes_simultaneous_identical_prefixes() {
    let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
        ("The narrow stair", "length", 10),
        ("The narrow stair", "length", 100),
        (" creaked.", "stop", 20),
        (" was dark.", "stop", 200),
        (" ended at the door.", "stop", 90),
    ]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &endpoint).await;
    let project = project(&svc, "Concurrent prefixes").await;
    // Both partial drafts are outstanding in the same scope before resuming.
    let first = start(&svc, &project, "Draft one.", None).await;
    let second = start(&svc, &project, "Draft two.", None).await;
    assert_eq!(first.output, second.output);
    // An older client with an ambiguous exact hash inherits neither draft.
    let legacy = svc
        .continue_generation(continuation(Some(&project), &first.output, None))
        .await
        .unwrap();
    let first = svc
        .continue_generation(continuation(
            Some(&project),
            &first.output,
            first.generation_id,
        ))
        .await
        .unwrap();
    let second = svc
        .continue_generation(continuation(
            Some(&project),
            &second.output,
            second.generation_id,
        ))
        .await
        .unwrap();
    assert_eq!(
        (
            legacy.output.as_str(),
            first.output.as_str(),
            second.output.as_str()
        ),
        (" creaked.", " was dark.", " ended at the door.")
    );
    assert_eq!(provider.join().unwrap(), 5);
    assert_eq!(requests.lock().unwrap().len(), 5);
    for (order, final_id, expected_text, expected_calls, expected_tokens) in [
        (1, first.generation_id, "The narrow stair was dark.", 2, 210),
        (
            2,
            second.generation_id,
            "The narrow stair ended at the door.",
            2,
            190,
        ),
        (3, legacy.generation_id, "The narrow stair creaked.", 1, 20),
    ] {
        let saved = svc
            .save_scene_draft(draft(&project, order, expected_text, final_id))
            .await
            .unwrap();
        assert_eq!(
            svc.repository()
                .get_scene(&saved.scene_id)
                .await
                .unwrap()
                .full_text,
            expected_text
        );
        let totals = usage(&svc, &project, Some(saved.scene_id)).await;
        assert_eq!(
            (totals.total_calls, totals.known_input_tokens),
            (expected_calls, expected_tokens)
        );
    }
    let totals = usage(&svc, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (5, 420));
}

#[tokio::test]
async fn continuation_lineage_rejects_foreign_scopes_before_provider_dispatch() {
    let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
        ("The latch clicked", "length", 10),
        (" behind her.", "stop", 20),
    ]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &endpoint).await;
    let owner = project(&svc, "Owning project").await;
    let other = project(&svc, "Foreign project").await;
    let first = start(&svc, &owner, "Draft the scene.", None).await;
    let valid = continuation(Some(&owner), &first.output, first.generation_id);
    for (field, value) in [
        ("project_id", other.as_str()),
        ("run_id", "authoring_run:wrong"),
        ("scene_id", "scene:wrong"),
        ("route", "review"),
        ("rating", "mature"),
        ("prompt_template_id", "harness.scene_extract_decoupled"),
        ("prompt_template_id", "harness.chapter_summary"),
    ] {
        let mut wire = serde_json::to_value(&valid).unwrap();
        wire[field] = value.into();
        let result = svc
            .continue_generation(serde_json::from_value(wire).unwrap())
            .await;
        assert!(result.is_err(), "{field}={value}: {result:?}");
        assert_eq!(requests.lock().unwrap().len(), 1, "{field}={value}");
    }
    let root_agent = {
        let router = svc.repository().model_router();
        let mut runtime = router.runtime.write().unwrap();
        std::mem::replace(
            &mut runtime.routes.get_mut("draft").unwrap().model_name,
            "a-different-agent".into(),
        )
    };
    let wrong_agent = svc.continue_generation(valid.clone()).await;
    assert!(
        wrong_agent
            .unwrap_err()
            .to_string()
            .contains("continuation route now uses")
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    svc.repository()
        .model_router()
        .runtime
        .write()
        .unwrap()
        .routes
        .get_mut("draft")
        .unwrap()
        .model_name = root_agent;

    let child = svc.continue_generation(valid).await.unwrap();
    let result = svc
        .save_scene_draft(draft(
            &other,
            1,
            "The latch clicked behind her.",
            child.generation_id.clone(),
        ))
        .await;
    assert!(result.is_err(), "{result:?}");
    let absent = svc
        .repository()
        .find_scene_by_natural_key(
            &other,
            &svc.repository()
                .active_branch_id_public(&other)
                .await
                .unwrap(),
            1,
            1,
            1,
        )
        .await
        .unwrap();
    assert!(absent.is_none());
    let saved = svc
        .save_scene_draft(draft(
            &owner,
            1,
            "The latch clicked behind her.",
            child.generation_id,
        ))
        .await
        .unwrap();
    assert_eq!(provider.join().unwrap(), 2);
    assert_eq!(
        usage(&svc, &owner, Some(saved.scene_id)).await.total_calls,
        2
    );
    assert_eq!(usage(&svc, &other, None).await.total_calls, 0);
}

#[tokio::test]
async fn continuation_lineage_rejects_cycles_and_replays_saved_drafts_after_restart() {
    let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
        ("A lantern flickered", "length", 10),
        (" as she left.", "stop", 20),
    ]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &endpoint).await;
    let project = project(&svc, "Cycle and replay").await;
    let opening = svc
        .save_scene_draft(draft(&project, 1, "The original manuscript.", None))
        .await
        .unwrap();
    let source = svc.read_entity_by_id(&opening.scene_id).await.unwrap();
    let branch_id = svc
        .repository()
        .active_branch_id_public(&project)
        .await
        .unwrap();
    let first = start(&svc, &project, "Draft the scene.", None).await;
    let parent_id = first.generation_id.unwrap();
    let child = svc
        .continue_generation(continuation(
            Some(&project),
            &first.output,
            Some(parent_id.clone()),
        ))
        .await
        .unwrap();
    let child_id = child.generation_id.unwrap();
    let mut save = draft(
        &project,
        1,
        "A lantern flickered as she left.",
        Some(child_id.clone()),
    );
    save.save_operation = Some(SaveSceneDraftOperation {
        id: "generation-replay".into(),
        branch_id,
        source_revision: source["draft_source_revision"].as_str().unwrap().into(),
    });
    let pool = svc.repository().pool().clone();
    let (parent, child) = (parent_id.clone(), child_id.clone());
    pool.write(move |conn| {
        conn.execute(
            "UPDATE generation_receipt SET parent_generation_id = ?2 WHERE id = ?1",
            [parent, child],
        )
    })
    .await
    .unwrap();

    let resumed = svc
        .continue_generation(continuation(
            Some(&project),
            &save.full_text,
            Some(child_id.clone()),
        ))
        .await;
    assert!(format!("{:#}", resumed.unwrap_err()).contains("cycle"));
    let rejected = svc.save_scene_draft(save.clone()).await;
    assert!(format!("{:#}", rejected.unwrap_err()).contains("cycle"));
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert_eq!(
        svc.repository()
            .get_scene(&opening.scene_id)
            .await
            .unwrap()
            .full_text,
        "The original manuscript."
    );
    assert_eq!(
        usage(&svc, &project, Some(opening.scene_id.clone()))
            .await
            .total_calls,
        0
    );

    let parent = parent_id.clone();
    pool.write(move |conn| conn.execute(
        "UPDATE generation_receipt SET parent_generation_id = NULL, expires_at = 0 WHERE id = ?1", [parent],
    )).await.unwrap();
    drop(pool);
    drop(svc);
    let svc = service(tmp.path(), &endpoint).await;
    assert!(
        svc.repository()
            .get_generation_receipt(&parent_id)
            .await
            .unwrap()
            .is_none(),
        "expired ancestor cannot authorize a new continuation"
    );
    let accepted = svc.save_scene_draft(save.clone()).await.unwrap();
    assert_eq!(accepted.scene_id, opening.scene_id);
    assert_eq!(
        svc.repository()
            .get_scene(&accepted.scene_id)
            .await
            .unwrap()
            .full_text,
        save.full_text
    );

    let pool = svc.repository().pool().clone();
    pool.write(move |conn| {
        conn.execute_batch(
            "UPDATE generation_receipt SET expires_at = 0;
         CREATE TRIGGER lineage_replay_does_not_update_usage BEFORE UPDATE ON model_call
         BEGIN SELECT RAISE(ABORT, 'cannot re-attribute on replay'); END;",
        )
    })
    .await
    .unwrap();
    drop(pool);
    drop(svc);
    let reopened = service(tmp.path(), &endpoint).await;
    let replayed = reopened.save_scene_draft(save).await.unwrap();
    assert_eq!(
        serde_json::to_value(&replayed).unwrap(),
        serde_json::to_value(&accepted).unwrap()
    );
    assert_eq!(
        reopened
            .repository()
            .list_scene_versions(&accepted.scene_id)
            .await
            .unwrap()
            .len(),
        1
    );
    let totals = usage(&reopened, &project, Some(accepted.scene_id)).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 30));
    let totals = usage(&reopened, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 30));
    assert_eq!(provider.join().unwrap(), 2);
}

#[tokio::test]
async fn continuation_lineage_keeps_auxiliary_receipts_separate_on_draft_route() {
    let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
        ("Mara took the stair", "length", 10),
        (" two at a time.", "stop", 20),
        ("Mara took the stair", "length", 80),
        (" in the summary.", "stop", 90),
        ("Mara took the stair", "length", 100),
        (" in the extraction.", "stop", 110),
    ]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &endpoint).await;
    let project = project(&svc, "Auxiliary calls").await;
    let first = start(&svc, &project, "Draft a scene.", None).await;
    let resumed = svc
        .continue_generation(continuation(
            Some(&project),
            &first.output,
            first.generation_id,
        ))
        .await
        .unwrap();
    for template in ["harness.chapter_summary", "harness.scene_extract_decoupled"] {
        let initial = start(&svc, &project, "Call the fallback route.", Some(template)).await;
        let mut request = continuation(Some(&project), &initial.output, initial.generation_id);
        request.prompt_template_id = Some(template.into());
        let auxiliary = svc.continue_generation(request).await.unwrap();
        let other_scope = continuation(
            Some(&project),
            &auxiliary.output,
            auxiliary.generation_id.clone(),
        );
        assert!(svc.continue_generation(other_scope).await.is_err());
        let rejected = svc
            .save_scene_draft(draft(
                &project,
                2,
                "Unrelated draft.",
                auxiliary.generation_id,
            ))
            .await;
        assert!(rejected.is_err(), "{rejected:?}");
    }
    let saved = svc
        .save_scene_draft(draft(
            &project,
            1,
            "Mara took the stair two at a time.",
            resumed.generation_id,
        ))
        .await
        .unwrap();
    let scene_usage = usage(&svc, &project, Some(saved.scene_id)).await;
    let project_usage = usage(&svc, &project, None).await;
    assert_eq!(
        (scene_usage.total_calls, scene_usage.known_input_tokens),
        (2, 30)
    );
    assert_eq!(
        (project_usage.total_calls, project_usage.known_input_tokens),
        (6, 410)
    );
    assert_eq!(requests.lock().unwrap().len(), 6);
    assert_eq!(provider.join().unwrap(), 6);
}

#[tokio::test]
async fn continuation_lineage_reads_a_legacy_exact_receipt_after_migration() {
    use sha2::{Digest, Sha256};

    let (endpoint, requests, provider) =
        spawn_http_capture_server(responses(&[(" at the quay.", "stop", 23)]));
    let tmp = tempfile::tempdir().unwrap();
    let prior = "Mara arrived";
    let prior_id = "model_generation:legacy";
    let call_id = "model_call:legacy";
    let run_id = "authoring_run:legacy";
    {
        let conn = legacy_generation_db(tmp.path()).await;
        let now = chrono::Utc::now();
        let payload = serde_json::json!({
            "id": call_id, "route": "draft", "model_name": "test-model",
            "run_id": run_id, "outcome": "truncated", "elapsed_ms": 1,
            "recorded_at": now.to_rfc3339(),
            "usage": {"input_tokens": 17, "output_tokens": 5}
        });
        conn.execute(
            "INSERT INTO model_call (id, recorded_at, payload, route, run_id)
             VALUES (?1, ?2, ?3, 'draft', ?4)",
            rusqlite::params![call_id, now.timestamp_micros(), payload.to_string(), run_id],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO generation_receipt
             (id, route, agent_id, rating, output_sha256, output_text, created_at, expires_at, model_call_ids)
             VALUES (?1, 'draft', 'test-model', 'general', ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                prior_id, format!("{:x}", Sha256::digest(prior)), prior, now.timestamp_micros(),
                (now + chrono::Duration::hours(1)).timestamp_micros(),
                serde_json::json!([call_id]).to_string(),
            ],
        ).unwrap();
    }

    let svc = service(tmp.path(), &endpoint).await;
    let existing = svc
        .repository()
        .get_generation_receipt(prior_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(existing.output_text, prior);
    assert_eq!(existing.run_id.as_deref(), Some(run_id));
    assert!(existing.parent_generation_id.is_none());

    let mut legacy_request = serde_json::to_value(continuation(None, prior, None)).unwrap();
    assert!(legacy_request.get("parent_generation_id").is_none());
    legacy_request["run_id"] = run_id.into();
    let continued = svc
        .continue_generation(serde_json::from_value(legacy_request).unwrap())
        .await
        .unwrap();
    let project = project(&svc, "Migrated receipt").await;
    let saved = svc
        .save_scene_draft(draft(
            &project,
            1,
            "Mara arrived at the quay.",
            continued.generation_id,
        ))
        .await
        .unwrap();
    drop(svc);

    let svc = service(tmp.path(), &endpoint).await;
    assert_eq!(
        svc.repository()
            .get_scene(&saved.scene_id)
            .await
            .unwrap()
            .full_text,
        "Mara arrived at the quay."
    );
    let scene_usage = usage(&svc, &project, Some(saved.scene_id)).await;
    let project_usage = usage(&svc, &project, None).await;
    assert_eq!(
        (scene_usage.total_calls, scene_usage.known_input_tokens),
        (2, 40)
    );
    assert_eq!(
        (project_usage.total_calls, project_usage.known_input_tokens),
        (2, 40)
    );
    assert!(scene_usage.calls.iter().any(|call| call.id == call_id));
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(provider.join().unwrap(), 1);
}

#[tokio::test]
async fn continuation_lineage_checks_atomic_commit_and_replays_its_attribution() {
    use spindle_core::models::CommitSceneInput;

    let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
        ("Mara held the lantern", "length", 11),
        (" until dawn.", "stop", 19),
    ]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &endpoint).await;
    let owner = project(&svc, "Atomic owner").await;
    let other = project(&svc, "Atomic foreign project").await;
    let first = start(&svc, &owner, "Draft the scene.", None).await;
    let parent = first.generation_id.unwrap();
    let final_turn = svc
        .continue_generation(continuation(
            Some(&owner),
            &first.output,
            Some(parent.clone()),
        ))
        .await
        .unwrap();
    let generation_id = final_turn.generation_id.unwrap();
    let input: CommitSceneInput = serde_json::from_value(serde_json::json!({
        "project_id": owner,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "Mara held the lantern until dawn.",
        "summary": "Mara waited through the night.",
        "content_rating": "general",
        "generation_receipt": generation_id,
        "idempotency_key": "atomic-lineage"
    }))
    .unwrap();
    let mut wrong_project = input.clone();
    wrong_project.project_id = other.clone();
    let rejected = svc.commit_scene(wrong_project).await;
    assert!(rejected.is_err(), "cross-project final claim: {rejected:?}");
    let other_branch = svc
        .repository()
        .active_branch_id_public(&other)
        .await
        .unwrap();
    assert!(
        svc.repository()
            .find_scene_by_natural_key(&other, &other_branch, 1, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    let accepted = svc.commit_scene(input.clone()).await.unwrap();
    let scene_id = accepted.scene_id.clone();
    let scene = svc.repository().get_scene(&scene_id).await.unwrap();
    assert_eq!(scene.full_text, input.full_text);
    let wrong_scene = svc
        .save_scene_draft(draft(&owner, 2, "A different scene.", Some(parent)))
        .await;
    assert!(
        wrong_scene.is_err(),
        "ancestor already belongs to its claimed scene: {wrong_scene:?}"
    );
    let totals = usage(&svc, &owner, Some(scene_id.clone())).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 30));

    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute_batch(
                "UPDATE generation_receipt SET expires_at = 0;
         CREATE TRIGGER atomic_replay_does_not_update_usage BEFORE UPDATE ON model_call
         BEGIN SELECT RAISE(ABORT, 'cannot re-attribute on replay'); END;",
            )
        })
        .await
        .unwrap();
    drop(svc);
    let reopened = service(tmp.path(), &endpoint).await;
    let replay = reopened.commit_scene(input).await.unwrap();
    assert_eq!(replay.scene_id, accepted.scene_id);
    assert!(replay.idempotent_replay);
    assert_eq!(
        reopened
            .repository()
            .get_scene(&scene_id)
            .await
            .unwrap()
            .full_text,
        scene.full_text
    );
    let totals = usage(&reopened, &owner, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 30));
    assert_eq!(requests.lock().unwrap().len(), 2);
    assert_eq!(provider.join().unwrap(), 2);
}

#[tokio::test]
async fn reviewer_generation_scope_survives_run_activation_during_provider_call() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};

    let provider = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", provider.local_addr().unwrap());
    let tmp = tempfile::tempdir().unwrap();
    let svc = std::sync::Arc::new(service(tmp.path(), &endpoint).await);
    let project = project(&svc, "Run promotion during generation").await;
    let branch = svc
        .repository()
        .active_branch_id_public(&project)
        .await
        .unwrap();
    let run_id = "authoring_run:reviewer";
    let start_svc = svc.clone();
    let start_project = project.clone();
    let call =
        tokio::spawn(
            async move { start(&start_svc, &start_project, "Open the latch.", None).await },
        );
    let (mut connection, _) =
        tokio::time::timeout(std::time::Duration::from_secs(15), provider.accept())
            .await
            .unwrap()
            .unwrap();
    let mut request = Vec::new();
    loop {
        let mut bytes = [0_u8; 2048];
        let count = connection.read(&mut bytes).await.unwrap();
        assert!(count > 0);
        request.extend_from_slice(&bytes[..count]);
        let request_text = String::from_utf8_lossy(&request);
        let Some((headers, body)) = request_text.split_once("\r\n\r\n") else {
            continue;
        };
        let size = headers
            .lines()
            .find_map(|line| {
                let (name, value) = line.split_once(':')?;
                name.eq_ignore_ascii_case("content-length")
                    .then(|| value.trim().parse::<usize>().unwrap())
            })
            .unwrap();
        if body.len() >= size {
            break;
        }
    }
    let run_project = project.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "INSERT INTO authoring_run
             (id, project_id, active_branch_id, book_number, start_chapter, end_chapter,
              checkpoint_interval, last_checkpoint_end_chapter, artifacts_dir,
              editorial_directives, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, 1, 1, 1, 1, 0, '.', '[]', 'active', 1, 1)",
                rusqlite::params![run_id, run_project, branch],
            )
        })
        .await
        .unwrap();
    let (_, body) = responses(&[("One short fragment", "length", 17)])
        .pop()
        .unwrap();
    connection.write_all(format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
        body.len()
    ).as_bytes()).await.unwrap();
    connection.shutdown().await.unwrap();
    let completed = call.await.unwrap();
    let receipt = svc
        .repository()
        .get_generation_receipt(&completed.generation_id.unwrap())
        .await
        .unwrap()
        .unwrap();
    let usage = usage(&svc, &project, None).await;
    assert_eq!((usage.total_calls, usage.known_input_tokens), (1, 17));
    assert_eq!(receipt.model_call_ids, [usage.calls[0].id.clone()]);
    assert_eq!(
        receipt.run_id, usage.calls[0].run_id,
        "the receipt and its own durable call must agree on run scope"
    );
}

#[tokio::test]
async fn reviewer_legacy_foreign_hash_collision_does_not_block_valid_continuation_save() {
    use sha2::{Digest, Sha256};

    let (endpoint, requests, provider) =
        spawn_http_capture_server(responses(&[(" at the quay.", "stop", 23)]));
    let tmp = tempfile::tempdir().unwrap();
    let prior = "Mara arrived";
    let prior_id = "model_generation:reviewer_legacy";
    let clean_call = "model_call:reviewer_producing";
    let foreign_call = "model_call:reviewer_foreign_exact_output";
    let run_id = "authoring_run:legacy";
    {
        let conn = legacy_generation_db(tmp.path()).await;
        let now = chrono::Utc::now();
        for (id, project, run, tokens) in [
            (foreign_call, Some("project:foreign"), None, 99),
            (clean_call, None, Some(run_id), 17),
        ] {
            let payload = serde_json::json!({
                "id": id, "route": "draft", "model_name": "test-model",
                "run_id": run, "project_id": project, "outcome": "truncated", "elapsed_ms": 1,
                "recorded_at": now.to_rfc3339(),
                "usage": {"input_tokens": tokens, "output_tokens": 5}
            });
            conn.execute(
                "INSERT INTO model_call (id, recorded_at, payload, route, project_id, run_id)
                 VALUES (?1, ?2, ?3, 'draft', ?4, ?5)",
                rusqlite::params![
                    id,
                    now.timestamp_micros(),
                    payload.to_string(),
                    project,
                    run
                ],
            )
            .unwrap();
        }
        conn.execute(
            "INSERT INTO generation_receipt
             (id, route, agent_id, rating, output_sha256, output_text, created_at, expires_at, model_call_ids)
             VALUES (?1, 'draft', 'test-model', 'general', ?2, ?3, ?4, ?5, ?6)",
            rusqlite::params![
                prior_id, format!("{:x}", Sha256::digest(prior)), prior, now.timestamp_micros(),
                (now + chrono::Duration::hours(1)).timestamp_micros(),
                serde_json::json!([foreign_call, clean_call]).to_string(),
            ],
        ).unwrap();
    }
    let svc = service(tmp.path(), &endpoint).await;
    let mut next = continuation(None, prior, Some(prior_id.into()));
    next.run_id = Some(run_id.into());
    let continued = svc.continue_generation(next).await.unwrap();
    assert_eq!(provider.join().unwrap(), 1);
    assert_eq!(requests.lock().unwrap().len(), 1);
    let project = project(&svc, "Legitimate manuscript").await;
    let saved = svc
        .save_scene_draft(draft(
            &project,
            1,
            "Mara arrived at the quay.",
            continued.generation_id,
        ))
        .await
        .expect("a historical foreign exact-output match must not strand a valid manuscript");
    assert_eq!(
        svc.repository()
            .get_scene(&saved.scene_id)
            .await
            .unwrap()
            .full_text,
        "Mara arrived at the quay."
    );
    let totals = usage(&svc, &project, Some(saved.scene_id)).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 40));
    let foreign: (Option<String>, Option<String>) = svc
        .repository()
        .pool()
        .read(move |conn| {
            conn.query_row(
                "SELECT project_id, scene_id FROM model_call WHERE id = ?1",
                [foreign_call],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .await
        .unwrap();
    assert_eq!(foreign, (Some("project:foreign".into()), None));
    let owner = usage(&svc, &project, None).await;
    assert_eq!((owner.total_calls, owner.known_input_tokens), (2, 40));
    let foreign_totals: (u64, u64) = svc
        .repository()
        .pool()
        .read(|conn| {
            conn.query_row(
                "SELECT count(*), sum(json_extract(payload, '$.usage.input_tokens'))
             FROM model_call WHERE project_id = 'project:foreign'",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
        })
        .await
        .unwrap();
    assert_eq!(foreign_totals, (1, 99));
}

#[tokio::test]
async fn reviewer_truncated_revision_can_be_continued_after_draft_agent_change() {
    use spindle_core::models::{ConfigureAgentsInput, ReviseGenerationInput};

    let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
        ("The narrow stair", "length", 10),
        ("She reached for", "length", 20),
        (" the iron rail.", "stop", 30),
    ]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &endpoint).await;
    let project = project(&svc, "Revision after draft route change").await;
    let original = start(&svc, &project, "Draft a scene.", None).await;
    activate_generation_test_run(&svc, &project, "authoring_run:after_revision_source").await;
    let config = tmp.path().join("reviewer_agent.toml");
    std::fs::write(
        &config,
        format!(
            r#"
[health_check]
enabled = false

[[agents]]
id = "reviewer-revision-agent"
name = "Reviewer fixture"
provider = "openai-compatible"
endpoint = "{endpoint}"
model = "test-model"
ratings = ["general"]

[[routing]]
route = "draft"
agent = "reviewer-revision-agent"
"#
        ),
    )
    .unwrap();
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config.to_str().unwrap().into()),
    })
    .unwrap();
    let revision = svc
        .revise_generation(ReviseGenerationInput {
            generation_id: original.generation_id.unwrap(),
            edit_instructions: "Use a different opening sentence.".into(),
            context: None,
        })
        .await
        .unwrap();
    assert!(revision.truncated);
    assert_eq!(
        revision.generation_agent_id.as_deref(),
        Some("reviewer-revision-agent")
    );
    let continued = svc
        .continue_generation(continuation(
            Some(&project),
            &revision.output,
            revision.generation_id,
        ))
        .await
        .unwrap();
    assert_eq!(provider.join().unwrap(), 3);
    assert_eq!(requests.lock().unwrap().len(), 3);
    let request = draft(
        &project,
        1,
        "She reached for the iron rail.",
        continued.generation_id,
    );
    let saved = svc
        .save_scene_draft(request.clone())
        .await
        .expect("the old revision source has its own producing agent");
    let totals = usage(&svc, &project, Some(saved.scene_id.clone())).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (3, 60));
    assert!(totals.calls.iter().all(|call| call.run_id.is_none()));
    let used_calls: std::collections::BTreeMap<_, _> = totals
        .calls
        .into_iter()
        .map(|call| {
            (
                call.id,
                (
                    call.model_name.unwrap(),
                    call.usage.unwrap().input_tokens.unwrap(),
                ),
            )
        })
        .collect();
    let mut producing_agents: Vec<_> = used_calls.values().cloned().collect();
    producing_agents.sort_unstable_by_key(|(_, tokens)| *tokens);
    assert_eq!(
        producing_agents,
        [
            ("test-model".into(), 10),
            ("reviewer-revision-agent".into(), 20),
            ("reviewer-revision-agent".into(), 30),
        ]
    );

    drop(svc);
    let reopened = service(tmp.path(), &endpoint).await;
    let replay = reopened.save_scene_draft(request).await.unwrap();
    assert_eq!(saved.scene_id, replay.scene_id);
    assert_eq!(
        reopened
            .repository()
            .get_scene(&saved.scene_id)
            .await
            .unwrap()
            .full_text,
        "She reached for the iron rail."
    );
    for scene in [Some(saved.scene_id), None] {
        let totals = usage(&reopened, &project, scene).await;
        assert_eq!((totals.total_calls, totals.known_input_tokens), (3, 60));
        let replayed_calls = totals
            .calls
            .into_iter()
            .map(|call| {
                (
                    call.id,
                    (
                        call.model_name.unwrap(),
                        call.usage.unwrap().input_tokens.unwrap(),
                    ),
                )
            })
            .collect::<std::collections::BTreeMap<_, _>>();
        assert_eq!(replayed_calls, used_calls);
    }
    assert_eq!(requests.lock().unwrap().len(), 3);
}

pub(super) async fn activate_generation_test_run(
    svc: &SqliteSpindleService,
    project_id: &str,
    id: &str,
) {
    let branch = svc
        .repository()
        .active_branch_id_public(project_id)
        .await
        .unwrap();
    let project = project_id.to_owned();
    let id = id.to_owned();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE authoring_run SET status = 'paused' WHERE project_id = ?1",
                [&project],
            )?;
            conn.execute(
                "INSERT INTO authoring_run
             (id, project_id, active_branch_id, book_number, start_chapter, end_chapter,
              checkpoint_interval, last_checkpoint_end_chapter, artifacts_dir,
              editorial_directives, status, created_at, updated_at)
             VALUES (?1, ?2, ?3, 1, 1, 1, 1, 0, '.', '[]', 'active', 1, 1)",
                rusqlite::params![id, project, branch],
            )?;
            Ok(())
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn reviewer_continuation_keeps_parent_run_after_the_active_run_changes() {
    for original_run in [None, Some("authoring_run:original")] {
        let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
            ("She held the", "length", 12),
            (" lantern.", "stop", 18),
        ]));
        let temp = tempfile::tempdir().unwrap();
        let svc = service(temp.path(), &endpoint).await;
        let project = project(&svc, "Parent run scope survives activation").await;
        if let Some(id) = original_run {
            activate_generation_test_run(&svc, &project, id).await;
        }
        let first = start(&svc, &project, "Draft the scene.", None).await;
        activate_generation_test_run(&svc, &project, "authoring_run:new_active").await;
        let second = svc
            .continue_generation(continuation(
                Some(&project),
                &first.output,
                first.generation_id,
            ))
            .await
            .expect("omitting the run preserves the explicit parent's dispatched scope");
        let receipt = svc
            .repository()
            .get_generation_receipt(&second.generation_id.unwrap())
            .await
            .unwrap()
            .unwrap();
        assert_eq!(receipt.run_id.as_deref(), original_run);
        let totals = usage(&svc, &project, None).await;
        assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 30));
        assert!(
            totals
                .calls
                .iter()
                .all(|call| call.run_id.as_deref() == original_run)
        );
        assert_eq!(requests.lock().unwrap().len(), 2);
        assert_eq!(provider.join().unwrap(), 2);
    }
}

#[tokio::test]
async fn reviewer_continuation_rejects_a_new_explicit_run_before_dispatch() {
    let (endpoint, requests, _provider) = spawn_http_capture_server(responses(&[
        ("She held the", "length", 12),
        (" lantern.", "stop", 18),
    ]));
    let temp = tempfile::tempdir().unwrap();
    let svc = service(temp.path(), &endpoint).await;
    let project = project(&svc, "Reject explicit run reassignment").await;
    let first = start(&svc, &project, "Draft the scene.", None).await;
    activate_generation_test_run(&svc, &project, "authoring_run:new_active").await;
    let mut next = continuation(Some(&project), &first.output, first.generation_id);
    next.run_id = Some("authoring_run:new_active".into());
    assert!(svc.continue_generation(next).await.is_err());
    assert_eq!(requests.lock().unwrap().len(), 1);
    let totals = usage(&svc, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (1, 12));
    assert!(totals.calls[0].run_id.is_none());
}

#[tokio::test]
async fn reviewer_legacy_lineage_keeps_only_corroborated_ancestors_on_upgrade() {
    for duplicate_at in [0, 2] {
        check_legacy_history_at_tail_creation(duplicate_at, false).await;
    }
}

#[tokio::test]
async fn legacy_lineage_preserves_sources_with_duplicates_created_later() {
    check_legacy_history_at_tail_creation(4, true).await;
}

#[tokio::test]
async fn legacy_lineage_treats_duplicate_creation_at_the_same_timestamp_as_ambiguous() {
    for duplicate_at in [1, 3] {
        check_legacy_history_at_tail_creation(duplicate_at, false).await;
    }
}

async fn check_legacy_history_at_tail_creation(
    duplicate_order: i64,
    includes_matching_source: bool,
) {
    use sha2::{Digest, Sha256};

    let (endpoint, requests, provider) =
        spawn_http_capture_server(responses(&[(" and listened.", "stop", 13)]));
    let temp = tempfile::tempdir().unwrap();
    let prior = "Mara entered the room";
    let prior_id = "model_generation:legacy_tail";
    let producing = "model_call:producing";
    let corroborated = "model_call:corroborated";
    let ambiguous = "model_call:ambiguous";
    let duplicate = "model_call:duplicate";
    let unowned = "model_call:unowned";
    {
        let conn = legacy_generation_db(temp.path()).await;
        let now = chrono::Utc::now();
        for (id, tokens) in [
            (corroborated, 7),
            (producing, 11),
            (ambiguous, 70),
            (duplicate, 80),
            (unowned, 90),
        ] {
            let payload = serde_json::json!({
                "id": id, "route": "draft", "model_name": "test-model",
                "outcome": "truncated", "elapsed_ms": 1, "recorded_at": now.to_rfc3339(),
                "usage": {"input_tokens": tokens, "output_tokens": 5}
            });
            conn.execute(
                "INSERT INTO model_call (id, recorded_at, payload, route, context_packet_hash)
                 VALUES (?1, ?2, ?3, 'draft', 'fixture-prompt-packet')",
                rusqlite::params![id, now.timestamp_micros() - 10, payload.to_string()],
            )
            .unwrap();
        }
        for (id, text, ids, chronological_order) in [
            (
                "model_generation:corroborated",
                "Mara",
                vec![corroborated],
                0,
            ),
            (
                "model_generation:ambiguous",
                "Mara entered",
                vec![ambiguous],
                1,
            ),
            (
                "model_generation:duplicate",
                "Mara entered",
                vec![duplicate],
                duplicate_order,
            ),
            (
                prior_id,
                prior,
                vec![corroborated, ambiguous, unowned, producing],
                3,
            ),
        ] {
            conn.execute(
                "INSERT INTO generation_receipt
                 (id, route, agent_id, rating, output_sha256, output_text, created_at, expires_at, model_call_ids)
                 VALUES (?1, 'draft', 'test-model', 'general', ?2, ?3, ?4, ?5, ?6)",
                rusqlite::params![
                    id, format!("{:x}", Sha256::digest(text)), text, now.timestamp_micros() + chronological_order,
                    (now + chrono::Duration::hours(1)).timestamp_micros(), serde_json::json!(ids).to_string(),
                ],
            ).unwrap();
        }
    }
    let svc = service(temp.path(), &endpoint).await;
    let child = svc
        .continue_generation(continuation(None, prior, Some(prior_id.into())))
        .await
        .unwrap();
    let project = project(&svc, "Corroborated history").await;
    let saved = svc
        .save_scene_draft(draft(
            &project,
            1,
            "Mara entered the room and listened.",
            child.generation_id,
        ))
        .await
        .unwrap();
    let scene = svc.repository().get_scene(&saved.scene_id).await.unwrap();
    assert_eq!(scene.full_text, "Mara entered the room and listened.");
    let totals = usage(&svc, &project, Some(saved.scene_id)).await;
    assert_eq!(
        (totals.total_calls, totals.known_input_tokens),
        if includes_matching_source {
            (4, 101)
        } else {
            (3, 31)
        },
    );
    assert_eq!(
        totals.calls.iter().any(|call| call.id == ambiguous),
        includes_matching_source,
    );
    assert!(totals.calls.iter().any(|call| call.id == corroborated));
    assert!(totals.calls.iter().any(|call| call.id == producing));
    let rows = svc
        .repository()
        .pool()
        .read(move |conn| {
            conn.query_row(
                "SELECT count(*) FROM model_call WHERE id IN (?1, ?2, ?3)
             AND project_id IS NULL AND scene_id IS NULL",
                rusqlite::params![ambiguous, duplicate, unowned],
                |row| row.get::<_, u32>(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(
        rows,
        if includes_matching_source { 2 } else { 3 },
        "ambiguous attribution does not change the original usage records"
    );
    assert_eq!(requests.lock().unwrap().len(), 1);
    assert_eq!(provider.join().unwrap(), 1);
}

#[tokio::test]
async fn reviewer_round1_revision_retains_source_authorized_before_dispatch() {
    use spindle_core::models::ReviseGenerationInput;

    let initial = spawn_http_capture_server(responses(&[("Original prose", "length", 17)]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &initial.0).await;
    let project = project(&svc, "Revision source expires during dispatch").await;
    let original = start(&svc, &project, "Draft the scene.", None).await;
    assert_eq!(initial.2.join().unwrap(), 1);
    let source_id = original.generation_id.unwrap();
    drop(svc);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let svc = std::sync::Arc::new(service(tmp.path(), &endpoint).await);
    let dispatch_svc = svc.clone();
    let dispatch_id = source_id.clone();
    let revision = tokio::spawn(async move {
        dispatch_svc
            .revise_generation(ReviseGenerationInput {
                generation_id: dispatch_id,
                edit_instructions: "Rewrite the opening.".into(),
                context: None,
            })
            .await
    });
    let connection = read_blocked_generation_request(&listener).await;
    let expired_source = source_id.clone();
    let edited = svc
        .repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE generation_receipt SET expires_at = 0 WHERE id = ?1",
                [expired_source],
            )
        })
        .await
        .unwrap();
    assert_eq!(edited, 1);
    let scavenger = service(tmp.path(), &endpoint).await;
    assert!(
        scavenger
            .repository()
            .get_generation_receipt(&source_id)
            .await
            .unwrap()
            .is_none()
    );
    finish_blocked_generation_request(connection, "Revised prose", 23).await;
    let result = revision.await.unwrap();
    let totals = usage(&svc, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 40));
    let revision =
        result.expect("a paid revision authorized before dispatch still returns a receipt");
    assert_eq!(revision.output, "Revised prose");
    assert!(revision.generation_id.is_some());
    let saved = scavenger
        .save_scene_draft(draft(&project, 1, "Revised prose", revision.generation_id))
        .await
        .unwrap();
    let stored = scavenger
        .repository()
        .get_scene(&saved.scene_id)
        .await
        .unwrap();
    assert_eq!(stored.full_text, "Revised prose");
    let scene = usage(&scavenger, &project, Some(saved.scene_id)).await;
    assert_eq!((scene.total_calls, scene.known_input_tokens), (2, 40));
}

async fn read_blocked_generation_request(
    listener: &tokio::net::TcpListener,
) -> tokio::net::TcpStream {
    let (mut connection, _) =
        tokio::time::timeout(std::time::Duration::from_secs(15), listener.accept())
            .await
            .unwrap()
            .unwrap();
    read_generation_request(&mut connection).await;
    connection
}

pub(super) async fn read_generation_request(
    connection: &mut (impl tokio::io::AsyncRead + Unpin),
) -> String {
    use tokio::io::AsyncReadExt;

    let mut request = Vec::new();
    loop {
        let mut bytes = [0; 2048];
        let count = connection.read(&mut bytes).await.unwrap();
        assert!(count > 0);
        request.extend_from_slice(&bytes[..count]);
        let Some(header_end) = request.windows(4).position(|bytes| bytes == b"\r\n\r\n") else {
            continue;
        };
        let headers = std::str::from_utf8(&request[..header_end]).unwrap();
        let fields = headers
            .lines()
            .skip(1)
            .filter_map(|line| line.split_once(':'));
        assert!(
            !fields
                .clone()
                .any(|(name, _)| name.eq_ignore_ascii_case("transfer-encoding")),
            "generation fixture does not support Transfer-Encoding"
        );
        let mut lengths = fields.filter(|(name, _)| name.eq_ignore_ascii_case("content-length"));
        let (_, value) = lengths
            .next()
            .expect("generation fixture requires Content-Length");
        assert!(
            lengths.next().is_none(),
            "generation fixture requires one Content-Length"
        );
        let length = value.trim().parse::<usize>().expect("valid Content-Length");
        let body = &request[header_end + 4..];
        if body.len() >= length {
            return std::str::from_utf8(&body[..length]).unwrap().to_owned();
        }
    }
}

#[tokio::test]
async fn generation_request_reader_waits_for_all_content_length_bytes() {
    use tokio::io::{AsyncWriteExt, duplex};

    let (mut client, mut provider) = duplex(256);
    client
        .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nContent-Length: 3\r\n\r\n")
        .await
        .unwrap();
    let body = "€".as_bytes();
    client.write_all(&body[..1]).await.unwrap();

    let mut reading = std::pin::pin!(read_generation_request(&mut provider));
    assert!(
        futures_util::poll!(reading.as_mut()).is_pending(),
        "a partial UTF-8 character must not complete a fixed-length delivery"
    );
    client.write_all(&body[1..]).await.unwrap();
    assert_eq!(reading.await, "€");
}

#[tokio::test]
#[should_panic(expected = "generation fixture does not support Transfer-Encoding")]
async fn generation_request_reader_rejects_chunked_framing() {
    use tokio::io::{AsyncWriteExt, duplex};

    let (mut client, mut provider) = duplex(256);
    client
        .write_all(b"POST /v1/chat/completions HTTP/1.1\r\nTransfer-Encoding: chunked\r\n\r\n")
        .await
        .unwrap();

    read_generation_request(&mut provider).await;
}

async fn finish_blocked_generation_request(
    mut connection: tokio::net::TcpStream,
    output: &str,
    tokens: u32,
) {
    use tokio::io::AsyncWriteExt;

    let (_, body) = responses(&[(output, "stop", tokens)]).pop().unwrap();
    connection.write_all(format!(
        "HTTP/1.1 200 OK\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}", body.len(),
    ).as_bytes()).await.unwrap();
    connection.shutdown().await.unwrap();
}

async fn generation_hold_count(svc: &SqliteSpindleService, parent: &str) -> u32 {
    let parent = parent.to_owned();
    svc.repository()
        .pool()
        .read(move |conn| {
            conn.query_row(
                "SELECT count(*) FROM generation_dispatch_hold WHERE parent_generation_id = ?1",
                [parent],
                |row| row.get(0),
            )
        })
        .await
        .unwrap()
}

#[tokio::test]
async fn concurrent_continuations_keep_separate_admissions_through_expiry_and_scavenging() {
    use spindle_core::models::ReviseGenerationInput;

    let (endpoint, requests, initial) =
        spawn_http_capture_server(responses(&[("Original prose", "length", 17)]));
    let temp = tempfile::tempdir().unwrap();
    let svc = service(temp.path(), &endpoint).await;
    let project = project(&svc, "Concurrent continuation across expiry").await;
    let original = start(&svc, &project, "Draft the scene.", None).await;
    let source_id = original.generation_id.unwrap();
    assert_eq!(initial.join().unwrap(), 1);
    assert_eq!(requests.lock().unwrap().len(), 1);
    drop(svc);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let svc = std::sync::Arc::new(service(temp.path(), &endpoint).await);
    let other_process = service(temp.path(), &endpoint).await;
    let next = continuation(Some(&project), &original.output, Some(source_id.clone()));

    let (first, first_wire) = {
        let svc = svc.clone();
        let next = next.clone();
        let task = tokio::spawn(async move { svc.continue_generation(next).await });
        (task, read_blocked_generation_request(&listener).await)
    };
    let (second, second_wire) = {
        let svc = svc.clone();
        let next = next.clone();
        let task = tokio::spawn(async move { svc.continue_generation(next).await });
        (task, read_blocked_generation_request(&listener).await)
    };

    assert_eq!(generation_hold_count(&other_process, &source_id).await, 2);
    let parent = source_id.clone();
    other_process
        .repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE generation_receipt SET expires_at = 0 WHERE id = ?1",
                [parent],
            )
        })
        .await
        .unwrap();
    assert!(
        other_process
            .repository()
            .get_generation_receipt(&source_id)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            other_process.continue_generation(next),
        )
        .await
        .expect("an expired source is refused before dispatch")
        .is_err()
    );
    assert!(
        tokio::time::timeout(
            std::time::Duration::from_secs(2),
            other_process.revise_generation(ReviseGenerationInput {
                generation_id: source_id.clone(),
                edit_instructions: "Rewrite it.".into(),
                context: None,
            }),
        )
        .await
        .expect("an expired source may not authorize a new revision")
        .is_err()
    );

    finish_blocked_generation_request(first_wire, " ends early.", 19).await;
    let first = first
        .await
        .unwrap()
        .expect("the first admitted continuation returns its paid output");
    assert_eq!(first.output, " ends early.");
    assert_eq!(generation_hold_count(&other_process, &source_id).await, 1);
    let first_id = first.generation_id.unwrap();
    other_process
        .repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE generation_receipt SET expires_at = 0 WHERE id = ?1",
                [first_id],
            )
        })
        .await
        .unwrap();
    assert!(
        other_process
            .repository()
            .get_generation_receipt(&source_id)
            .await
            .unwrap()
            .is_none()
    );

    finish_blocked_generation_request(second_wire, " keeps going.", 23).await;
    let second = second
        .await
        .unwrap()
        .expect("the other admission survives the first dispatch's completion");
    assert_eq!(second.output, " keeps going.");
    assert_eq!(generation_hold_count(&other_process, &source_id).await, 0);
    let second_id = second.generation_id.unwrap();
    let saved = other_process
        .save_scene_draft(draft(
            &project,
            1,
            "Original prose keeps going.",
            Some(second_id),
        ))
        .await
        .unwrap();
    let totals = usage(&other_process, &project, Some(saved.scene_id)).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 40));
    let totals = usage(&other_process, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (3, 59));
}

#[tokio::test]
async fn scavenging_recovers_an_abandoned_generation_lease_without_renewing_the_source() {
    let (endpoint, requests, initial) =
        spawn_http_capture_server(responses(&[("Original prose", "length", 17)]));
    let temp = tempfile::tempdir().unwrap();
    let svc = service(temp.path(), &endpoint).await;
    let project = project(&svc, "Abandoned generation dispatch").await;
    let original = start(&svc, &project, "Draft the scene.", None).await;
    let source_id = original.generation_id.unwrap();
    assert_eq!(initial.join().unwrap(), 1);
    assert_eq!(requests.lock().unwrap().len(), 1);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let svc = service(temp.path(), &endpoint).await;
    let next = continuation(Some(&project), &original.output, Some(source_id.clone()));
    let provider_call = tokio::spawn(async move { svc.continue_generation(next).await });
    let _wire = read_blocked_generation_request(&listener).await;

    let scavenger = service(temp.path(), &endpoint).await;
    let held_id = source_id.clone();
    let aged = scavenger.repository().pool().write(move |conn| {
        let source = conn.execute("UPDATE generation_receipt SET expires_at = 0 WHERE id = ?1", [&held_id])?;
        // Simulate a stopped process that missed the renewal deadline.
        let hold = conn.execute(
            "UPDATE generation_dispatch_hold SET lease_expires_at = 0 WHERE parent_generation_id = ?1",
            [&held_id],
        )?;
        Ok((source, hold))
    }).await.unwrap();
    assert_eq!(
        aged,
        (1, 1),
        "the provider request has a durable, source-specific hold"
    );
    assert!(
        scavenger
            .repository()
            .get_generation_receipt(&source_id)
            .await
            .unwrap()
            .is_none()
    );
    let remaining = scavenger
        .repository()
        .pool()
        .read(move |conn| {
            conn.query_row(
                "SELECT
                 (SELECT count(*) FROM generation_dispatch_hold),
                 (SELECT count(*) FROM generation_receipt WHERE id = ?1),
                 (SELECT count(*) FROM pragma_foreign_key_check)",
                [source_id],
                |row| {
                    Ok((
                        row.get::<_, usize>(0)?,
                        row.get::<_, usize>(1)?,
                        row.get::<_, usize>(2)?,
                    ))
                },
            )
        })
        .await
        .unwrap();
    assert_eq!(remaining, (0, 0, 0));
    provider_call.abort();
    assert!(provider_call.await.unwrap_err().is_cancelled());
    let totals = usage(&scavenger, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (1, 17));
}

#[tokio::test]
async fn review2_expired_hold_with_live_source_keeps_paid_revision() {
    use spindle_core::models::ReviseGenerationInput;

    let initial = spawn_http_capture_server(responses(&[("Original prose", "length", 17)]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &initial.0).await;
    let project = project(&svc, "Live source with interrupted lease renewal").await;
    let original = start(&svc, &project, "Draft the scene.", None).await;
    assert_eq!(initial.2.join().unwrap(), 1);
    let source_id = original.generation_id.unwrap();
    drop(svc);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let svc = service(tmp.path(), &endpoint).await;
    let scavenger = service(tmp.path(), &endpoint).await;
    let dispatch_id = source_id.clone();
    let revision = tokio::spawn(async move {
        svc.revise_generation(ReviseGenerationInput {
            generation_id: dispatch_id,
            edit_instructions: "Rewrite the opening.".into(),
            context: None,
        })
        .await
    });
    let connection = read_blocked_generation_request(&listener).await;
    let aged_id = source_id.clone();
    assert_eq!(
        scavenger.repository().pool().write(move |conn| conn.execute(
            "UPDATE generation_dispatch_hold SET lease_expires_at = 0 WHERE parent_generation_id = ?1",
            [aged_id],
        )).await.unwrap(),
        1,
    );
    assert!(
        scavenger
            .repository()
            .get_generation_receipt(&source_id)
            .await
            .unwrap()
            .is_some()
    );
    assert_eq!(generation_hold_count(&scavenger, &source_id).await, 0);
    finish_blocked_generation_request(connection, "Revised prose", 23).await;

    let result = revision.await.unwrap();
    let totals = usage(&scavenger, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 40));
    let revision = result.expect("the billed revision still has a live authorized source");
    let saved = scavenger
        .save_scene_draft(draft(&project, 1, "Revised prose", revision.generation_id))
        .await
        .unwrap();
    let scene = scavenger
        .repository()
        .get_scene(&saved.scene_id)
        .await
        .unwrap();
    assert_eq!(scene.full_text, "Revised prose");
    let totals = usage(&scavenger, &project, Some(saved.scene_id)).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (2, 40));
}

#[tokio::test]
async fn review2_cancelled_dispatch_releases_hold_without_a_second_call() {
    let initial = spawn_http_capture_server(responses(&[("Original prose", "length", 17)]));
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &initial.0).await;
    let project = project(&svc, "Dispatch cancellation releases its own hold").await;
    let original = start(&svc, &project, "Draft the scene.", None).await;
    assert_eq!(initial.2.join().unwrap(), 1);
    let source_id = original.generation_id.unwrap();
    drop(svc);

    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let svc = service(tmp.path(), &endpoint).await;
    let scavenger = service(tmp.path(), &endpoint).await;
    let next = continuation(Some(&project), &original.output, Some(source_id.clone()));
    let dispatch = tokio::spawn(async move { svc.continue_generation(next).await });
    let _connection = read_blocked_generation_request(&listener).await;
    assert_eq!(generation_hold_count(&scavenger, &source_id).await, 1);
    dispatch.abort();
    assert!(dispatch.await.unwrap_err().is_cancelled());
    tokio::time::timeout(std::time::Duration::from_secs(5), async {
        while generation_hold_count(&scavenger, &source_id).await != 0 {
            tokio::task::yield_now().await;
        }
    })
    .await
    .expect("cancellation promptly releases the unexpired hold");

    assert!(
        scavenger
            .repository()
            .get_generation_receipt(&source_id)
            .await
            .unwrap()
            .is_some()
    );
    let totals = usage(&scavenger, &project, None).await;
    assert_eq!((totals.total_calls, totals.known_input_tokens), (1, 17));
}

#[tokio::test]
async fn review3_lease_loss_preserves_only_the_original_live_continuation_source() {
    for interruption in ["live", "expired", "changed_ancestor", "wrong_hold_source"] {
        let (endpoint, requests, provider) = spawn_http_capture_server(responses(&[
            ("Original prose", "length", 17),
            (" in flight", "length", 19),
        ]));
        let temp = tempfile::tempdir().unwrap();
        let svc = service(temp.path(), &endpoint).await;
        let project = project(&svc, "A continuation after dispatch lease loss").await;
        let first = start(&svc, &project, "Draft the scene.", None).await;
        let root = first.generation_id.unwrap();
        let child = svc
            .continue_generation(continuation(
                Some(&project),
                &first.output,
                Some(root.clone()),
            ))
            .await
            .unwrap()
            .generation_id
            .unwrap();
        assert_eq!(provider.join().unwrap(), 2);
        assert_eq!(requests.lock().unwrap().len(), 2);
        drop(svc);

        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
        let dispatcher = service(temp.path(), &endpoint).await;
        let scavenger = service(temp.path(), &endpoint).await;
        let (source, prior) = if interruption == "expired" {
            (root.clone(), "Original prose")
        } else {
            (child.clone(), "Original prose in flight")
        };
        let request = continuation(Some(&project), prior, Some(source.clone()));
        let pending = tokio::spawn(async move { dispatcher.continue_generation(request).await });
        let connection = read_blocked_generation_request(&listener).await;
        let (held_source, original_root) = (source.clone(), root.clone());
        scavenger.repository().pool().write(move |conn| {
            if interruption == "wrong_hold_source" {
                assert_eq!(conn.execute(
                    "UPDATE generation_dispatch_hold SET parent_generation_id = ?2
                     WHERE parent_generation_id = ?1", [&held_source, &original_root],
                )?, 1);
                return Ok(());
            }
            assert_eq!(conn.execute(
                "UPDATE generation_dispatch_hold SET lease_expires_at = 0 WHERE parent_generation_id = ?1",
                [&held_source],
            )?, 1);
            if interruption == "expired" {
                conn.execute("UPDATE generation_receipt SET expires_at = 0 WHERE id = ?1", [&original_root])?;
            } else if interruption == "changed_ancestor" {
                conn.execute("UPDATE generation_receipt SET output_text = 'Replaced prose' WHERE id = ?1", [&original_root])?;
            }
            Ok(())
        }).await.unwrap();
        let found = scavenger
            .repository()
            .get_generation_receipt(&source)
            .await
            .unwrap();
        assert_eq!(found.is_some(), interruption != "expired");
        assert_eq!(generation_hold_count(&scavenger, &source).await, 0);
        if interruption == "expired" {
            let retained = scavenger
                .repository()
                .pool()
                .read(move |conn| {
                    conn.query_row(
                        "SELECT count(*) FROM generation_receipt WHERE id = ?1",
                        [root],
                        |row| row.get::<_, u32>(0),
                    )
                })
                .await
                .unwrap();
            assert_eq!(
                retained, 1,
                "the active descendant retains the expired source metadata"
            );
        }

        let saved = if interruption == "live" {
            Some(
                scavenger
                    .save_scene_draft(draft(&project, 1, prior, Some(child)))
                    .await
                    .unwrap(),
            )
        } else {
            None
        };
        finish_blocked_generation_request(connection, " and landing.", 23).await;
        let outcome = pending.await.unwrap();
        let totals = usage(&scavenger, &project, None).await;
        assert_eq!((totals.total_calls, totals.known_input_tokens), (3, 59));
        if let Some(saved) = saved {
            let published = outcome.expect("the live continuation still has its admitted ancestry");
            assert_eq!(published.output, " and landing.");
            let completed = scavenger
                .save_scene_draft(draft(
                    &project,
                    1,
                    "Original prose in flight and landing.",
                    published.generation_id,
                ))
                .await
                .unwrap();
            assert_eq!(completed.scene_id, saved.scene_id);
            let totals = usage(&scavenger, &project, Some(completed.scene_id)).await;
            assert_eq!((totals.total_calls, totals.known_input_tokens), (3, 59));
        } else {
            assert!(outcome.is_err(), "{interruption}: {outcome:?}");
            let receipts = scavenger
                .repository()
                .pool()
                .read(|conn| {
                    conn.query_row("SELECT count(*) FROM generation_receipt", [], |row| {
                        row.get::<_, u32>(0)
                    })
                })
                .await
                .unwrap();
            assert_eq!(receipts, 2, "{interruption} must leave no descendant");
        }
    }
}
