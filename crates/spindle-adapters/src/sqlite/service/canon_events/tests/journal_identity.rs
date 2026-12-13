use super::*;
use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

async fn legacy_promise(svc: &SqliteSpindleService, name: &str) -> (CreateProjectOutput, String) {
    let (project, promise) = promise_rewind_fixture(svc, name).await;
    svc.set_canon_cutover_mode(
        &project.project_id,
        CanonCutoverModeV1::Legacy,
        "legacy journal",
    )
    .await
    .unwrap();
    (project, promise)
}

async fn branch(svc: &SqliteSpindleService, project: &CreateProjectOutput, name: &str) -> String {
    svc.create_branch(CreateBranchInput {
        project_id: project.project_id.clone(),
        name: name.into(),
        branch_type: "what_if".into(),
        description: None,
        parent_branch_id: Some(project.branch_id.clone()),
    })
    .await
    .unwrap()
    .branch_id
}

async fn switch(svc: &SqliteSpindleService, project: &CreateProjectOutput, branch_id: &str) {
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: branch_id.into(),
    })
    .await
    .unwrap();
}

async fn ratified(
    svc: &SqliteSpindleService,
    project: &CreateProjectOutput,
    branch_id: &str,
    watermark: Option<i64>,
) -> CanonStateViewV1 {
    svc.canon_state_at(
        &project.project_id,
        branch_id,
        CanonCursorV1::unbounded(),
        CanonTier::Ratified,
        watermark,
    )
    .await
    .unwrap()
}

async fn backfill(svc: &SqliteSpindleService, project: &CreateProjectOutput) {
    svc.backfill_project_canon(&project.project_id)
        .await
        .unwrap();
}

#[tokio::test]
async fn retained_child_and_sibling_keep_their_imported_decisions_when_parent_rewinds() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = legacy_promise(&svc, "Retained legacy journals").await;
    let save = rewind_promise_save_point(&svc, &project, "Before parent and child edits").await;
    let child = branch(&svc, &project, "Child").await;
    let sibling = branch(&svc, &project, "Sibling").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 3, None).await;
    switch(&svc, &project, &sibling).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    switch(&svc, &project, &project.branch_id).await;
    backfill(&svc, &project).await;

    // Model the historical [index, event] source map with a JSON null in
    // place of an omitted optional receipt field.
    let journal = svc
        .repository()
        .get_narrative_promise(&promise)
        .await
        .unwrap();
    for (index, branch_id) in [(1, &child), (2, &sibling)] {
        let event = &journal.status_history[index];
        let key = format!("{promise}:journal-event:{}", event.id);
        let [mut source_map] = svc
            .list_canon_source_maps(
                &project.project_id,
                Some(branch_id),
                Some("narrative_promise"),
            )
            .await
            .unwrap()
            .into_iter()
            .filter(|entry| entry.legacy_primary_key == key)
            .collect::<Vec<_>>()
            .try_into()
            .unwrap();
        let mut legacy_event = serde_json::to_value(event).unwrap();
        legacy_event["source_scene_revision"] = serde_json::Value::Null;
        source_map.raw_snapshot_json =
            serde_json::to_string_pretty(&(index + 1, legacy_event)).unwrap();
        svc.upsert_canon_source_map(source_map).await.unwrap();
    }

    let mut original = Vec::new();
    for (branch_id, status) in [
        (&child, PromiseThreadStatus::Abandoned),
        (&sibling, PromiseThreadStatus::Reinforced),
    ] {
        let state = ratified(&svc, &project, branch_id, None).await;
        let thread = &state.open_threads[&promise];
        assert_eq!(thread.status, status);
        original.push((
            branch_id,
            state.decision_watermark,
            thread.transitions.last().unwrap().clone(),
            status,
        ));
    }

    restore_promise_save_point(&svc, &project, &save).await;
    let retained = svc
        .repository()
        .get_narrative_promise(&promise)
        .await
        .unwrap();
    let retained_ids: Vec<_> = retained
        .status_history
        .iter()
        .map(|event| &event.id)
        .collect();
    assert_eq!(
        retained_ids,
        [&journal.status_history[1].id, &journal.status_history[2].id]
    );
    backfill(&svc, &project).await;

    for (branch_id, watermark, transition, status) in original {
        let live = ratified(&svc, &project, branch_id, None).await;
        let thread = &live.open_threads[&promise];
        assert_eq!(thread.status, status);
        assert_eq!(
            thread.transitions.last(),
            Some(&transition),
            "retained {branch_id} journal decision"
        );
        let historical = ratified(&svc, &project, branch_id, Some(watermark)).await;
        assert_eq!(
            historical.open_threads[&promise].transitions.last(),
            Some(&transition)
        );
        let events = svc
            .list_canon_events_for_lineage(&project.project_id, branch_id)
            .await
            .unwrap();
        assert_eq!(
            events
                .iter()
                .filter(|event| event.branch_id == *branch_id && event.predicate == "promise")
                .count(),
            1
        );
    }
}

