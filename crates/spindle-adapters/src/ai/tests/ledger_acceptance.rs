use super::generation_lineage::{
    activate_generation_test_run, continuation, draft, project, read_generation_request, responses,
    service, start, usage,
};
use spindle_core::models::{GetModelUsageInput, SaveSceneDraftOperation, TestAgentInput};
use std::time::Duration;
use tokio::io::AsyncWriteExt;
use tokio::net::TcpListener;
use tokio::sync::oneshot;
use tokio::task::JoinHandle;

#[tokio::test]
async fn one_attempt_per_delivery_and_one_claim_per_scene() {
    const FIRST_RUN: &str = "authoring_run:ledger-first";
    const NEXT_RUN: &str = "authoring_run:ledger-next";
    const ORIGINAL: &str = "Mara reached for the latch.";
    const PREFIX: &str = "She checked the latch twice.\n\nWait.";
    const STITCHED: &str = "She checked the latch twice.\n\nWait.\n\nWait. Then she left.";

    let (endpoint, stop_provider, provider) = record_authoring_requests(responses(&[
        ("She checked the", "length", 10),
        ("latch twice.\n\nWait.", "length", 20),
        ("\n\nWait. Then she left.", "stop", 30),
        (r#"{"summary":"Mara checked the latch."}"#, "stop", 90),
    ]))
    .await;
    let tmp = tempfile::tempdir().unwrap();
    let svc = service(tmp.path(), &endpoint).await;
    let project = project(&svc, "Ledger scene").await;
    let opening = svc
        .save_scene_draft(draft(&project, 1, ORIGINAL, None))
        .await
        .unwrap();
    let scene_id = opening.scene_id;
    let source = svc.read_entity_by_id(&scene_id).await.unwrap();
    let branch = svc
        .repository()
        .active_branch_id_public(&project)
        .await
        .unwrap();

    activate_generation_test_run(&svc, &project, FIRST_RUN).await;
    let first = start(&svc, &project, "Draft the scene.", None).await;
    assert_eq!(first.output, "She checked the");
    let parent = first.generation_id.unwrap();
    let second = svc
        .continue_generation(continuation(
            Some(&project),
            &first.output,
            Some(parent.clone()),
        ))
        .await
        .unwrap();
    assert!(second.truncated);
    assert_eq!(second.output, "latch twice.\n\nWait.");
    let intermediate = second.generation_id.unwrap();

    // The client supplies the stitched prefix. The generation must still
    // inherit its first run and all of its calls after the active run changes.
    activate_generation_test_run(&svc, &project, NEXT_RUN).await;
    let final_reply = svc
        .continue_generation(continuation(
            Some(&project),
            PREFIX,
            Some(intermediate.clone()),
        ))
        .await
        .unwrap();
    assert!(!final_reply.truncated);
    assert_eq!(format!("{PREFIX}{}", final_reply.output), STITCHED);
    let leaf = final_reply.generation_id.unwrap();
    let auxiliary = svc
        .test_agent(TestAgentInput {
            agent_id: "test-agent".into(),
            route: Some("draft".into()),
            rating: Some("general".into()),
            project_id: Some(project.clone()),
            test_prompt: Some("Extract the continuity summary.".into()),
            prompt_template_id: Some("harness.scene_extract_decoupled".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(auxiliary.output, r#"{"summary":"Mara checked the latch."}"#);

    let mut save = draft(&project, 1, STITCHED, Some(leaf.clone()));
    save.save_operation = Some(SaveSceneDraftOperation {
        id: "attributed-scene-save".into(),
        branch_id: branch.clone(),
        source_revision: source["draft_source_revision"].as_str().unwrap().into(),
    });
    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER ledger_fail_save BEFORE INSERT ON draft_save_receipt
         BEGIN SELECT RAISE(ABORT, 'ledger fixture receipt failure'); END;",
            )
        })
        .await
        .unwrap();
    let rejected = svc.save_scene_draft(save.clone()).await.unwrap_err();
    assert!(format!("{rejected:#}").contains("ledger fixture receipt failure"));
    assert_eq!(
        svc.repository()
            .get_scene(&scene_id)
            .await
            .unwrap()
            .full_text,
        ORIGINAL
    );
    assert!(
        svc.repository()
            .list_scene_versions(&scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    assert_eq!(
        usage(&svc, &project, Some(scene_id.clone()))
            .await
            .total_calls,
        0
    );
    let unclaimed = usage(&svc, &project, None).await;
    assert_eq!(
        (
            unclaimed.total_calls,
            unclaimed.known_input_tokens,
            unclaimed.known_output_tokens
        ),
        (4, 150, 20)
    );
    assert!(unclaimed.calls.iter().all(|call| call.scene_id.is_none()));
    let receipt_ids = [parent, intermediate.clone(), leaf];
    for id in &receipt_ids {
        let receipt = svc
            .repository()
            .get_generation_receipt(id)
            .await
            .unwrap()
            .unwrap();
        assert!(
            receipt.claimed_scene_key.is_none(),
            "{id} was claimed by a failed save"
        );
    }

    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER ledger_fail_save"))
        .await
        .unwrap();
    let saved = svc.save_scene_draft(save.clone()).await.unwrap();
    assert_eq!(saved.scene_id, scene_id);
    let attributed = usage(&svc, &project, Some(scene_id.clone())).await;
    assert_eq!(
        (
            attributed.total_calls,
            attributed.known_input_tokens,
            attributed.known_output_tokens
        ),
        (3, 60, 15),
        "the retry must attribute each of the three producing calls once"
    );
    let written = svc.repository().get_scene(&saved.scene_id).await.unwrap();
    let expected_claim = format!(
        "{}|{}|{}|{}",
        written.project_id, written.book_number, written.chapter_number, written.scene_order
    );
    for id in &receipt_ids {
        let receipt = svc
            .repository()
            .get_generation_receipt(id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            receipt.claimed_scene_key.as_deref(),
            Some(expected_claim.as_str()),
            "{id} must claim the placement of saved scene {}",
            saved.scene_id
        );
    }

    let reuse = svc
        .save_scene_draft(draft(&project, 2, PREFIX, Some(intermediate)))
        .await;
    assert!(format!("{:#}", reuse.unwrap_err()).contains("already authorized a different scene"));
    assert!(
        svc.repository()
            .find_scene_by_natural_key(&project, &branch, 1, 1, 2)
            .await
            .unwrap()
            .is_none()
    );

    // Expiry and reopen force keyed replay to use the save receipt. Prohibit
    // writes to usage so a replay cannot silently re-attribute the same rows.
    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
                "UPDATE generation_receipt SET expires_at = 0;
         CREATE TRIGGER ledger_no_replay_attribution BEFORE UPDATE ON model_call
         BEGIN SELECT RAISE(ABORT, 'usage updated on replay'); END;",
            )
        })
        .await
        .unwrap();
    drop(svc);
    let reopened = service(tmp.path(), &endpoint).await;
    let replay = reopened.save_scene_draft(save).await.unwrap();
    assert_eq!(
        serde_json::to_value(&replay).unwrap(),
        serde_json::to_value(&saved).unwrap()
    );
    assert_eq!(
        reopened
            .repository()
            .get_scene(&scene_id)
            .await
            .unwrap()
            .full_text,
        STITCHED
    );
    assert_eq!(
        reopened
            .repository()
            .list_scene_versions(&scene_id)
            .await
            .unwrap()
            .len(),
        1
    );

    let calls = usage(&reopened, &project, Some(scene_id.clone())).await;
    assert_eq!(
        (
            calls.total_calls,
            calls.known_input_tokens,
            calls.known_output_tokens
        ),
        (3, 60, 15)
    );
    let mut charges: Vec<_> = calls
        .calls
        .iter()
        .map(|call| call.usage.as_ref().unwrap().input_tokens.unwrap())
        .collect();
    charges.sort_unstable();
    assert_eq!(charges, [10, 20, 30]);
    assert!(
        calls
            .calls
            .iter()
            .all(|call| call.run_id.as_deref() == Some(FIRST_RUN))
    );
    let call_ids = |calls: &[spindle_core::models::ModelCallRecord]| {
        calls
            .iter()
            .map(|call| call.id.clone())
            .collect::<std::collections::BTreeSet<_>>()
    };
    let before_ids = call_ids(&attributed.calls);
    assert_eq!(call_ids(&calls.calls), before_ids);
    let all = usage(&reopened, &project, None).await;
    assert_eq!(
        (
            all.total_calls,
            all.known_input_tokens,
            all.known_output_tokens
        ),
        (4, 150, 20)
    );
    assert_eq!(call_ids(&all.calls), call_ids(&unclaimed.calls));
    let next = reopened
        .get_model_usage(GetModelUsageInput {
            project_id: Some(project),
            run_id: Some(NEXT_RUN.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(
        (
            next.total_calls,
            next.known_input_tokens,
            next.known_output_tokens
        ),
        (1, 90, 5)
    );
    assert!(next.calls[0].scene_id.is_none());

    stop_provider.send(()).unwrap();
    let captures = provider.await.unwrap();
    assert_eq!(
        captures.len(),
        4,
        "three draft POSTs and one extraction POST across generation and save replay"
    );
    for (index, prefix) in [(1, first.output.as_str()), (2, PREFIX)] {
        let request: serde_json::Value = serde_json::from_str(&captures[index]).unwrap();
        assert_eq!(request["messages"][2]["content"], prefix);
    }
}

async fn record_authoring_requests(
    replies: Vec<(u16, String)>,
) -> (String, oneshot::Sender<()>, JoinHandle<Vec<String>>) {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let endpoint = format!("http://{}/v1", listener.local_addr().unwrap());
    let (stop, mut stopped) = oneshot::channel();
    let provider = tokio::spawn(async move {
        let mut captures = Vec::new();
        let mut replies = replies.into_iter();
        loop {
            let (mut connection, _) = tokio::select! {
                biased;
                accepted = listener.accept() => accepted.unwrap(),
                _ = &mut stopped => return captures,
            };
            let request = tokio::time::timeout(
                Duration::from_secs(5),
                read_generation_request(&mut connection),
            )
            .await
            .expect("provider request body");
            captures.push(request);
            // Keep answering after the scripted replies are spent. Use a
            // non-retryable error so an unexpected call returns promptly.
            let scripted = replies.next();
            let expected = scripted.is_some();
            let (status, body) = scripted
                .unwrap_or_else(|| (400, r#"{"error":"unexpected provider request"}"#.into()));
            let response = format!(
                "HTTP/1.1 {status} Fixture\r\ncontent-type: application/json\r\ncontent-length: {}\r\nconnection: close\r\n\r\n{body}",
                body.len()
            );
            let sent = connection.write_all(response.as_bytes()).await;
            if expected {
                sent.expect("scripted provider response");
            }
        }
    });
    (endpoint, stop, provider)
}
