//! Host replies racing an accepted routed revision and its replacement.
use super::*;

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_agent_revision_recovers_after_host_wins_handoff_and_plan_changes() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::Recover).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_agent_revision_keeps_host_marker_when_manuscript_has_changed() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::ChangedManuscript).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn stale_host_draft_rejected_if_accepted_agent_publication_is_interrupted() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::Interrupted).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn current_plan_host_save_rejects_an_already_accepted_revision() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::CurrentPlanHostSave).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_routed_stage_cannot_hide_an_accepted_revision_from_host_save() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::MissingStage).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_ordinary_missing_package_can_be_repaired_after_a_routed_receipt() {
    for manuscript in [
        LegacyOrdinaryManuscript::Changed,
        LegacyOrdinaryManuscript::Unchanged,
        LegacyOrdinaryManuscript::IndependentlyEdited,
    ] {
        check_accepted_revision_after_host_handoff(HostFirstRevision::LegacyOrdinaryAfterReceipt(
            manuscript,
        ))
        .await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_missing_package_with_live_receipt_requires_review() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::LegacyOrdinaryAfterReceipt(
        LegacyOrdinaryManuscript::Accepted,
    ))
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_accepted_stage_after_independent_edit_requires_review() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::MissingStageAfterEdit).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn missing_accepted_stage_after_origin_edit_cannot_reauthorize_a_host_save() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::MissingStageAfterOriginEdit)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn used_host_handoff_stays_consumed_after_publication_aborts() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::InterruptedHostPublication).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_after_agent_acceptance_cannot_reauthorize_a_superseded_host_draft() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::ReplacementHandoff).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_after_agent_acceptance_before_publication_rejects_obsolete_host_draft() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::ReplacementBeforePublication)
        .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn replacement_after_agent_acceptance_recovery_keeps_the_old_handoff_retired() {
    check_accepted_revision_after_host_handoff(HostFirstRevision::InterruptedReplacement).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn ordinary_host_can_repair_missing_selected_artifact_with_findings() {
    for legacy_selection in [false, true] {
        let fx = verify_run_fixture(true, Some(2)).await;
        verify_execute_next(&fx).await;
        verify_execute_next(&fx).await;
        let repo = fx.svc.repository();
        let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
        let saved = &rows[0];
        assert_eq!(saved.verify_status.as_deref(), Some("findings"));
        let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
        let missing = saved.scene_artifact_path.as_ref().unwrap();
        let scene_id = saved.scene_id.as_ref().unwrap();
        let original = repo.get_scene(scene_id).await.unwrap().full_text;
        let db_path = fx._tmp.path().join("test_verify.db");
        let reopened = Repository::new(
            SqlitePool::open(&db_path).await.unwrap(),
            fx.data_dir.clone(),
        );
        if legacy_selection {
            let id = fx.run_id.clone();
            reopened.pool().write(move |conn| {
                assert_eq!(conn.execute(
                    "UPDATE authoring_run_scene SET draft_diagnostics =
                     json_remove(draft_diagnostics, '$.selected_draft_save') WHERE authoring_run_id = ?1",
                    [&id],
                )?, 1);
                Ok(())
            }).await.unwrap();
        }
        std::fs::remove_file(root.join(missing)).unwrap();
        let input = serde_json::json!({
            "project_id": fx.project_id, "run_id": fx.run_id,
            "book_number": 1, "chapter_number": 1, "scene_order": 1,
            "full_text": "_keep_existing_", "summary": "A verified continuity repair",
            "content_rating": "general", "continuity_notes": ["No durable changes."]
        });
        let result = fx
            .router
            .call_tool("authoring_save_scene_draft", input.as_object())
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(false), "{result:?}");
        let persisted = reopened.get_scene(scene_id).await.unwrap();
        assert_eq!(persisted.full_text, original);
        assert_eq!(persisted.summary, "A verified continuity repair");
        let (_, _, repaired, _) = reopened
            .get_authoring_run(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(repaired[0].revise_attempts, 1);
        assert!(repaired[0].verify_status.is_none());
        let path = repaired[0].scene_artifact_path.as_ref().unwrap();
        assert_ne!(path, missing);
        assert!(root.join(path).is_file());
        verify_shutdown(fx).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn issued_host_revision_recovers_an_accepted_save_without_rewriting_prose() {
    let fx = verify_run_fixture(true, Some(2)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let position = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let offer = fx
        .router
        .call_tool("authoring_execute_next", position.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(offer["handoff_id"].is_string());
    let saved_prose = "The warden made space beside the lamp.";
    let mut reply = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "handoff_id": offer["handoff_id"],
        "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": saved_prose, "summary": "The warden made space.",
        "content_rating": "general", "tone": "solemn", "continuity_notes": ["No durable changes."]
    });
    let (published, committed) = tokio::sync::oneshot::channel();
    let save = fx.router.handle_authoring_save_scene_draft_with_seams(
        serde_json::from_value(reply.clone()).unwrap(),
        || async {},
        || async {
            published.send(()).unwrap();
            std::future::pending::<()>().await;
        },
    );
    tokio::select! {
        result = save => panic!("host save returned before publication: {result:?}"),
        result = committed => result.unwrap(),
    }

    let repo = fx.svc.repository();
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = scenes[0].scene_id.as_deref().unwrap();
    assert_eq!(scenes[0].revise_attempts, 0);
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        saved_prose
    );
    let status = fx
        .router
        .call_tool("authoring_execute_next", position.as_object())
        .await
        .unwrap();
    assert_eq!(status.is_error, Some(true), "{status:?}");
    assert!(format!("{status:?}").contains("_keep_existing_"));

    reply["full_text"] = "A delayed host must not rewrite the accepted prose.".into();
    let stale = fx
        .router
        .call_tool("authoring_save_scene_draft", reply.as_object())
        .await
        .unwrap();
    assert_eq!(stale.is_error, Some(true), "{stale:?}");
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        saved_prose
    );

    reply["handoff_id"] = serde_json::Value::Null;
    reply["full_text"] = "_keep_existing_".into();
    let mut obsolete_package = reply.clone();
    obsolete_package["continuity_notes"] = serde_json::json!(["An obsolete continuity claim."]);
    let refused = fx
        .router
        .call_tool("authoring_save_scene_draft", obsolete_package.as_object())
        .await
        .unwrap();
    assert_eq!(
        refused.is_error,
        Some(true),
        "recovery attached different continuity to the accepted manuscript: {refused:?}"
    );
    assert!(format!("{refused:?}").contains("does not match the accepted host save"));
    assert_eq!(
        verify_status(&fx).await["chapters"][0]["scenes"][0]["revise_attempts"],
        0
    );

    let recovered = fx
        .router
        .call_tool("authoring_save_scene_draft", reply.as_object())
        .await
        .unwrap();
    assert_eq!(recovered.is_error, Some(false), "{recovered:?}");
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        saved_prose
    );
    let (_, _, recovered, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(recovered[0].revise_attempts, 1);
    assert!(recovered[0].verify_status.is_none());
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn legacy_host_revision_offer_requires_reissue_before_saving_fresh_prose() {
    let fx = verify_run_fixture(true, Some(2)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let position = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let first = fx
        .router
        .call_tool("authoring_execute_next", position.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    let repo = fx.svc.repository();
    let id = fx.run_id.clone();
    repo.pool()
        .write(move |conn| {
            assert_eq!(
                conn.execute(
                    "UPDATE authoring_run_scene SET draft_diagnostics =
             json_remove(draft_diagnostics, '$.host_revision_handoff') WHERE authoring_run_id = ?1",
                    [&id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    let (_, _, scenes, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = scenes[0].scene_id.as_deref().unwrap();
    let original = repo.get_scene(scene_id).await.unwrap().full_text;
    let mut reply = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": "The warden made space beside the lamp.", "summary": "The warden made space.",
        "content_rating": "general", "tone": "solemn", "continuity_notes": ["No durable changes."]
    });
    let refused = fx
        .router
        .call_tool("authoring_save_scene_draft", reply.as_object())
        .await
        .unwrap();
    assert_eq!(refused.is_error, Some(true), "{refused:?}");
    assert!(
        format!("{refused:?}").contains("handoff bound to the saved scene"),
        "{refused:?}"
    );
    assert_eq!(repo.get_scene(scene_id).await.unwrap().full_text, original);
    assert_eq!(
        verify_status(&fx).await["chapters"][0]["scenes"][0]["revise_attempts"],
        0
    );

    let fresh = fx
        .router
        .call_tool("authoring_execute_next", position.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(fresh["handoff_id"].is_string());
    assert_ne!(fresh["handoff_id"], first["handoff_id"]);
    reply["handoff_id"] = fresh["handoff_id"].clone();
    let accepted = fx
        .router
        .call_tool("authoring_save_scene_draft", reply.as_object())
        .await
        .unwrap();
    assert_eq!(accepted.is_error, Some(false), "{accepted:?}");
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        reply["full_text"].as_str().unwrap()
    );
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn accepted_agent_revision_publication_rechecks_live_authority() {
    for race in [
        RecoveryPublicationRace::Plan,
        RecoveryPublicationRace::Manuscript,
        RecoveryPublicationRace::Selection,
        RecoveryPublicationRace::Origin,
        RecoveryPublicationRace::Attempt,
    ] {
        check_accepted_revision_after_host_handoff(HostFirstRevision::PublicationRace(race)).await;
    }
}

enum HostFirstRevision {
    Recover,
    ChangedManuscript,
    Interrupted,
    CurrentPlanHostSave,
    MissingStage,
    MissingStageAfterEdit,
    MissingStageAfterOriginEdit,
    ReplacementHandoff,
    ReplacementBeforePublication,
    InterruptedReplacement,
    InterruptedHostPublication,
    LegacyOrdinaryAfterReceipt(LegacyOrdinaryManuscript),
    PublicationRace(RecoveryPublicationRace),
}

#[derive(Clone, Copy, Debug)]
enum LegacyOrdinaryManuscript {
    Changed,
    Unchanged,
    IndependentlyEdited,
    Accepted,
}

#[derive(Clone, Copy, Debug)]
enum RecoveryPublicationRace {
    Plan,
    Manuscript,
    Selection,
    Origin,
    Attempt,
}

// Exercise the repository directly so an early rejection by the MCP handler
// cannot conceal a missing check inside the pointer-selection transaction.
async fn reject_stale_replacement_selection(repo: &Repository, run_id: &str, staged: &str) {
    use spindle_adapters::sqlite::repository::{
        AuthoringDraftWrite, AuthoringWriteTarget, HostDraftSnapshot,
    };
    let (run, _, scenes, _, stamp, plans) = repo
        .get_authoring_run_with_plan_revisions(run_id)
        .await
        .unwrap()
        .unwrap();
    let scene = &scenes[0];
    let diagnostics = scene.draft_diagnostics.as_ref().unwrap();
    let mut target = AuthoringWriteTarget {
        run_id: run.id,
        project_id: run.project_id,
        branch_id: run.active_branch_id,
        book_number: run.book_number,
        chapter_number: scene.chapter_number,
        scene_order: scene.scene_order,
        expected_phase: scene.phase.clone(),
        expected_scene_id: scene.scene_id.clone(),
        replacement_for_revision: scene.replacement_for_revision,
        plan_revision: plans.get(&scene.chapter_number).copied(),
        handoff_plan: None,
        draft_plan: Some(
            serde_json::from_value(diagnostics["handoff_draft_plan"].clone()).unwrap(),
        ),
    };
    target.handoff_plan = Some(repo.authoring_handoff_plan(&target).await.unwrap());
    let draft = AuthoringDraftWrite {
        target,
        revision: "misdirected-reply".into(),
        staged_path: None,
        host: Some(HostDraftSnapshot {
            selected_path: scene.scene_artifact_path.clone(),
            legacy_selection: None,
            handoff_id: None,
        }),
        manuscript_to_keep: None,
    };
    let error = repo
        .select_host_replacement(draft, stamp, staged.into())
        .await
        .err()
        .expect("a stale reply selected the wrong recovery package");
    assert!(format!("{error:#}").contains("handoff_id"), "{error:#}");
}

async fn check_accepted_revision_after_host_handoff(scenario: HostFirstRevision) {
    use crate::tools::{AUTHORING_DRAFT_SELECTION_BARRIER, ToolRouter, ToolSerializationState};
    use std::sync::Arc;
    use std::time::Duration;

    let change_manuscript = matches!(scenario, HostFirstRevision::ChangedManuscript);
    let interrupt_host_publication =
        matches!(scenario, HostFirstRevision::InterruptedHostPublication);
    let interrupt_recovery_publication =
        matches!(scenario, HostFirstRevision::Interrupted) || interrupt_host_publication;
    let fx = verify_run_fixture(true, Some(2)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let original_selection = fx
        .svc
        .repository()
        .get_authoring_run(&fx.run_id)
        .await
        .unwrap()
        .unwrap()
        .2[0]
        .scene_artifact_path
        .clone()
        .unwrap();
    let db_path = fx._tmp.path().join("test_verify.db");
    let pool = SqlitePool::open(&db_path).await.unwrap();
    let independent = SqliteSpindleService::new(Repository::with_model_router(
        pool.clone(),
        fx.data_dir.clone(),
        fx.svc.repository().model_router().clone(),
    ));
    let host_router = ToolRouter::with_tool_profile_and_serialization(
        independent.clone(),
        Some("workflow-authoring".into()),
        Arc::new(ToolSerializationState::default()),
    );
    let counts = async || {
        let id = fx.run_id.clone();
        pool.read(move |conn| {
            conn.query_row(
                "SELECT
                    (SELECT COUNT(*) FROM draft_save_receipt),
                    (SELECT COUNT(*) FROM scene_version WHERE scene_id = ars.scene_id),
                    (SELECT COUNT(*) FROM model_call WHERE run_id = ?1 AND route = 'draft'),
                    ars.revise_attempts
                 FROM authoring_run_scene ars WHERE ars.authoring_run_id = ?1",
                [&id],
                |row| {
                    Ok((
                        row.get::<_, i64>(0)?,
                        row.get::<_, i64>(1)?,
                        row.get::<_, i64>(2)?,
                        row.get::<_, i64>(3)?,
                    ))
                },
            )
        })
        .await
        .unwrap()
    };
    let agent = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id, "mode":"agent"});
    let host = serde_json::json!({"project_id":fx.project_id, "run_id":fx.run_id});
    let barrier = Arc::new(tokio::sync::Barrier::new(2));
    let (lost, (selected, host_revision)) = tokio::join!(
        AUTHORING_DRAFT_SELECTION_BARRIER.scope(
            barrier.clone(),
            fx.router
                .call_tool("authoring_execute_next", agent.as_object()),
        ),
        async {
            tokio::time::timeout(Duration::from_secs(15), barrier.wait())
                .await
                .unwrap();
            let (_, _, staged, _, staged_revision, _) = independent
                .repository()
                .get_authoring_run_with_plan_revisions(&fx.run_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(counts().await, (0, 0, 2, 0));
            // A separate process would have its own dispatcher lock. Enter its
            // actual handler directly so these two routers do not share ours.
            let handoff = tokio::time::timeout(
                Duration::from_secs(15),
                host_router.handle_authoring_execute_next_with_seam(
                    serde_json::from_value(host.clone()).unwrap(),
                    || async {},
                ),
            )
            .await
            .unwrap()
            .unwrap();
            assert!(
                handoff.message.contains("Host revision required"),
                "{handoff:?}"
            );
            let (_, _, handed_off, _, host_revision, plan_revisions) = independent
                .repository()
                .get_authoring_run_with_plan_revisions(&fx.run_id)
                .await
                .unwrap()
                .unwrap();
            assert!(host_revision > staged_revision);
            let selected = staged[0].scene_artifact_path.clone().unwrap();
            assert_eq!(
                handed_off[0].scene_artifact_path.as_deref(),
                Some(selected.as_str())
            );
            let diagnostics = handed_off[0].draft_diagnostics.as_ref().unwrap();
            assert_eq!(
                diagnostics["handoff_plan_revision"].as_i64(),
                plan_revisions.get(&1).copied()
            );
            assert!(diagnostics.get("handoff_plan").is_some());
            barrier.wait().await;
            (selected, host_revision)
        },
    );
    let lost = lost.unwrap();
    assert_eq!(lost.is_error, Some(true), "{lost:?}");
    assert!(
        format!("{lost:?}").contains("authoring run changed while publishing artifacts"),
        "{lost:?}"
    );
    assert_eq!(counts().await, (1, 1, 2, 0));

    let reopened = Repository::new(
        SqlitePool::open(&db_path).await.unwrap(),
        fx.data_dir.clone(),
    );
    let (_, _, saved, _, run_revision, plan_revisions) = reopened
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(run_revision, host_revision);
    assert_eq!(
        saved[0].scene_artifact_path.as_deref(),
        Some(selected.as_str())
    );
    let scene_id = saved[0].scene_id.clone().unwrap();
    let manuscript = reopened.get_scene(&scene_id).await.unwrap();
    assert_eq!(manuscript.tone.as_deref(), Some("solemn"));
    let original_diagnostics = saved[0].draft_diagnostics.clone().unwrap();
    let stale_draft = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": "The obsolete host manuscript overwrites the accepted revision.",
        "authorship": "assistant", "summary": "From plan revision zero",
        "content_rating": "general", "tone": "grim",
        "continuity_notes": ["No durable changes."]
    });
    let check_replacement = || async {
        // A later explicit redraft resets the phase. An answer from the
        // displaced host is still in flight and must not become current.
        request_scene_redraft(&host_router, &fx.project_id, &fx.run_id).await;
        let current = host_router
            .call_tool("authoring_execute_next", host.as_object())
            .await
            .unwrap();
        assert_eq!(current.is_error, Some(false), "{current:?}");
        let offer = current.structured_content.unwrap();
        let (_, _, before, _, run_stamp, _) = reopened
            .get_authoring_run_with_plan_revisions(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        let originals = run_artifacts_root(&fx.svc, &fx.run_id)
            .await
            .join(&selected);
        let packages = || {
            std::fs::read_dir(originals.parent().unwrap())
                .unwrap()
                .map(|entry| entry.unwrap().file_name())
                .collect::<std::collections::BTreeSet<_>>()
        };
        let initial_files = packages();
        let old_counts = counts().await;
        let old_result = host_router
            .call_tool("authoring_save_scene_draft", stale_draft.as_object())
            .await
            .unwrap();
        let after_save = reopened.get_scene(&scene_id).await.unwrap();
        assert_eq!(
            after_save.full_text, manuscript.full_text,
            "obsolete answer authorized after redraft: {old_result:?}"
        );
        assert_eq!(old_result.is_error, Some(true), "{old_result:?}");
        assert!(format!("{old_result:?}").contains("handoff_id"));
        let id = offer["handoff_id"]
            .as_str()
            .expect("replacement needs its own handoff ID");
        let mut wrong = stale_draft.clone();
        wrong["handoff_id"] = "discarded-handoff".into();
        let wrong_result = host_router
            .call_tool("authoring_save_scene_draft", wrong.as_object())
            .await
            .unwrap();
        assert_eq!(wrong_result.is_error, Some(true), "{wrong_result:?}");
        reject_stale_replacement_selection(&reopened, &fx.run_id, &selected).await;
        let (_, _, after, _, current_stamp, _) = reopened
            .get_authoring_run_with_plan_revisions(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            after[0].scene_artifact_path, before[0].scene_artifact_path,
            "rejection changed selected package"
        );
        assert_eq!(after[0].draft_diagnostics, before[0].draft_diagnostics);
        assert_eq!(current_stamp, run_stamp);
        assert_eq!(counts().await, old_counts);
        if matches!(scenario, HostFirstRevision::ReplacementHandoff) {
            assert_eq!(
                packages(),
                initial_files,
                "a known stale reply left a new draft on disk"
            );
        }
        let mut fresh = stale_draft.clone();
        fresh["handoff_id"] = id.into();
        fresh["full_text"] = "The replacement explicitly requested by the author.".into();
        fresh["summary"] = "Author-approved replacement.".into();
        if matches!(scenario, HostFirstRevision::InterruptedReplacement) {
            let (wrote, written) = tokio::sync::oneshot::channel();
            let interrupted = host_router.handle_authoring_save_scene_draft_with_seams(
                serde_json::from_value(fresh.clone()).unwrap(),
                || async {},
                || async {
                    wrote.send(()).unwrap();
                    std::future::pending::<()>().await;
                },
            );
            tokio::select! {
                result = interrupted => panic!("replacement unexpectedly returned: {result:?}"),
                signal = written => signal.unwrap(),
            }
            let restart = ToolRouter::with_tool_profile_and_serialization(
                SqliteSpindleService::new(Repository::new(
                    SqlitePool::open(&db_path).await.unwrap(),
                    fx.data_dir.clone(),
                )),
                Some("workflow-authoring".into()),
                Arc::new(ToolSerializationState::default()),
            );
            let recovered = restart
                .call_tool("authoring_execute_next", host.as_object())
                .await
                .unwrap();
            assert_eq!(recovered.is_error, Some(false), "{recovered:?}");
            assert!(
                recovered.structured_content.unwrap()["message"]
                    .as_str()
                    .unwrap()
                    .contains("Recovered saved draft")
            );
        } else {
            let saved = host_router
                .call_tool("authoring_save_scene_draft", fresh.as_object())
                .await
                .unwrap();
            assert_eq!(saved.is_error, Some(false), "{saved:?}");
        }
        let late = host_router
            .call_tool("authoring_save_scene_draft", stale_draft.as_object())
            .await
            .unwrap();
        assert_eq!(
            late.is_error,
            Some(true),
            "old offer revived after publication: {late:?}"
        );
        assert!(format!("{late:?}").contains("handoff_id"));
        // A consumed ID cannot authorize a second, different manuscript.
        wrong["handoff_id"] = id.into();
        let replay = host_router
            .call_tool("authoring_save_scene_draft", wrong.as_object())
            .await
            .unwrap();
        assert_eq!(replay.is_error, Some(true), "{replay:?}");
        let final_scene = reopened.get_scene(&scene_id).await.unwrap();
        assert_eq!(final_scene.full_text, fresh["full_text"].as_str().unwrap());
        assert_eq!(
            counts().await,
            (old_counts.0, old_counts.1 + 1, old_counts.2, old_counts.3)
        );
    };
    if matches!(scenario, HostFirstRevision::ReplacementBeforePublication) {
        check_replacement().await;
        verify_shutdown(fx).await;
        return;
    }
    if matches!(
        scenario,
        HostFirstRevision::MissingStage
            | HostFirstRevision::MissingStageAfterEdit
            | HostFirstRevision::MissingStageAfterOriginEdit
    ) {
        let independently_edited = !matches!(scenario, HostFirstRevision::MissingStage);
        let origin_edit = matches!(scenario, HostFirstRevision::MissingStageAfterOriginEdit);
        if origin_edit {
            reopened
                .update_scene_draft_origin(&scene_id, "operator")
                .await
                .unwrap();
            let id = scene_id.clone();
            let owner: Option<String> = reopened
                .pool()
                .read(move |conn| {
                    conn.query_row(
                        "SELECT run_id FROM authoring_scene_revision WHERE scene_id = ?1",
                        [&id],
                        |row| row.get(0),
                    )
                })
                .await
                .unwrap();
            assert_eq!(owner.as_deref(), Some(fx.run_id.as_str()));
        } else if independently_edited {
            let edited_scene = scene_id.clone();
            reopened.pool().write(move |conn| {
                conn.execute("UPDATE scene SET summary = 'An independent edit after acceptance' WHERE id = ?1", [&edited_scene])?;
                Ok(())
            }).await.unwrap();
        }
        let stage = run_artifacts_root(&fx.svc, &fx.run_id)
            .await
            .join(&selected);
        let original = std::fs::read(&stage).unwrap();
        std::fs::remove_file(&stage).unwrap();
        let mut repair = stale_draft.clone();
        repair["full_text"] = "_keep_existing_".into();
        for legacy_selection in [false, true] {
            if legacy_selection {
                let id = fx.run_id.clone();
                reopened.pool().write(move |conn| {
                    assert_eq!(conn.execute(
                        "UPDATE authoring_run_scene SET draft_diagnostics =
                         json_remove(draft_diagnostics, '$.selected_draft_save') WHERE authoring_run_id = ?1",
                        [&id],
                    )?, 1);
                    Ok(())
                }).await.unwrap();
            }
            for input in [&stale_draft, &repair] {
                let refused = host_router
                    .call_tool("authoring_save_scene_draft", input.as_object())
                    .await
                    .unwrap();
                assert_eq!(refused.is_error, Some(true), "{refused:?}");
                let message = format!("{refused:?}");
                let expected = match (legacy_selection, independently_edited) {
                    (false, false) => "accepted agent revision",
                    (false, true) => "manuscript changed afterwards",
                    (true, false) => "matches the live manuscript",
                    (true, true) => "cannot identify the selected legacy draft",
                };
                assert!(message.contains(expected), "{refused:?}");
                if legacy_selection || independently_edited {
                    assert!(
                        message.contains("review the current manuscript"),
                        "{refused:?}"
                    );
                }
            }
        }
        assert_eq!(counts().await, (1, 1, 2, 0));
        let live = reopened.get_scene(&scene_id).await.unwrap();
        assert_eq!(live.full_text, manuscript.full_text);
        if origin_edit {
            assert_eq!(live.summary, manuscript.summary);
            assert_eq!(live.draft_origin.as_deref(), Some("operator"));
            let (_, _, current, _, stamp, _) = reopened
                .get_authoring_run_with_plan_revisions(&fx.run_id)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(stamp, run_revision);
            assert_eq!(
                current[0].scene_artifact_path.as_deref(),
                Some(selected.as_str())
            );
            assert_eq!(current[0].verify_status.as_deref(), Some("findings"));
            verify_shutdown(fx).await;
            return;
        }
        if independently_edited {
            assert_eq!(live.summary, "An independent edit after acceptance");
            verify_shutdown(fx).await;
            return;
        }
        std::fs::write(stage, original).unwrap();
    }
    if matches!(scenario, HostFirstRevision::CurrentPlanHostSave) {
        assert_eq!(
            original_diagnostics["handoff_plan_revision"].as_i64(),
            plan_revisions.get(&1).copied()
        );
        let stale = host_router
            .call_tool("authoring_save_scene_draft", stale_draft.as_object())
            .await
            .unwrap();
        assert_eq!(stale.is_error, Some(true), "{stale:?}");
        assert!(format!("{stale:?}").contains("accepted agent revision"));
        assert_eq!(counts().await, (1, 1, 2, 0));
        assert_eq!(
            reopened.get_scene(&scene_id).await.unwrap().full_text,
            manuscript.full_text
        );
    }
    let before_revision = plan_revisions[&1];
    let plan_id = reopened
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0)
        .id;
    let changed_id = scene_id.clone();
    let changed_plan_id = plan_id.clone();
    reopened
        .pool()
        .write(move |conn| {
            assert_eq!(
                conn.execute(
                    "UPDATE chapter_plan SET plan_revision = ?1 WHERE id = ?2",
                    (before_revision + 1, changed_plan_id)
                )?,
                1
            );
            if change_manuscript {
                assert_eq!(
                    conn.execute(
                        "UPDATE scene SET summary = 'An independent manuscript edit' WHERE id = ?1",
                        [&changed_id]
                    )?,
                    1
                );
            }
            Ok(())
        })
        .await
        .unwrap();

    if let HostFirstRevision::PublicationRace(race) = scenario {
        let fired = std::sync::atomic::AtomicBool::new(false);
        let error = host_router.handle_authoring_execute_next_with_seam(
            serde_json::from_value(host.clone()).unwrap(),
            || async {
                use std::sync::atomic::Ordering;
                assert!(!fired.swap(true, Ordering::SeqCst));
                if matches!(race, RecoveryPublicationRace::Plan) {
                    change_scene_summary_in_same_plan_row(&reopened, &plan_id, "A different live plan summary").await;
                    return;
                }
                let scene_id = scene_id.clone();
                let run_id = fx.run_id.clone();
                let original_selection = original_selection.clone();
                reopened.pool().write(move |conn| {
                    let n = match race {
                        RecoveryPublicationRace::Manuscript => conn.execute("UPDATE scene SET summary = 'Edited during recovery' WHERE id = ?1", [&scene_id])?,
                        RecoveryPublicationRace::Selection => conn.execute("UPDATE authoring_run_scene SET scene_artifact_path = ?1 WHERE authoring_run_id = ?2", (&original_selection, &run_id))?,
                        RecoveryPublicationRace::Origin => conn.execute("UPDATE scene SET draft_origin = 'assistant:host' WHERE id = ?1", [&scene_id])?,
                        RecoveryPublicationRace::Attempt => conn.execute("UPDATE authoring_run_scene SET revise_attempts = 1 WHERE authoring_run_id = ?1", [&run_id])?,
                        RecoveryPublicationRace::Plan => unreachable!(),
                    };
                    assert_eq!(n, 1);
                    Ok(())
                }).await.unwrap();
            },
        ).await.unwrap_err();
        assert!(fired.load(std::sync::atomic::Ordering::SeqCst));
        let expected = match race {
            RecoveryPublicationRace::Plan => "authoring draft plan changed",
            RecoveryPublicationRace::Manuscript => "saved manuscript revision differs",
            RecoveryPublicationRace::Selection => "selected authoring scene artifact changed",
            RecoveryPublicationRace::Origin => {
                "no longer matches the manuscript or its routed save receipt"
            }
            RecoveryPublicationRace::Attempt => "accepted revision attempt changed",
        };
        assert!(
            format!("{error:#}").contains(expected),
            "{race:?}: {error:#}"
        );
        let (_, _, refused, _, revision, _) = reopened
            .get_authoring_run_with_plan_revisions(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(revision, run_revision);
        assert_eq!(
            refused[0].draft_diagnostics.as_ref(),
            Some(&original_diagnostics)
        );
        assert_eq!(refused[0].verify_status.as_deref(), Some("findings"));
        assert_eq!(
            counts().await,
            (
                1,
                1,
                2,
                i64::from(matches!(race, RecoveryPublicationRace::Attempt))
            )
        );
        verify_shutdown(fx).await;
        return;
    }
    if interrupt_recovery_publication {
        reopened
            .pool()
            .write(|conn| {
                conn.execute_batch(
                    "CREATE TRIGGER reviewer_interrupt_recovery BEFORE INSERT ON authoring_run_scene
                     WHEN NEW.revise_attempts = 1
                     BEGIN SELECT RAISE(ABORT, 'reviewer interrupted agent recovery'); END;",
                )?;
                Ok(())
            })
            .await
            .unwrap();
    }
    let mut recovered = host_router
        .call_tool("authoring_execute_next", host.as_object())
        .await
        .unwrap();
    if interrupt_recovery_publication {
        assert_eq!(recovered.is_error, Some(true), "{recovered:?}");
        let recovery_error = format!("{recovered:?}");
        assert!(
            recovery_error.contains("reviewer interrupted agent recovery"),
            "{recovered:?}"
        );
        assert_eq!(counts().await, (1, 1, 2, 0));
        let (_, _, interrupted, _, revision, _) = reopened
            .get_authoring_run_with_plan_revisions(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(revision, run_revision);
        assert_eq!(
            interrupted[0].draft_diagnostics.as_ref(),
            Some(&original_diagnostics)
        );
        assert_eq!(
            interrupted[0].scene_artifact_path.as_deref(),
            Some(selected.as_str())
        );
        reopened
            .pool()
            .write(|conn| {
                conn.execute_batch("DROP TRIGGER reviewer_interrupt_recovery")?;
                Ok(())
            })
            .await
            .unwrap();
        let stale_save = host_router
            .call_tool("authoring_save_scene_draft", stale_draft.as_object())
            .await
            .unwrap();
        let resulting_manuscript = reopened.get_scene(&scene_id).await.unwrap();
        let resulting_counts = counts().await;
        eprintln!(
            "Recovery error: {recovery_error}. Stale host result: {stale_save:?}. Durable counts: {resulting_counts:?}. Tone: {:?}.",
            resulting_manuscript.tone,
        );
        assert_eq!(stale_save.is_error, Some(true), "{stale_save:?}");
        assert!(format!("{stale_save:?}").contains("stale host draft handoff"));
        assert_eq!(resulting_manuscript.full_text, manuscript.full_text);
        assert_eq!(resulting_counts, (1, 1, 2, 0));
        recovered = host_router
            .call_tool("authoring_execute_next", host.as_object())
            .await
            .unwrap();
    }
    if change_manuscript {
        assert_eq!(recovered.is_error, Some(true), "{recovered:?}");
        assert!(
            format!("{recovered:?}")
                .contains("revision save was accepted and the manuscript changed afterwards")
        );
        let (_, _, current, _, revision, _) = reopened
            .get_authoring_run_with_plan_revisions(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(revision, run_revision);
        assert_eq!(
            current[0].scene_artifact_path.as_deref(),
            Some(selected.as_str())
        );
        assert_eq!(
            current[0].draft_diagnostics.as_ref(),
            Some(&original_diagnostics)
        );
        assert_eq!(counts().await, (1, 1, 2, 0));
        assert_eq!(
            reopened.get_scene(&scene_id).await.unwrap().summary,
            "An independent manuscript edit"
        );
    } else {
        assert_eq!(recovered.is_error, Some(false), "{recovered:?}");
        assert!(format!("{recovered:?}").contains("Recovered saved revision"));
        let (_, _, current, _) = reopened
            .get_authoring_run(&fx.run_id)
            .await
            .unwrap()
            .unwrap();
        let diagnostics = current[0].draft_diagnostics.as_ref().unwrap();
        assert!(diagnostics.get("handoff_plan_revision").is_none());
        assert!(diagnostics.get("handoff_plan").is_none());
        assert!(current[0].verify_status.is_none());
        assert_eq!(current[0].phase, "draft_saved");
        let stale_after_publication = host_router
            .call_tool("authoring_save_scene_draft", stale_draft.as_object())
            .await
            .unwrap();
        assert_eq!(
            stale_after_publication.is_error,
            Some(true),
            "{stale_after_publication:?}"
        );
        assert_eq!(counts().await, (1, 1, 2, 1));
        assert_eq!(
            reopened.get_scene(&scene_id).await.unwrap().full_text,
            manuscript.full_text
        );
        if matches!(
            scenario,
            HostFirstRevision::ReplacementHandoff | HostFirstRevision::InterruptedReplacement
        ) {
            check_replacement().await;
            verify_shutdown(fx).await;
            return;
        }
        if interrupt_recovery_publication
            || matches!(scenario, HostFirstRevision::LegacyOrdinaryAfterReceipt(mode)
                if !matches!(mode, LegacyOrdinaryManuscript::Accepted))
        {
            let mut repair = stale_draft.clone();
            repair["full_text"] = "_keep_existing_".into();
            if matches!(
                scenario,
                HostFirstRevision::LegacyOrdinaryAfterReceipt(LegacyOrdinaryManuscript::Unchanged)
            ) {
                repair["summary"] = manuscript.summary.clone().into();
                repair["tone"] = serde_json::json!(manuscript.tone);
                repair["authorship"] = "human".into();
            } else {
                repair["summary"] = "Repair the continuity package".into();
                repair["tone"] = "bleak".into();
            }
            let repaired = host_router
                .call_tool("authoring_save_scene_draft", repair.as_object())
                .await
                .unwrap();
            assert_eq!(repaired.is_error, Some(false), "{repaired:?}");
            assert_eq!(
                reopened.get_scene(&scene_id).await.unwrap().full_text,
                manuscript.full_text
            );
        }
        if matches!(
            scenario,
            HostFirstRevision::LegacyOrdinaryAfterReceipt(
                LegacyOrdinaryManuscript::Unchanged | LegacyOrdinaryManuscript::Accepted,
            )
        ) {
            // Reopen findings without changing any part of the drafted scene.
            let project = fx.project_id.clone();
            reopened.pool().write(move |conn| {
                conn.execute(
                    "UPDATE project SET reader_contract = json_set(reader_contract, '$.boundaries', json(?1)) WHERE id = ?2",
                    (r#"["tone: ominous"]"#, project),
                )?;
                Ok(())
            }).await.unwrap();
        }
        let verify = host_router
            .call_tool("authoring_execute_next", agent.as_object())
            .await
            .unwrap();
        assert_eq!(verify.is_error, Some(false), "{verify:?}");
        assert!(format!("{verify:?}").contains("Verified chapter 1 scene 1"));
        if let HostFirstRevision::LegacyOrdinaryAfterReceipt(mode) = scenario {
            let (_, _, rows, _) = reopened
                .get_authoring_run(&fx.run_id)
                .await
                .unwrap()
                .unwrap();
            let current = &rows[0];
            assert_eq!(
                current.verify_status.as_deref(),
                Some("findings"),
                "{mode:?}"
            );
            assert_eq!(current.revise_attempts, 1);
            assert_eq!(
                current.draft_diagnostics.as_ref().unwrap()["selected_draft_save"],
                "ordinary"
            );
            let root = run_artifacts_root(&fx.svc, &fx.run_id).await;
            let selected = root.join(current.scene_artifact_path.as_ref().unwrap());
            let run_id = fx.run_id.clone();
            let logical_path = spindle_harness::artifacts::ArtifactStore::scene_relative_path(1, 1);
            assert!(!root.join(&logical_path).exists());
            let edited_scene = scene_id.clone();
            let accepted_updated_at = manuscript.updated_at.timestamp_micros();
            reopened.pool().write(move |conn| {
                assert_eq!(conn.execute(
                    "UPDATE authoring_run_scene SET draft_diagnostics =
                     json_remove(draft_diagnostics, '$.selected_draft_save'), scene_artifact_path = ?1
                     WHERE authoring_run_id = ?2",
                    [&logical_path, &run_id],
                )?, 1);
                if matches!(mode, LegacyOrdinaryManuscript::IndependentlyEdited) {
                    conn.execute("UPDATE scene SET summary = 'An independent edit after publication' WHERE id = ?1", [&edited_scene])?;
                } else if matches!(mode, LegacyOrdinaryManuscript::Unchanged) {
                    // Even if the wall-clock values coincide, the accepted save
                    // and the later host replacement have different write stamps.
                    conn.execute("UPDATE scene SET updated_at = ?1 WHERE id = ?2", (accepted_updated_at, &edited_scene))?;
                }
                Ok(())
            }).await.unwrap();
            std::fs::remove_file(&selected).unwrap();
            let current_manuscript = reopened.get_scene(&scene_id).await.unwrap();
            assert_eq!(current_manuscript.full_text, manuscript.full_text);
            match mode {
                LegacyOrdinaryManuscript::Changed => {
                    assert_eq!(current_manuscript.summary, "Repair the continuity package");
                    assert_ne!(current_manuscript.summary, manuscript.summary);
                }
                LegacyOrdinaryManuscript::IndependentlyEdited => {
                    assert_eq!(
                        current_manuscript.summary,
                        "An independent edit after publication"
                    );
                }
                LegacyOrdinaryManuscript::Unchanged | LegacyOrdinaryManuscript::Accepted => {
                    assert_eq!(
                        serde_json::to_value(&current_manuscript).unwrap(),
                        serde_json::to_value(&manuscript).unwrap()
                    );
                }
            }
            let before = counts().await;
            assert_eq!(before.0, 1);
            let mut repair = stale_draft.clone();
            repair["full_text"] = "_keep_existing_".into();
            repair["summary"] = "A later verified continuity repair".into();
            let result = host_router
                .call_tool("authoring_save_scene_draft", repair.as_object())
                .await
                .unwrap();
            let persisted = reopened.get_scene(&scene_id).await.unwrap();
            assert_eq!(persisted.full_text, current_manuscript.full_text);
            if matches!(mode, LegacyOrdinaryManuscript::Accepted) {
                assert_eq!(result.is_error, Some(true), "{result:?}");
                let message = format!("{result:?}");
                assert!(
                    message.contains("matches the live manuscript"),
                    "{result:?}"
                );
                assert!(
                    message.contains("review the current manuscript"),
                    "{result:?}"
                );
                assert_eq!(persisted.summary, manuscript.summary);
                assert_eq!(counts().await, before);
            } else {
                assert_eq!(result.is_error, Some(false), "{mode:?}: {result:?}");
                assert_eq!(persisted.summary, "A later verified continuity repair");
                let (_, _, rows, _) = reopened
                    .get_authoring_run(&fx.run_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(rows[0].revise_attempts, 2);
                assert!(rows[0].verify_status.is_none());
                assert!(
                    root.join(rows[0].scene_artifact_path.as_ref().unwrap())
                        .is_file()
                );
                assert_eq!(
                    counts().await,
                    (before.0, before.1 + 1, before.2, before.3 + 1)
                );
            }
            verify_shutdown(fx).await;
            return;
        }
        if interrupt_recovery_publication {
            let before_fresh_save = counts().await;
            let mut fresh_draft = stale_draft.clone();
            fresh_draft["full_text"] = "The fresh host revision.".into();
            fresh_draft["summary"] = "Freshly authorized revision".into();
            fresh_draft["tone"] = "solemn".into();
            for _ in 0..2 {
                let handoff = host_router
                    .call_tool("authoring_execute_next", host.as_object())
                    .await
                    .unwrap();
                assert_eq!(handoff.is_error, Some(false), "{handoff:?}");
                let payload = handoff.structured_content.unwrap();
                let id = payload["handoff_id"]
                    .as_str()
                    .expect("fresh handoff must carry its ID");
                assert!(payload["message"].as_str().unwrap().contains(id));
                if let Some(expected) = fresh_draft.get("handoff_id") {
                    assert_eq!(expected, id);
                }
                fresh_draft["handoff_id"] = id.into();
            }
            let obsolete = host_router
                .call_tool("authoring_save_scene_draft", stale_draft.as_object())
                .await
                .unwrap();
            assert_eq!(obsolete.is_error, Some(true), "{obsolete:?}");
            assert!(format!("{obsolete:?}").contains("handoff_id"));
            assert_eq!(counts().await, before_fresh_save);
            if interrupt_host_publication {
                let before = reopened
                    .get_authoring_run_with_plan_revisions(&fx.run_id)
                    .await
                    .unwrap()
                    .unwrap();
                pool.write(|conn| {
                    conn.execute_batch(
                        "CREATE TRIGGER interrupt_host_publication
                        BEFORE INSERT ON authoring_run_scene WHEN NEW.revise_attempts = 2
                        BEGIN SELECT RAISE(ABORT, 'interrupt host publication'); END;",
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
                let failed = host_router
                    .call_tool("authoring_save_scene_draft", fresh_draft.as_object())
                    .await
                    .unwrap();
                assert_eq!(failed.is_error, Some(true), "{failed:?}");
                assert!(
                    format!("{failed:?}").contains("interrupt host publication"),
                    "{failed:?}"
                );
                let restart_pool = SqlitePool::open(&db_path).await.unwrap();
                let restart = SqliteSpindleService::new(Repository::with_model_router(
                    restart_pool.clone(),
                    fx.data_dir.clone(),
                    fx.svc.repository().model_router().clone(),
                ));
                let restart_router = ToolRouter::with_tool_profile_and_serialization(
                    restart.clone(),
                    Some("workflow-authoring".into()),
                    Arc::new(ToolSerializationState::default()),
                );
                let after = restart
                    .repository()
                    .get_authoring_run_with_plan_revisions(&fx.run_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_eq!(
                    after.2[0].scene_artifact_path,
                    before.2[0].scene_artifact_path
                );
                assert_eq!(counts().await, (1, before_fresh_save.1 + 1, 2, 1));
                for payload in [&host, &agent] {
                    let next = restart_router
                        .call_tool("authoring_execute_next", payload.as_object())
                        .await
                        .unwrap();
                    assert_eq!(next.is_error, Some(true), "{next:?}");
                    assert!(format!("{next:?}").contains("_keep_existing_"), "{next:?}");
                }
                assert!(after.4 > before.4);
                restart_pool
                    .write(|conn| {
                        conn.execute_batch("DROP TRIGGER interrupt_host_publication")?;
                        Ok(())
                    })
                    .await
                    .unwrap();
                let spent = restart_router
                    .call_tool("authoring_save_scene_draft", fresh_draft.as_object())
                    .await
                    .unwrap();
                assert_eq!(spent.is_error, Some(true), "{spent:?}");
                let mut repair = fresh_draft.clone();
                repair.as_object_mut().unwrap().remove("handoff_id");
                repair["full_text"] = "_keep_existing_".into();
                let completed = restart_router
                    .call_tool("authoring_save_scene_draft", repair.as_object())
                    .await
                    .unwrap();
                assert_eq!(completed.is_error, Some(false), "{completed:?}");
                assert_eq!(counts().await, (1, before_fresh_save.1 + 1, 2, 2));
                let saved = restart.repository().get_scene(&scene_id).await.unwrap();
                assert_eq!(saved.full_text, "The fresh host revision.");
                assert_eq!(saved.summary, "Freshly authorized revision");
                let after_repair = restart
                    .repository()
                    .get_authoring_run_with_plan_revisions(&fx.run_id)
                    .await
                    .unwrap()
                    .unwrap();
                assert_ne!(
                    after_repair.2[0].scene_artifact_path,
                    before.2[0].scene_artifact_path
                );
                assert!(after_repair.2[0].verify_status.is_none());
                verify_shutdown(fx).await;
                return;
            }
            let mut replay = fresh_draft.clone();
            replay["full_text"] = "The same handoff ID overwrote the first host save.".into();
            let before_accept = tokio::sync::Barrier::new(3);
            let after_consume = tokio::sync::Barrier::new(3);
            let after_rivals = tokio::sync::Barrier::new(3);
            let (repeat, competing, renewed) =
                tokio::time::timeout(Duration::from_secs(15), async {
                    tokio::join!(
                        async {
                            let repeat = host_router
                                .handle_authoring_execute_next_with_seam(
                                    serde_json::from_value(host.clone()).unwrap(),
                                    || async {
                                        before_accept.wait().await;
                                        after_consume.wait().await;
                                    },
                                )
                                .await;
                            after_rivals.wait().await;
                            repeat
                        },
                        async {
                            let competing = host_router
                                .handle_authoring_save_scene_draft_with_seams(
                                    serde_json::from_value(replay.clone()).unwrap(),
                                    || async {
                                        before_accept.wait().await;
                                        after_consume.wait().await;
                                    },
                                    || async {},
                                )
                                .await;
                            after_rivals.wait().await;
                            competing
                        },
                        async {
                            before_accept.wait().await;
                            fx.router
                                .handle_authoring_save_scene_draft_with_seams(
                                    serde_json::from_value(fresh_draft.clone()).unwrap(),
                                    || async {},
                                    || async {
                                        let (_, _, rows, _, _, _) = reopened
                                            .get_authoring_run_with_plan_revisions(&fx.run_id)
                                            .await
                                            .unwrap()
                                            .unwrap();
                                        assert_eq!(rows[0].revise_attempts, 1);
                                        assert_eq!(
                                            reopened.get_scene(&scene_id).await.unwrap().full_text,
                                            "The fresh host revision."
                                        );
                                        after_consume.wait().await;
                                        after_rivals.wait().await;
                                    },
                                )
                                .await
                        }
                    )
                })
                .await
                .expect("handoff / host write interleave timed out");
            assert!(renewed.is_ok(), "{renewed:?}");
            let repeat_error = repeat.unwrap_err();
            assert!(
                format!("{repeat_error:#}").contains("_keep_existing_"),
                "{repeat_error:#}"
            );
            let competing_error = competing.unwrap_err();
            assert!(
                format!("{competing_error:#}").contains("stale host draft handoff"),
                "{competing_error:#}"
            );

            assert_eq!(
                reopened.get_scene(&scene_id).await.unwrap().full_text,
                "The fresh host revision."
            );
            let spent = host_router
                .call_tool("authoring_save_scene_draft", replay.as_object())
                .await
                .unwrap();
            assert_eq!(spent.is_error, Some(true), "{spent:?}");
            assert_eq!(counts().await, (1, before_fresh_save.1 + 1, 2, 2));
        } else {
            assert_eq!(counts().await, (1, 1, 2, 1));
            assert_eq!(
                reopened.get_scene(&scene_id).await.unwrap().full_text,
                manuscript.full_text
            );
        }
    }
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_ac_ordinary_redeemed_reply_cannot_replace_a_later_redraft() {
    check_review_ac_replacement_replay(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_ac_interrupted_redeemed_reply_cannot_replace_a_later_redraft() {
    check_review_ac_replacement_replay(true).await;
}

async fn check_review_ac_replacement_replay(interrupt_prior_replacement: bool) {
    use crate::tools::{ToolRouter, ToolSerializationState};
    let mut fx = mining_run_fixture("", Some("disabled")).await;
    let mut prior = serde_json::to_value(host_run_target_save(&fx)).unwrap();
    prior["full_text"] = "The ordinary host draft that was already accepted.".into();
    let offer = execute_next(&fx).await;
    assert!(
        offer["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required")
    );
    assert!(offer.get("handoff_id").is_none(), "{offer:?}");
    let first = fx
        .router
        .call_tool("authoring_save_scene_draft", prior.as_object())
        .await
        .unwrap();
    assert_eq!(first.is_error, Some(false), "{first:?}");
    let scene_id = first.structured_content.unwrap()["scene_id"]
        .as_str()
        .unwrap()
        .to_owned();
    let reopen = |service| {
        ToolRouter::with_tool_profile_and_serialization(
            service,
            Some("workflow-authoring".to_owned()),
            std::sync::Arc::new(ToolSerializationState::default()),
        )
    };

    if interrupt_prior_replacement {
        request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
        let offer = execute_next(&fx).await;
        assert!(
            offer["message"]
                .as_str()
                .unwrap()
                .contains("Host draft required")
        );
        prior["full_text"] =
            "The first replacement kept through an interrupted publication.".into();
        prior["handoff_id"] = offer["handoff_id"]
            .as_str()
            .expect("replacement offer must have an identity")
            .into();
        let (wrote, written) = tokio::sync::oneshot::channel();
        let manuscript = fx.router.handle_authoring_save_scene_draft_with_seams(
            serde_json::from_value(prior.clone()).unwrap(),
            || async {},
            || async {
                wrote.send(()).unwrap();
                std::future::pending::<()>().await;
            },
        );
        tokio::select! {
            result = manuscript => panic!("replacement unexpectedly returned: {result:?}"),
            signal = written => signal.unwrap(),
        }
        let db = reopen_host_run_target_fixture(&fx).await;
        fx.router = reopen(SqliteSpindleService::new(db));
        let resumed = execute_next(&fx).await;
        assert!(
            resumed["message"]
                .as_str()
                .unwrap()
                .contains("Recovered saved draft"),
            "{resumed:?}"
        );
        let spent = fx
            .router
            .call_tool("authoring_save_scene_draft", prior.as_object())
            .await
            .unwrap();
        assert_eq!(spent.is_error, Some(true), "{spent:?}");
    }

    let previous = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let previous_bytes = std::fs::read(&previous).unwrap();
    let files = scene_generation_files(&previous);
    let edit = "The independent operator edit that the delayed host must not overwrite.";
    fx.svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: fx.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: edit.to_owned(),
            summary: "Independent operator edit.".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let db = reopen_host_run_target_fixture(&fx).await;
    fx.router = reopen(SqliteSpindleService::new(db.clone()));
    let no_offer = fx
        .router
        .call_tool("authoring_save_scene_draft", prior.as_object())
        .await
        .unwrap();
    assert_eq!(no_offer.is_error, Some(true), "{no_offer:?}");
    assert_eq!(db.get_scene(&scene_id).await.unwrap().full_text, edit);

    let offer = execute_next(&fx).await;
    assert!(
        offer["message"]
            .as_str()
            .unwrap()
            .contains("Host draft required"),
        "{offer:?}"
    );
    let repeat = execute_next(&fx).await;
    assert_eq!(repeat["handoff_id"], offer["handoff_id"]);
    let (_, _, before, _, before_stamp, _) = db
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let histories = db.list_scene_versions(&scene_id).await.unwrap();
    let replay = fx
        .router
        .call_tool("authoring_save_scene_draft", prior.as_object())
        .await
        .unwrap();
    let mut wrong = prior.clone();
    wrong["handoff_id"] = "not-the-current-handoff".into();
    let wrong_reply = fx
        .router
        .call_tool("authoring_save_scene_draft", wrong.as_object())
        .await
        .unwrap();
    assert_eq!(wrong_reply.is_error, Some(true), "{wrong_reply:?}");
    let (_, _, after, _, after_stamp, _) = db
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let durable = db.get_scene(&scene_id).await.unwrap();
    let history_after = db.list_scene_versions(&scene_id).await.unwrap();
    eprintln!(
        "interrupted={interrupt_prior_replacement} prior_id={:?} current_id={:?} replay_error={:?} pointer_before={:?} pointer_changed={} stamp_changed={} histories={}->{} prose={:?}",
        prior.get("handoff_id"),
        offer.get("handoff_id"),
        replay.is_error,
        before[0].scene_artifact_path,
        before[0].scene_artifact_path != after[0].scene_artifact_path,
        before_stamp != after_stamp,
        histories.len(),
        history_after.len(),
        durable.full_text
    );
    assert_eq!(std::fs::read(&previous).unwrap(), previous_bytes);
    assert_eq!(
        durable.full_text, edit,
        "a redeemed reply overwrote prose after the new offer: {replay:?}"
    );
    assert_eq!(replay.is_error, Some(true), "{replay:?}");
    assert_eq!(after[0].scene_artifact_path, before[0].scene_artifact_path);
    assert_eq!(after_stamp, before_stamp);
    assert_eq!(history_after.len(), histories.len());
    assert_eq!(scene_generation_files(&previous), files);

    let id = offer["handoff_id"]
        .as_str()
        .expect("replacement offer must have an identity");
    assert_ne!(prior["handoff_id"], id);
    let mut fresh = prior;
    fresh["handoff_id"] = id.into();
    fresh["full_text"] = "The draft from the current replacement offer.".into();
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", fresh.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    assert_eq!(
        db.get_scene(&scene_id).await.unwrap().full_text,
        fresh["full_text"].as_str().unwrap()
    );
    assert_eq!(
        db.list_scene_versions(&scene_id).await.unwrap().len(),
        histories.len() + 1
    );
    let path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    let bytes = std::fs::read(&path).unwrap();
    let files = scene_generation_files(&path);
    let reopened = reopen_host_run_target_fixture(&fx).await;
    fx.router = reopen(SqliteSpindleService::new(reopened.clone()));
    let spent = fx
        .router
        .call_tool("authoring_save_scene_draft", fresh.as_object())
        .await
        .unwrap();
    assert_eq!(spent.is_error, Some(true), "{spent:?}");
    assert_eq!(
        reopened.list_scene_versions(&scene_id).await.unwrap().len(),
        histories.len() + 1
    );
    assert_eq!(
        selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await,
        path
    );
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
    assert_eq!(scene_generation_files(&path), files);
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_ac_replacement_without_a_persisted_id_requires_a_new_offer() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let old = "The watch waited for a fresh offer.";
    host_draft_and_save_scene_1(&fx, old).await;
    let original_path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    execute_next(&fx).await;
    let repo = reopen_host_run_target_fixture(&fx).await;
    let run_id = fx.run_id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE authoring_run_scene SET draft_diagnostics =
                    json_remove(draft_diagnostics, '$.host_revision_handoff')
                 WHERE authoring_run_id = ?1",
                [run_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let (_, _, before, _, stamp, _) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let scene_id = before[0].scene_id.as_deref().unwrap();
    let files = scene_generation_files(&original_path);
    reject_stale_replacement_selection(
        &repo,
        &fx.run_id,
        "scenes/chapter-0001/stale-replacement.json",
    )
    .await;
    let input = serde_json::to_value(host_run_target_save(&fx)).unwrap();
    let rejected = fx
        .router
        .call_tool("authoring_save_scene_draft", input.as_object())
        .await
        .unwrap();
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert!(format!("{rejected:?}").contains("authoring_execute_next"));
    let (_, _, after, _, after_stamp, _) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_stamp, stamp);
    assert_eq!(after[0].scene_artifact_path, before[0].scene_artifact_path);
    assert_eq!(repo.get_scene(scene_id).await.unwrap().full_text, old);
    assert!(repo.list_scene_versions(scene_id).await.unwrap().is_empty());
    assert_eq!(scene_generation_files(&original_path), files);
    let renewed = execute_next(&fx).await;
    assert!(renewed["handoff_id"].is_string(), "{renewed:?}");
    shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn review_ac_replacement_offer_renews_after_same_row_plan_content_changes() {
    let fx = mining_run_fixture("", Some("disabled")).await;
    let old = "The original watch had already ended.";
    host_draft_and_save_scene_1(&fx, old).await;
    let path = selected_scene_artifact(&fx.svc, &fx.run_id, 1, 1).await;
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let repo = reopen_host_run_target_fixture(&fx).await;
    let run_id = fx.run_id.clone();
    // Exercise renewal for a tracked replacement even on the pre-fix code.
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE authoring_run_scene SET draft_diagnostics =
                json_set(COALESCE(draft_diagnostics, '{}'), '$.host_revision_handoff', 'retired')
             WHERE authoring_run_id = ?1",
                [run_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let offer = execute_next(&fx).await;
    assert_eq!(execute_next(&fx).await["handoff_id"], offer["handoff_id"]);
    request_scene_redraft(&fx.router, &fx.project_id, &fx.run_id).await;
    let reset_offer = execute_next(&fx).await;
    assert_ne!(reset_offer["handoff_id"], offer["handoff_id"]);
    let old_id = reset_offer["handoff_id"].as_str().unwrap();
    let plan = repo
        .list_chapter_plans_by_project(&fx.project_id)
        .await
        .unwrap()
        .remove(0);
    let plan_id = plan.id.clone();
    let (_, _, before, _, _, old_plan_revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    repo.pool().write(move |conn| {
        conn.execute(
            "UPDATE chapter_plan SET scenes = json_set(scenes, '$[0].summary', 'The watch should cross the bridge')
             WHERE id = ?1",
            [plan_id],
        )?;
        Ok(())
    }).await.unwrap();
    let refreshed = execute_next(&fx).await;
    let new_id = refreshed["handoff_id"].as_str().unwrap();
    let (_, _, current, _, revision, new_plan_revisions) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    let reloaded = repo.get_chapter_plan(&plan.id).await.unwrap();
    assert_ne!(reloaded.scenes[0].summary, plan.scenes[0].summary);
    assert_eq!(new_plan_revisions, old_plan_revisions);
    assert_eq!(
        current[0].replacement_for_revision,
        before[0].replacement_for_revision
    );
    let mut prior = serde_json::to_value(host_run_target_save(&fx)).unwrap();
    prior["handoff_id"] = old_id.into();
    let files = scene_generation_files(&path);
    let rejected = fx
        .router
        .call_tool("authoring_save_scene_draft", prior.as_object())
        .await
        .unwrap();
    let scene_id = current[0].scene_id.as_deref().unwrap();
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        old,
        "{rejected:?}"
    );
    assert_eq!(rejected.is_error, Some(true), "{rejected:?}");
    assert_ne!(
        old_id, new_id,
        "changed plan content reused its prior offer"
    );
    let (_, _, after, _, after_revision, _) = repo
        .get_authoring_run_with_plan_revisions(&fx.run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(after_revision, revision);
    assert_eq!(after[0].scene_artifact_path, current[0].scene_artifact_path);
    assert_eq!(scene_generation_files(&path), files);
    assert!(repo.list_scene_versions(scene_id).await.unwrap().is_empty());
    prior["handoff_id"] = new_id.into();
    let saved = fx
        .router
        .call_tool("authoring_save_scene_draft", prior.as_object())
        .await
        .unwrap();
    assert_eq!(saved.is_error, Some(false), "{saved:?}");
    assert_eq!(repo.list_scene_versions(scene_id).await.unwrap().len(), 1);
    shutdown(fx).await;
}

fn scene_generation_files(original: &std::path::Path) -> Vec<std::ffi::OsString> {
    let mut files = std::fs::read_dir(original.parent().unwrap())
        .unwrap()
        .map(|entry| entry.unwrap().file_name())
        .collect::<Vec<_>>();
    files.sort_unstable();
    files
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn host_revision_requires_handoff_after_findings() {
    let fx = verify_run_fixture(true, Some(2)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let repo = fx.svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].verify_status.as_deref(), Some("findings"));
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    let edit = "The author changed the description after the scene verification.";
    assert_eq!(
        fx.svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: fx.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: edit.into(),
                summary: "Independent General edit.".into(),
                content_rating: ContentRating::General,
                tone: Some("grim".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .scene_id,
        scene_id
    );
    let reply = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id,
        "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": "Stale revision that never acquired a source offer.",
        "summary": "Unbound host revision.", "content_rating": "general", "tone": "solemn",
        "continuity_notes": ["No durable changes."]
    });
    let result = fx
        .router
        .call_tool("authoring_save_scene_draft", reply.as_object())
        .await
        .unwrap();
    let persisted = repo.get_scene(scene_id).await.unwrap();
    assert_eq!(
        persisted.full_text, edit,
        "source-blind save replaced the author edit: {result:?}"
    );
    assert_eq!(result.is_error, Some(true), "{result:?}");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].revise_attempts, 0);
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn keep_existing_cannot_relabel_after_independent_rating_change() {
    for issue_offer in [false, true] {
        let fx = verify_run_fixture(true, Some(2)).await;
        verify_execute_next(&fx).await;
        verify_execute_next(&fx).await;
        let position = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
        let handoff_id = if issue_offer {
            let offer = fx
                .router
                .call_tool("authoring_execute_next", position.as_object())
                .await
                .unwrap()
                .structured_content
                .unwrap();
            assert!(offer["handoff_id"].is_string());
            offer["handoff_id"].clone()
        } else {
            serde_json::Value::Null
        };
        let repo = fx.svc.repository();
        let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
        let scene_id = rows[0].scene_id.as_deref().unwrap();
        let edit = "The author independently saved new Mature-rated prose.";
        assert_eq!(
            fx.svc
                .save_scene_draft(SaveSceneDraftInput {
                    project_id: fx.project_id.clone(),
                    book_number: 1,
                    chapter_number: 1,
                    scene_order: 1,
                    full_text: edit.into(),
                    summary: "Independent Mature edit.".into(),
                    content_rating: ContentRating::Mature,
                    tone: Some("grim".into()),
                    ..Default::default()
                })
                .await
                .unwrap()
                .scene_id,
            scene_id
        );

        let reply = serde_json::json!({
            "project_id": fx.project_id, "run_id": fx.run_id, "handoff_id": handoff_id,
            "book_number": 1, "chapter_number": 1, "scene_order": 1,
            "full_text": "_keep_existing_", "summary": "Stale continuity repair.",
            "content_rating": "general", "tone": "solemn",
            "continuity_notes": ["No durable changes."]
        });
        let result = fx
            .router
            .call_tool("authoring_save_scene_draft", reply.as_object())
            .await
            .unwrap();
        let persisted = repo.get_scene(scene_id).await.unwrap();
        assert_eq!(persisted.full_text, edit);
        assert_eq!(
            persisted.content_rating,
            ContentRating::Mature.as_db_str(),
            "keep-existing downgraded the author's manuscript: {result:?}"
        );
        assert_eq!(result.is_error, Some(true), "{result:?}");
        let reason = if issue_offer {
            "host revision source changed"
        } else {
            "_keep_existing_ cannot lower the saved manuscript rating"
        };
        assert!(format!("{result:?}").contains(reason), "{result:?}");
        let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
        assert_eq!(rows[0].revise_attempts, 0);
        verify_shutdown(fx).await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn interrupted_host_recovery_rejects_a_changed_manuscript() {
    let fx = verify_run_fixture(true, Some(2)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let position = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    let offer = fx
        .router
        .call_tool("authoring_execute_next", position.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert!(offer["handoff_id"].is_string());
    let mut reply = serde_json::json!({
        "project_id": fx.project_id, "run_id": fx.run_id, "handoff_id": offer["handoff_id"],
        "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": "The warden waited in silence by the lamp.", "summary": "The warden stays.",
        "content_rating": "general", "tone": "solemn",
        "continuity_notes": ["The warden remains in the chamber."]
    });
    let (published, committed) = tokio::sync::oneshot::channel();
    let save = fx.router.handle_authoring_save_scene_draft_with_seams(
        serde_json::from_value(reply.clone()).unwrap(),
        || async {},
        || async {
            published.send(()).unwrap();
            std::future::pending::<()>().await;
        },
    );
    tokio::select! {
        result = save => panic!("host save returned before publication: {result:?}"),
        result = committed => result.unwrap(),
    }
    let repo = fx.svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        reply["full_text"].as_str().unwrap()
    );
    let edit = "The warden left through the western door.";
    let edit_summary = "The warden leaves.";
    assert_eq!(
        fx.svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: fx.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: edit.into(),
                summary: edit_summary.into(),
                content_rating: ContentRating::General,
                tone: Some("grim".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .scene_id,
        scene_id
    );

    let status = fx
        .router
        .call_tool("authoring_execute_next", position.as_object())
        .await
        .unwrap();
    assert!(
        format!("{status:?}").contains("manuscript changed after the interrupted write"),
        "{status:?}"
    );
    // Follow the production instructions with the interrupted save's continuity package.
    reply["handoff_id"] = serde_json::Value::Null;
    reply["full_text"] = "_keep_existing_".into();
    let result = fx
        .router
        .call_tool("authoring_save_scene_draft", reply.as_object())
        .await
        .unwrap();
    let persisted = repo.get_scene(scene_id).await.unwrap();
    assert_eq!(persisted.full_text, edit);
    assert_eq!(
        persisted.summary, edit_summary,
        "recovery rebound an obsolete package: {result:?}"
    );
    assert_eq!(result.is_error, Some(true), "{result:?}");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].revise_attempts, 0);
    verify_shutdown(fx).await;
}

fn run_composite_commit_payload(fx: &VerifyRunFixture, key: &str) -> serde_json::Value {
    serde_json::json!({
        "project_id": fx.project_id, "run_id": format!(" {} ", fx.run_id),
        "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": "Mara put down the lantern and left the gate before dawn.",
        "summary": "Mara leaves.", "content_rating": "general",
        "tone": "solemn", "authorship": "assistant", "idempotency_key": key
    })
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_composite_commit_rejects_findings_before_host_offer() {
    assert_composite_commit_preserves_pending_revision(false).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_composite_commit_rejects_findings_with_host_offer() {
    assert_composite_commit_preserves_pending_revision(true).await;
}

async fn assert_composite_commit_preserves_pending_revision(issue_offer: bool) {
    let fx = verify_run_fixture(true, Some(2)).await;
    verify_execute_next(&fx).await;
    verify_execute_next(&fx).await;
    let position = serde_json::json!({"project_id": fx.project_id, "run_id": fx.run_id});
    if issue_offer {
        let offer = fx
            .router
            .call_tool("authoring_execute_next", position.as_object())
            .await
            .unwrap()
            .structured_content
            .unwrap();
        assert!(offer["handoff_id"].is_string(), "{offer:?}");
    }
    let repo = fx.svc.repository();
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    let before = &rows[0];
    assert_eq!(before.phase, "draft_saved");
    assert_eq!(before.verify_status.as_deref(), Some("findings"));
    assert_eq!(before.replacement_for_revision, None);
    let scene_id = before.scene_id.as_deref().unwrap();
    let edit = "Mara refilled the lantern. She stayed to watch the old gate.";
    assert_eq!(
        fx.svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: fx.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: edit.into(),
                summary: "Mara stays.".into(),
                content_rating: ContentRating::Mature,
                tone: Some("solemn".into()),
                ..Default::default()
            })
            .await
            .unwrap()
            .scene_id,
        scene_id
    );
    let source = fx.svc.read_entity_by_id(scene_id).await.unwrap();
    let versions_before = repo.list_scene_versions(scene_id).await.unwrap().len();
    // Exercise the durable writer independently of the MCP preflight.
    let direct = run_composite_commit_payload(&fx, "pending-revision-direct");
    let writer = fx
        .svc
        .commit_scene(serde_json::from_value(direct).unwrap())
        .await;
    let after_writer = fx.svc.read_entity_by_id(scene_id).await.unwrap();
    let routed = run_composite_commit_payload(&fx, "pending-revision-mcp");
    let result = fx
        .router
        .call_tool("commit_scene", routed.as_object())
        .await
        .unwrap();
    let mut preview = routed.clone();
    preview["dry_run"] = true.into();
    let preview = fx
        .router
        .call_tool("commit_scene", preview.as_object())
        .await
        .unwrap();
    assert_eq!(preview.is_error, Some(false), "{preview:?}");
    assert_eq!(preview.structured_content.unwrap()["dry_run"], true);
    let saved = fx.svc.read_entity_by_id(scene_id).await.unwrap();
    let (_, _, after, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(
        after_writer["full_text"], edit,
        "the writer overwrote the author's edit: {writer:?}"
    );
    assert_eq!(
        saved, source,
        "the composite commit changed the manuscript: {result:?}"
    );
    let error = writer.unwrap_err();
    assert!(
        format!("{error:#}").contains("pending revision"),
        "{error:#}"
    );
    assert_eq!(result.is_error, Some(true), "{result:?}");
    assert!(
        format!("{result:?}").contains("authoring_save_scene_draft"),
        "{result:?}"
    );
    assert_eq!(after[0].phase, before.phase);
    assert_eq!(after[0].verify_status, before.verify_status);
    assert_eq!(after[0].revise_attempts, before.revise_attempts);
    assert_eq!(after[0].draft_diagnostics, before.draft_diagnostics);
    assert_eq!(
        repo.list_scene_versions(scene_id).await.unwrap().len(),
        versions_before
    );
    for key in ["pending-revision-direct", "pending-revision-mcp"] {
        assert!(repo.find_scene_commit_receipt(key).await.unwrap().is_none());
    }
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_composite_commit_preserves_the_ordinary_first_draft_and_receipt() {
    let fx = verify_run_fixture(true, Some(2)).await;
    let repo = fx.svc.repository();
    let (_, _, before, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(before[0].phase, "pending");
    let mut args = run_composite_commit_payload(&fx, "ordinary-first-draft");
    args["expected_phase"] = "pending".into();
    let result = fx
        .router
        .call_tool("commit_scene", args.as_object())
        .await
        .unwrap();
    assert_eq!(result.is_error, Some(false), "{result:?}");
    let (_, _, rows, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(rows[0].phase, "beats_annotated", "{result:?}");
    let scene_id = rows[0].scene_id.as_deref().unwrap();
    assert_eq!(
        repo.get_scene(scene_id).await.unwrap().full_text,
        args["full_text"].as_str().unwrap()
    );
    let receipt = fx
        .router
        .call_tool("commit_scene", args.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(receipt["idempotent_replay"], true);
    assert_eq!(
        receipt["operation_id"],
        result.structured_content.unwrap()["operation_id"]
    );
    verify_shutdown(fx).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn run_composite_commit_replays_an_accepted_receipt_without_consuming_current_findings() {
    let fx = verify_run_fixture(true, Some(2)).await;
    let repo = fx.svc.repository();
    let mut args = run_composite_commit_payload(&fx, "receipt-before-findings");
    args["expected_phase"] = "pending".into();
    // A live service commit can succeed before MCP publishes the run phase.
    let first = fx
        .svc
        .commit_scene(serde_json::from_value(args.clone()).unwrap())
        .await
        .unwrap();
    let run_id = fx.run_id.clone();
    let scene_id = first.scene_id.clone();
    repo.pool().write(move |conn| {
        conn.execute(
            "UPDATE authoring_run_scene SET scene_id = ?1, phase = 'draft_saved', verify_status = 'findings'
             WHERE authoring_run_id = ?2 AND chapter_number = 1 AND scene_order = 1",
            [&scene_id, &run_id],
        )
    }).await.unwrap();
    let replay = fx
        .router
        .call_tool("commit_scene", args.as_object())
        .await
        .unwrap()
        .structured_content
        .unwrap();
    assert_eq!(replay["idempotent_replay"], true);
    assert_eq!(replay["operation_id"], first.operation_id);
    let (_, _, after, _) = repo.get_authoring_run(&fx.run_id).await.unwrap().unwrap();
    assert_eq!(after[0].phase, "draft_saved");
    assert_eq!(after[0].verify_status.as_deref(), Some("findings"));
    assert_eq!(after[0].revise_attempts, 0);
    verify_shutdown(fx).await;
}