#[tokio::test]
async fn backfill_keeps_a_child_withdrawal_after_the_parent_rewinds() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = legacy_promise(&svc, "Withdrawn legacy journal").await;
    let save = rewind_promise_save_point(&svc, &project, "Before parent's reinforcement").await;
    let child = branch(&svc, &project, "Child").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 3, None).await;
    switch(&svc, &project, &project.branch_id).await;
    backfill(&svc, &project).await;

    let events = svc
        .list_canon_events_for_lineage(&project.project_id, &child)
        .await
        .unwrap();
    let original = events
        .iter()
        .find(|event| {
            event.branch_id == child && event.predicate == "promise" && event.operation == "abandon"
        })
        .unwrap();
    let revoked = svc
        .revoke_canon_decision_batch(RevokeCanonDecisionInputV1 {
            project_id: project.project_id.clone(),
            branch_id: child.clone(),
            decision_id: original.decision_id.clone(),
            actor: "author:human".into(),
            reason: "Keep the child thread open".into(),
        })
        .await
        .unwrap();
    assert!(revoked.invalidated_event_ids.contains(&original.event_id));
    let withdrawn = ratified(&svc, &project, &child, None).await;
    assert_eq!(
        withdrawn.open_threads[&promise].status,
        PromiseThreadStatus::Reinforced
    );

    restore_promise_save_point(&svc, &project, &save).await;
    let rewound = ratified(&svc, &project, &child, None).await;
    assert_eq!(
        rewound.open_threads[&promise].status,
        PromiseThreadStatus::Planted
    );
    backfill(&svc, &project).await;
    let live = ratified(&svc, &project, &child, None).await;
    assert_eq!(
        live.open_threads[&promise].status,
        PromiseThreadStatus::Planted
    );
    let historical = ratified(&svc, &project, &child, Some(withdrawn.decision_watermark)).await;
    assert_eq!(
        historical.open_threads[&promise],
        withdrawn.open_threads[&promise]
    );
    let audit = svc
        .list_canon_events_for_lineage(&project.project_id, &child)
        .await
        .unwrap();
    assert_eq!(
        audit
            .iter()
            .find(|event| event.event_id == original.event_id),
        Some(original)
    );
    assert!(
        audit
            .iter()
            .any(|event| event.withdraws_event_id.as_deref() == Some(&original.event_id)),
        "the withdrawal still points to the original decision"
    );
    assert_eq!(
        audit
            .iter()
            .filter(|event| event.branch_id == child
                && event.predicate == "promise"
                && event.operation == "abandon"
                && event.withdraws_event_id.is_none())
            .count(),
        1
    );
}

#[tokio::test]
async fn a_new_same_placement_decision_follows_the_retained_decision_after_rewind() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = legacy_promise(&svc, "Same-placement legacy journal").await;
    let save = rewind_promise_save_point(&svc, &project, "Before parent decisions").await;
    let child = branch(&svc, &project, "Child").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 3, None).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    switch(&svc, &project, &project.branch_id).await;
    backfill(&svc, &project).await;
    let original = ratified(&svc, &project, &child, None).await;
    let retained = original.open_threads[&promise].transitions.last().unwrap();

    restore_promise_save_point(&svc, &project, &save).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 4, None).await;
    backfill(&svc, &project).await;
    let live = ratified(&svc, &project, &child, None).await;
    let thread = &live.open_threads[&promise];
    assert_eq!(thread.status, PromiseThreadStatus::Abandoned);
    let at_chapter_end: Vec<_> = thread
        .transitions
        .iter()
        .filter(|transition| transition.position == retained.position)
        .collect();
    assert_eq!(
        at_chapter_end.len(),
        3,
        "separate decisions at the same placement stay distinct"
    );
    assert_eq!(
        at_chapter_end[0], retained,
        "the retained decision still comes first"
    );
    assert_eq!(at_chapter_end[1].operation, PromiseOperation::Reinforce);
    assert_eq!(at_chapter_end[2].operation, PromiseOperation::Abandon);

    backfill(&svc, &project).await;
    let rerun = ratified(&svc, &project, &child, None).await;
    assert_eq!(rerun.open_threads[&promise], *thread);
    assert_eq!(rerun.decision_watermark, live.decision_watermark);
}

