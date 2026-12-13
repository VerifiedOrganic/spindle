//! The same position in two books can reach different recovery boundaries.
use super::*;
use crate::tools::{ToolRouter, ToolSerializationState};
use spindle_core::models::{ConfigureAgentsInput, RunDualPersonaReviewInput};

const OLD: &str = "Mara tried the iron key and waited on the steps.";
const FIRST: &str = "Mara tried the brass key and opened the north gate.";
const SECOND: &str = "Soren found a lamp and lit the bridge.";

// Count actual model dispatches between boundaries. This project has a
// declared genre, so each round asks all three personas exactly once.
fn record_reviews(fx: &MiningRunFixture) -> impl Fn(&[(&str, usize)]) + use<> {
    use spindle_adapters::ai::DispatchRecord;

    const PERSONAS: [&str; 3] = [
        "literary critic reviewing",
        "craft technician reviewing",
        "TARGET READER",
    ];
    let log = fx
        .svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    move |expected| {
        let mut calls = Vec::new();
        for record in std::mem::take(&mut *log.lock().unwrap()) {
            let DispatchRecord::Dispatch {
                route,
                agent,
                prompt,
                ..
            } = record
            else {
                continue;
            };
            if !prompt.contains("of a scene draft.") {
                continue;
            }
            assert_eq!(route, "review");
            assert_eq!(agent, "review-one");
            let persona = PERSONAS
                .into_iter()
                .find(|tag| prompt.contains(tag))
                .expect("review persona");
            let prose = [OLD, FIRST, SECOND]
                .into_iter()
                .find(|text| prompt.contains(&format!("Full prose:\n{text}\n")))
                .expect("review of known scene prose");
            let round = (1..=2)
                .find(|n| prompt.contains(&format!("round {n} of a scene draft.")))
                .expect("only rounds one and two");
            calls.push((prose, round, persona));
        }
        let mut wanted = Vec::new();
        for &(text, round) in expected {
            for persona in PERSONAS {
                wanted.push((text, round, persona));
            }
        }
        calls.sort_unstable();
        wanted.sort_unstable();
        assert_eq!(
            calls, wanted,
            "review dispatches since last checkpoint boundary"
        );
    }
}

async fn restart(fx: MiningRunFixture) -> MiningRunFixture {
    let MiningRunFixture {
        _tmp,
        svc,
        router,
        project_id,
        run_id,
        ct,
        server_handle,
        data_dir,
    } = fx;
    ct.cancel();
    server_handle.await.unwrap();
    crate::remove_addr_file(&data_dir);
    drop(router);
    drop(svc);
    let pool = SqlitePool::open(&_tmp.path().join("test_mining.db"))
        .await
        .unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        pool,
        data_dir.clone(),
        ModelRouter::local_only(),
    ));
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(
            _tmp.path()
                .join("config.toml")
                .to_string_lossy()
                .into_owned(),
        ),
    })
    .unwrap();
    let router = ToolRouter::with_tool_profile_and_serialization(
        svc.clone(),
        Some("workflow-authoring".into()),
        std::sync::Arc::new(ToolSerializationState::default()),
    );
    let (ct, server_handle) = start_mining_server(&svc, &data_dir).await;
    MiningRunFixture {
        _tmp,
        svc,
        router,
        project_id,
        run_id,
        ct,
        server_handle,
        data_dir,
    }
}

async fn advance(fx: &MiningRunFixture, expected: &str) {
    let result = Box::pin(execute_next(fx)).await;
    assert!(
        result["executed_action"]
            .as_str()
            .is_some_and(|s| s.contains(expected)),
        "expected {expected}: {result:?}"
    );
}