#[tokio::test]
async fn backfill_replaces_a_mapping_when_the_stored_legacy_decision_changes() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = legacy_promise(&svc, "Changed legacy journal").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    backfill(&svc, &project).await;
    let original = ratified(&svc, &project, &project.branch_id, None).await;
    let old_thread = &original.open_threads[&promise];
    assert_eq!(old_thread.status, PromiseThreadStatus::Reinforced);

    // Model a changed legacy payload under the same source key. Current public
    // authoring appends a new event for a correction instead of editing one.
    let mut stored = svc
        .repository()
        .get_narrative_promise(&promise)
        .await
        .unwrap();
    stored.status_history[0].status = "abandoned".into();
    let history = serde_json::to_string(&stored.status_history).unwrap();
    let id = promise.clone();
    let updated = svc
        .repository()
        .pool()
        .write(move |conn| {
            conn.execute(
            "UPDATE narrative_promise SET status = 'abandoned', status_history = ?1 WHERE id = ?2",
            rusqlite::params![history, id],
        )
        })
        .await
        .unwrap();
    assert_eq!(updated, 1);
    backfill(&svc, &project).await;

    let current = ratified(&svc, &project, &project.branch_id, None).await;
    let new_thread = &current.open_threads[&promise];
    assert_eq!(new_thread.status, PromiseThreadStatus::Abandoned);
    assert_eq!(new_thread.transitions.len(), old_thread.transitions.len());
    assert_ne!(
        new_thread.transitions.last().unwrap().event_id,
        old_thread.transitions.last().unwrap().event_id
    );
    let historical = ratified(
        &svc,
        &project,
        &project.branch_id,
        Some(original.decision_watermark),
    )
    .await;
    assert_eq!(historical.open_threads[&promise], *old_thread);
}

#[tokio::test]
async fn restored_parent_decisions_precede_a_child_decision_made_during_the_rewind() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = legacy_promise(&svc, "Journal order across forward restore").await;
    let earlier = rewind_promise_save_point(&svc, &project, "Before parent decisions").await;
    let child = branch(&svc, &project, "Child").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 4, None).await;
    let later = rewind_promise_save_point(&svc, &project, "After parent decisions").await;
    backfill(&svc, &project).await;
    let before = ratified(&svc, &project, &child, None).await;
    let prior = &before.open_threads[&promise].transitions;
    assert_eq!(
        before.open_threads[&promise].status,
        PromiseThreadStatus::Abandoned
    );

    restore_promise_save_point(&svc, &project, &earlier).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    switch(&svc, &project, &project.branch_id).await;
    backfill(&svc, &project).await;
    let during = ratified(&svc, &project, &child, None).await;
    let child_decision = during.open_threads[&promise].transitions.last().unwrap();
    assert_eq!(child_decision.operation, PromiseOperation::Reinforce);

    restore_promise_save_point(&svc, &project, &later).await;
    backfill(&svc, &project).await;
    let restored = ratified(&svc, &project, &child, None).await;
    let thread = &restored.open_threads[&promise];
    assert_eq!(thread.status, PromiseThreadStatus::Reinforced);
    assert_eq!(&thread.transitions[..prior.len()], prior);
    assert_eq!(thread.transitions.last(), Some(child_decision));
    let historical = ratified(&svc, &project, &child, Some(during.decision_watermark)).await;
    assert_eq!(
        historical.open_threads[&promise],
        during.open_threads[&promise]
    );
}