async fn save(
    fx: &MiningRunFixture,
    book: i32,
    text: &str,
    handoff: Option<&str>,
    expected_error: Option<&str>,
) {
    let mut args = serde_json::json!({"project_id":fx.project_id,"run_id":fx.run_id,
        "book_number":book,"chapter_number":1,"scene_order":1,"full_text":text,
        "content_rating":"general","summary":text,"continuity_notes":["No new facts."]});
    if let Some(id) = handoff {
        args["handoff_id"] = id.into();
    }
    let result = fx
        .router
        .call_tool("authoring_save_scene_draft", args.as_object())
        .await
        .unwrap();
    assert_eq!(
        result.is_error,
        Some(expected_error.is_some()),
        "{result:?}"
    );
    if let Some(reason) = expected_error {
        assert!(
            format!("{result:?}").to_lowercase().contains(reason),
            "{result:?}"
        );
    }
}

async fn failed_step(fx: &MiningRunFixture, expected: &str) {
    let args = serde_json::json!({"run_id":fx.run_id,"project_id":fx.project_id});
    let result = fx
        .router
        .call_tool("authoring_execute_next", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert!(format!("{result:?}").contains(expected), "{result:?}");
}

async fn check_block(fx: &MiningRunFixture, selected: &str) {
    let state = status(fx).await;
    assert_eq!(state["status"], "blocked", "{state}");
    let reason = state["blocked_reason"].as_str().unwrap();
    assert!(
        reason.contains("structured continuity package") && reason.contains("_keep_existing_"),
        "{reason}"
    );
    let repo = fx.svc.repository();
    let (_, _, scenes, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(checkpoints.is_empty());
    assert_eq!(scenes[0].scene_artifact_path.as_deref(), Some(selected));
    assert!(
        scenes[0]
            .blocked_reason
            .as_ref()
            .unwrap()
            .contains("structured continuity package")
    );
    let scene = repo
        .get_scene(scenes[0].scene_id.as_deref().unwrap())
        .await
        .unwrap();
    assert_eq!(scene.full_text, OLD);
    assert_eq!(scene.book_number, 1);
}

async fn begin(fx: &mut MiningRunFixture) -> (String, String, String) {
    plan_second_book_for_artifact_test(fx).await;
    let first = fx.run_id.clone();
    let start = serde_json::json!({"project_id": fx.project_id,"book_number": 2,"start_chapter": 1,
        "end_chapter": 1,"checkpoint_interval": 1,"checkpoint_policy": "auto_advisory","mining_policy":"disabled"});
    let second = fx
        .router
        .call_tool("authoring_start_run", start.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap()["run_id"]
        .as_str()
        .unwrap()
        .to_owned();
    assert_ne!(first, second);
    host_draft_and_save_scene_1(fx, OLD).await;
    let selected = publish_incomplete_continuity_artifact(fx).await;
    failed_step(fx, "structured continuity package").await;
    check_block(fx, &selected).await;

    fx.run_id.clone_from(&second);
    let handoff = execute_next(fx).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    assert!(handoff["handoff_id"].is_null(), "{handoff}");
    save(fx, 1, "This must not reach book one.", None, Some("book")).await;
    let state = status(fx).await;
    assert_eq!(state["chapters"][0]["scenes"][0]["phase"], "pending");
    save(fx, 2, SECOND, None, None).await;
    for step in ["commit scene changes", "annotate beats", "save summary"] {
        advance(fx, step).await;
    }
    (first, second, selected)
}

async fn interrupt_checkpoint(fx: &MiningRunFixture) -> (String, String, String) {
    let repo = fx.svc.repository();
    let (run, _, scenes, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(checkpoints.is_empty());
    let branch = run.active_branch_id;
    let scene = scenes[0].scene_id.clone().unwrap();
    // Start from a single current review round. Recovery should fill only
    // the one-round deficit, even when the first report write fails.
    let reviewed = fx
        .svc
        .run_dual_persona_review(RunDualPersonaReviewInput {
            project_id: fx.project_id.clone(),
            branch_id: Some(branch.clone()),
            scene_id: scene.clone(),
            rounds: Some(1),
        })
        .await
        .unwrap();
    assert_eq!(reviewed.rounds_completed, 1);
    let dir = run_artifacts_root(&fx.svc, &fx.run_id)
        .await
        .join("checkpoints");
    assert!(!dir.exists());
    std::fs::write(&dir, b"interrupt the report write after backup").unwrap();
    failed_step(fx, "artifact").await;
    std::fs::remove_file(dir).unwrap();
    let points = repo
        .list_save_points_by_project_and_branch(&fx.project_id, &branch)
        .await
        .unwrap();
    assert_eq!(points.len(), 1);
    let (_, _, _, checkpoints) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert!(checkpoints.is_empty());
    (branch, scene, points[0].id.clone())
}

struct VerifiedCheckpoint {
    save_point_id: String,
    root: std::path::PathBuf,
    report_path: std::path::PathBuf,
    report_bytes: Vec<u8>,
}

impl VerifiedCheckpoint {
    fn assert_same_receipt(&self, current: Self) {
        assert_eq!(current.save_point_id, self.save_point_id);
        assert_eq!(current.root, self.root);
        assert_eq!(current.report_path, self.report_path);
        assert!(
            current.report_bytes == self.report_bytes,
            "checkpoint report bytes changed at {}",
            self.report_path.display()
        );
    }
}

async fn verify_run(
    fx: &MiningRunFixture,
    run_id: &str,
    book: i32,
    text: &str,
    branch: &str,
) -> VerifiedCheckpoint {
    let repo = fx.svc.repository();
    let (run, chapters, scenes, checkpoints) =
        repo.get_authoring_run(run_id).await.unwrap().unwrap();
    assert_eq!(run.status, "completed");
    assert_eq!(run.active_branch_id, branch);
    assert_eq!((chapters.len(), scenes.len(), checkpoints.len()), (1, 1, 1));
    let scene_id = scenes[0].scene_id.as_deref().unwrap();
    let current = repo.get_scene(scene_id).await.unwrap();
    assert_eq!(
        (
            current.book_number,
            current.chapter_number,
            current.scene_order
        ),
        (book, 1, 1)
    );
    assert_eq!(current.full_text, text);
    let review = repo
        .get_dual_persona_review(branch, scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(review.rounds_completed, 2);
    assert_eq!(review.status, "current");
    assert_eq!(review.review_rounds["rounds"].as_array().unwrap().len(), 2);
    let current_review = repo
        .get_current_dual_persona_review(branch, scene_id, 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(current_review.id, review.id);
    let root = run_artifacts_root(&fx.svc, run_id).await;
    let parse_owned = |bytes: &[u8]| {
        let artifact: serde_json::Value = serde_json::from_slice(bytes).unwrap();
        assert_eq!(artifact["owner"]["run_id"], run_id);
        assert_eq!(artifact["owner"]["branch_id"], branch);
        assert_eq!(artifact["owner"]["book_number"], book);
        artifact
    };
    let read = |relative: &str| parse_owned(&std::fs::read(root.join(relative)).unwrap());
    let selected = read(scenes[0].scene_artifact_path.as_deref().unwrap());
    assert_eq!(selected["package"]["full_text"], text);
    assert!(selected["commit_output"].is_object());
    assert!(
        read(chapters[0].summary_artifact_path.as_deref().unwrap())["save_summary_output"]
            .is_object()
    );
    let checkpoint = &checkpoints[0];
    assert_eq!(checkpoint.status, "reviewed");
    let report_path = root.join(checkpoint.report_artifact_path.as_deref().unwrap());
    let report_bytes = std::fs::read(&report_path).unwrap();
    let report = parse_owned(&report_bytes);
    assert_eq!(
        report["save_point"]["save_point_id"],
        checkpoint.save_point_id
    );
    assert_eq!(report["sampled_scene_ids"], serde_json::json!([scene_id]));
    assert_eq!(report["sampled_reviews"].as_array().unwrap().len(), 1);
    let sampled = &report["sampled_reviews"][0];
    assert_eq!(sampled["scene_id"], scene_id);
    assert_eq!(sampled["branch_id"], branch);
    assert_eq!(sampled["id"], review.id);
    assert_eq!(
        sampled["scene_revision_fingerprint"],
        review.scene_revision_fingerprint
    );
    assert_eq!(sampled["review_rounds"], review.review_rounds);
    assert_eq!(sampled["rounds_completed"], 2);
    assert_eq!(sampled["status"], "current");
    read(
        report["reader_sim"]["notes_artifact_path"]
            .as_str()
            .unwrap(),
    );
    VerifiedCheckpoint {
        save_point_id: checkpoint.save_point_id.clone(),
        root,
        report_path,
        report_bytes,
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn two_runs_resume_after_checkpoint_write_failure() {
    let extra = format!(
        r#"
[[agents]]
id = "review-one"
name = "Review"
provider = "cli"
endpoint = "{}"
model = "default"
ratings = ["general"]

[[routing]]
route = "review"
agent = "review-one"
"#,
        universal_mock_agent_path().display()
    );
    let mut fx = Box::pin(mining_run_fixture_with_policy(
        &extra,
        Some("disabled"),
        Some("auto_advisory"),
    ))
    .await;
    let reviews = record_reviews(&fx);
    let (first, second, selected) = Box::pin(begin(&mut fx)).await;
    reviews(&[]);
    let (branch, second_scene, reserved) = Box::pin(interrupt_checkpoint(&fx)).await;
    reviews(&[(SECOND, 1)]);
    let mut fx = Box::pin(restart(fx)).await;
    let reviews = record_reviews(&fx);
    fx.run_id.clone_from(&first);
    Box::pin(check_block(&fx, &selected)).await;
    fx.run_id.clone_from(&second);
    let step = Box::pin(execute_next(&fx)).await;
    assert!(
        step["next_action"]
            .as_str()
            .unwrap()
            .starts_with("await checkpoint review"),
        "{step}"
    );
    let repo = fx.svc.repository();
    let (_, _, _, checkpoints) = repo.get_authoring_run(&second).await.unwrap().unwrap();
    assert_eq!(checkpoints.len(), 1);
    assert_eq!(checkpoints[0].save_point_id, reserved);
    assert_ne!(checkpoints[0].status, "reviewed");
    assert_eq!(
        repo.get_dual_persona_review(&branch, &second_scene)
            .await
            .unwrap()
            .unwrap()
            .rounds_completed,
        1
    );
    reviews(&[]);
    Box::pin(advance(&fx, "auto-checkpoint approved")).await;
    reviews(&[(SECOND, 2)]);
    let second_checkpoint = Box::pin(verify_run(&fx, &second, 2, SECOND, &branch)).await;
    assert_eq!(second_checkpoint.save_point_id, reserved);
    assert_eq!(
        repo.list_save_points_by_project_and_branch(&fx.project_id, &branch)
            .await
            .unwrap()
            .len(),
        1
    );

    fx.run_id.clone_from(&first);
    Box::pin(check_block(&fx, &selected)).await;
    // The blocked draft has enough review rounds for its old text.
    // None of them may authorize the replacement, even at the same slot.
    let (_, _, scenes, _) = repo.get_authoring_run(&first).await.unwrap().unwrap();
    let first_scene = scenes[0].scene_id.clone().unwrap();
    assert_ne!(first_scene, second_scene);
    let old = fx
        .svc
        .run_dual_persona_review(RunDualPersonaReviewInput {
            project_id: fx.project_id.clone(),
            branch_id: Some(branch.clone()),
            scene_id: first_scene.clone(),
            rounds: Some(2),
        })
        .await
        .unwrap();
    assert_eq!((old.status.as_str(), old.rounds_completed), ("current", 2));
    let original = repo
        .get_current_dual_persona_review(&branch, &first_scene, 2)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(original.id, old.review_id);
    Box::pin(request_scene_redraft(&fx.router, &fx.project_id, &first)).await;
    reviews(&[(OLD, 1), (OLD, 2)]);
    let fx = Box::pin(restart(fx)).await;
    let reviews = record_reviews(&fx);
    let pending = status(&fx).await;
    assert_eq!(
        pending["chapters"][0]["scenes"][0]["phase"], "pending",
        "{pending}"
    );
    assert!(pending["checkpoint_reports"].as_array().unwrap().is_empty());
    let repo = fx.svc.repository();
    assert_eq!(repo.get_scene(&first_scene).await.unwrap().full_text, OLD);
    let handoff = Box::pin(execute_next(&fx)).await;
    assert!(
        handoff["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{handoff}"
    );
    let obsolete_id = handoff["handoff_id"].as_str().unwrap();
    assert!(!obsolete_id.is_empty());
    Box::pin(request_scene_redraft(&fx.router, &fx.project_id, &first)).await;
    let fresh_handoff = Box::pin(execute_next(&fx)).await;
    let id = fresh_handoff["handoff_id"].as_str().unwrap();
    assert!(!id.is_empty());
    assert_ne!(obsolete_id, id);
    for stale in [None, Some(obsolete_id)] {
        Box::pin(save(&fx, 1, "Obsolete prose.", stale, Some("handoff_id"))).await;
        assert_eq!(repo.get_scene(&first_scene).await.unwrap().full_text, OLD);
        second_checkpoint
            .assert_same_receipt(Box::pin(verify_run(&fx, &second, 2, SECOND, &branch)).await);
        let current = Box::pin(execute_next(&fx)).await;
        assert_eq!(current["handoff_id"], id, "{current}");
    }
    Box::pin(save(&fx, 1, FIRST, Some(id), None)).await;
    assert_eq!(repo.get_scene(&first_scene).await.unwrap().full_text, FIRST);
    second_checkpoint
        .assert_same_receipt(Box::pin(verify_run(&fx, &second, 2, SECOND, &branch)).await);
    assert!(
        repo.get_current_dual_persona_review(&branch, &first_scene, 1)
            .await
            .unwrap()
            .is_none(),
        "replacement inherited approvals for the old prose"
    );
    for step in [
        "commit scene changes",
        "annotate beats",
        "save summary",
        "run checkpoint",
    ] {
        Box::pin(advance(&fx, step)).await;
    }
    reviews(&[]);
    Box::pin(advance(&fx, "auto-checkpoint approved")).await;
    reviews(&[(FIRST, 1), (FIRST, 2)]);
    let first_checkpoint = Box::pin(verify_run(&fx, &first, 1, FIRST, &branch)).await;
    let refreshed = repo
        .get_current_dual_persona_review(&branch, &first_scene, 2)
        .await
        .unwrap()
        .unwrap();
    assert_ne!(
        refreshed.scene_revision_fingerprint,
        original.scene_revision_fingerprint
    );
    assert_ne!(first_checkpoint.root, second_checkpoint.root);
    assert_ne!(first_checkpoint.save_point_id, reserved);
    second_checkpoint
        .assert_same_receipt(Box::pin(verify_run(&fx, &second, 2, SECOND, &branch)).await);
    let mut ids: Vec<_> = fx
        .svc
        .repository()
        .list_save_points_by_project_and_branch(&fx.project_id, &branch)
        .await
        .unwrap()
        .into_iter()
        .map(|point| point.id)
        .collect();
    ids.sort();
    let mut expected = vec![
        second_checkpoint.save_point_id,
        first_checkpoint.save_point_id,
    ];
    expected.sort();
    assert_eq!(ids, expected);
    reviews(&[]);
    shutdown(fx).await;
}
