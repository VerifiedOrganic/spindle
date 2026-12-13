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

async fn unbackfilled_legacy_promise(
    svc: &SqliteSpindleService,
    name: &str,
) -> (CreateProjectOutput, String) {
    let (project, _, _) = project_with_scene(svc, name).await;
    svc.set_canon_cutover_mode(
        &project.project_id,
        CanonCutoverModeV1::Legacy,
        "legacy journal",
    )
    .await
    .unwrap();
    let promise = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: project.project_id.clone(),
            promise_type: "mystery".into(),
            description: "Recover the station key".into(),
            planted_at: StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                note: None,
            },
            planned_payoff: None,
            notes: Vec::new(),
        })
        .await
        .unwrap();
    (project, promise.narrative_promise_id)
}

async fn first_backfill_during_rewind(child_chapter: i32, expected: PromiseThreadStatus) {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) =
        unbackfilled_legacy_promise(&svc, "First backfill during a rewind").await;
    let earlier = rewind_promise_save_point(&svc, &project, "Before parent decisions").await;
    let child = branch(&svc, &project, "Child").await;
    let sibling = branch(&svc, &project, "Sibling").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 4, None).await;
    let later = rewind_promise_save_point(&svc, &project, "After parent decisions").await;

    restore_promise_save_point(&svc, &project, &earlier).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", child_chapter, None).await;
    switch(&svc, &project, &project.branch_id).await;
    assert!(
        svc.list_canon_source_maps(&project.project_id, None, Some("narrative_promise"))
            .await
            .unwrap()
            .is_empty()
    );
    backfill(&svc, &project).await;
    let during = ratified(&svc, &project, &child, None).await;
    let during_thread = &during.open_threads[&promise];
    assert_eq!(during_thread.status, PromiseThreadStatus::Reinforced);
    assert_eq!(during_thread.transitions.len(), 2, "only plant and child");
    let child_decision = during_thread.transitions.last().unwrap();
    let audit = svc
        .list_canon_events_for_lineage(&project.project_id, &child)
        .await
        .unwrap();
    let child_event = audit
        .into_iter()
        .find(|event| event.event_id == child_decision.event_id)
        .unwrap();
    assert_eq!(child_event.branch_id, child);
    assert_eq!(child_event.operation, "reinforce");

    restore_promise_save_point(&svc, &project, &later).await;
    backfill(&svc, &project).await;
    let restored = ratified(&svc, &project, &child, None).await;
    let thread = &restored.open_threads[&promise];
    assert_eq!(thread.status, expected);
    assert_eq!(thread.transitions.len(), 4);
    assert_eq!(
        thread.transitions[if child_chapter < 4 { 1 } else { 3 }],
        *child_decision
    );
    for branch in [&project.branch_id, &sibling] {
        let unaffected = ratified(&svc, &project, branch, None).await;
        let owner_thread = &unaffected.open_threads[&promise];
        assert_eq!(owner_thread.status, PromiseThreadStatus::Abandoned);
        assert_eq!(owner_thread.transitions.len(), 3);
        assert_eq!(
            owner_thread.transitions[1].operation,
            PromiseOperation::Reinforce
        );
        assert_eq!(
            owner_thread.transitions[2].operation,
            PromiseOperation::Abandon
        );
        assert!(
            owner_thread
                .transitions
                .iter()
                .all(|transition| transition.event_id != child_event.event_id)
        );
    }
    backfill(&svc, &project).await;
    let repeated = ratified(&svc, &project, &child, None).await;
    assert_eq!(repeated.open_threads[&promise], *thread);
    assert_eq!(repeated.decision_watermark, restored.decision_watermark);

    let revoked = svc
        .revoke_canon_decision_batch(RevokeCanonDecisionInputV1 {
            project_id: project.project_id.clone(),
            branch_id: child.clone(),
            decision_id: child_event.decision_id.clone(),
            actor: "author:human".into(),
            reason: "Withdraw the child reinforcement".into(),
        })
        .await
        .unwrap();
    let owner_transitions: Vec<_> = thread
        .transitions
        .iter()
        .filter(|transition| transition.event_id != child_event.event_id)
        .cloned()
        .collect();
    // The batch also withdraws same-stream events committed after the child
    // decision. Those controls apply on the child branch.
    assert_eq!(revoked.invalidated_event_ids.len(), 3);
    assert!(
        revoked
            .invalidated_event_ids
            .contains(&child_event.event_id)
    );
    for transition in &owner_transitions[1..] {
        assert!(revoked.invalidated_event_ids.contains(&transition.event_id));
    }
    restore_promise_save_point(&svc, &project, &earlier).await;
    backfill(&svc, &project).await;
    assert_eq!(
        ratified(&svc, &project, &project.branch_id, None)
            .await
            .open_threads[&promise]
            .status,
        PromiseThreadStatus::Planted
    );
    restore_promise_save_point(&svc, &project, &later).await;
    backfill(&svc, &project).await;
    assert_eq!(
        ratified(&svc, &project, &project.branch_id, None)
            .await
            .open_threads[&promise]
            .transitions,
        owner_transitions
    );
    assert_eq!(
        ratified(&svc, &project, &child, None).await.open_threads[&promise].status,
        PromiseThreadStatus::Planted
    );
    for view in [&during, &restored] {
        let historical = ratified(&svc, &project, &child, Some(view.decision_watermark)).await;
        assert_eq!(
            historical.open_threads[&promise],
            view.open_threads[&promise]
        );
    }
    let audit = svc
        .list_canon_events_for_lineage(&project.project_id, &child)
        .await
        .unwrap();
    assert_eq!(
        audit
            .iter()
            .filter(|event| event.branch_id == child
                && event.operation == "reinforce"
                && event.predicate == "promise"
                && event.withdraws_event_id.is_none())
            .collect::<Vec<_>>(),
        [&child_event]
    );
    assert!(
        audit
            .iter()
            .any(|event| event.withdraws_event_id.as_deref() == Some(&child_event.event_id))
    );
}

#[tokio::test]
async fn first_backfill_during_rewind_keeps_the_later_same_placement_decision() {
    first_backfill_during_rewind(4, PromiseThreadStatus::Reinforced).await;
}

#[tokio::test]
async fn first_backfill_during_rewind_preserves_story_placement_precedence() {
    first_backfill_during_rewind(3, PromiseThreadStatus::Abandoned).await;
    first_backfill_during_rewind(5, PromiseThreadStatus::Reinforced).await;
}

#[tokio::test]
async fn successive_rewinds_order_multiple_new_same_placement_decisions() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) =
        unbackfilled_legacy_promise(&svc, "Successive first-import rewinds").await;
    let earlier = rewind_promise_save_point(&svc, &project, "Before parent decisions").await;
    let child = branch(&svc, &project, "Child").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 4, None).await;
    let first = rewind_promise_save_point(&svc, &project, "First parent decisions").await;

    restore_promise_save_point(&svc, &project, &earlier).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    backfill(&svc, &project).await;
    let during_first = ratified(&svc, &project, &child, None).await;
    let first_child = during_first.open_threads[&promise]
        .transitions
        .last()
        .unwrap();

    switch(&svc, &project, &project.branch_id).await;
    restore_promise_save_point(&svc, &project, &first).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 4, None).await;
    let second = rewind_promise_save_point(&svc, &project, "New parent decisions").await;
    restore_promise_save_point(&svc, &project, &earlier).await;
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 4, None).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    backfill(&svc, &project).await;
    let during_second = ratified(&svc, &project, &child, None).await;
    let during_transitions = &during_second.open_threads[&promise].transitions;
    assert_eq!(during_transitions.len(), 4);
    assert_eq!(during_transitions[1], *first_child);
    assert_eq!(during_transitions[2].operation, PromiseOperation::Abandon);
    assert_eq!(during_transitions[3].operation, PromiseOperation::Reinforce);

    switch(&svc, &project, &project.branch_id).await;
    restore_promise_save_point(&svc, &project, &second).await;
    backfill(&svc, &project).await;
    let restored = ratified(&svc, &project, &child, None).await;
    let thread = &restored.open_threads[&promise];
    assert_eq!(thread.status, PromiseThreadStatus::Reinforced);
    assert_eq!(thread.transitions.len(), 8);
    assert_eq!(thread.transitions[3], *first_child);
    assert_eq!(thread.transitions[4].operation, PromiseOperation::Reinforce);
    assert_eq!(thread.transitions[5].operation, PromiseOperation::Abandon);
    assert_eq!(thread.transitions[6..], during_transitions[2..]);
    let historical = ratified(
        &svc,
        &project,
        &child,
        Some(during_second.decision_watermark),
    )
    .await;
    assert_eq!(
        historical.open_threads[&promise],
        during_second.open_threads[&promise]
    );
}

#[tokio::test]
async fn promise_rewind_rolls_back_if_an_order_reservation_is_skipped() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = unbackfilled_legacy_promise(&svc, "Atomic order reservations").await;
    backfill(&svc, &project).await;
    let earlier = rewind_promise_save_point(&svc, &project, "Before parent decisions").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 4, None).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 4, None).await;
    let later = rewind_promise_save_point(&svc, &project, "After parent decisions").await;
    let journal = svc
        .repository()
        .get_narrative_promise(&promise)
        .await
        .unwrap();
    let events = svc
        .list_canon_events_for_lineage(&project.project_id, &project.branch_id)
        .await
        .unwrap();

    let ignore_second = || {
        svc.repository().pool().write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER skip_order_reservation BEFORE INSERT ON promise_journal_order
                 WHEN NEW.ordinal = 2
                 BEGIN SELECT RAISE(IGNORE); END;",
            )
        })
    };
    let ordinals = || {
        svc.repository().pool().read(|conn| {
            conn.prepare("SELECT ordinal FROM promise_journal_order ORDER BY ordinal")?
                .query_map([], |row| row.get::<_, u32>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
    };
    ignore_second().await.unwrap();
    let failure = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.project_id.clone(),
            save_point_id: earlier.clone(),
        })
        .await
        .expect_err("rewind succeeded despite skipping an order reservation");
    assert!(format!("{failure:#}").contains("could not reserve promise journal order"));
    assert!(
        ordinals().await.unwrap().is_empty(),
        "first write rolled back"
    );
    let current = svc
        .repository()
        .get_narrative_promise(&promise)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(current).unwrap(),
        serde_json::to_value(journal).unwrap()
    );
    assert_eq!(
        svc.list_canon_events_for_lineage(&project.project_id, &project.branch_id)
            .await
            .unwrap(),
        events
    );

    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER skip_order_reservation"))
        .await
        .unwrap();
    restore_promise_save_point(&svc, &project, &earlier).await;
    assert_eq!(ordinals().await.unwrap(), [1, 2]);
    restore_promise_save_point(&svc, &project, &later).await;
    ignore_second().await.unwrap();
    restore_promise_save_point(&svc, &project, &earlier).await;
    assert_eq!(
        ordinals().await.unwrap(),
        [1, 2],
        "existing reservations were reusable"
    );
}

async fn dual_to_legacy_restore(child_chapter: i32, expected: PromiseThreadStatus) {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = promise_rewind_fixture(&svc, "Return to Legacy during a rewind").await;
    let earlier = rewind_promise_save_point(&svc, &project, "Before parent decision").await;
    let child = branch(&svc, &project, "Child").await;
    let sibling = branch(&svc, &project, "Sibling").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    let parent_before = ratified(&svc, &project, &project.branch_id, None).await;
    let parent_thread = &parent_before.open_threads[&promise];
    assert_eq!(parent_thread.status, PromiseThreadStatus::Reinforced);
    let later = rewind_promise_save_point(&svc, &project, "After parent decision").await;

    restore_promise_save_point(&svc, &project, &earlier).await;
    backfill(&svc, &project).await;
    svc.set_canon_cutover_mode(
        &project.project_id,
        CanonCutoverModeV1::Legacy,
        "Return to Legacy while the parent is rewound",
    )
    .await
    .unwrap();
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", child_chapter, None).await;
    backfill(&svc, &project).await;
    let during = ratified(&svc, &project, &child, None).await;
    let during_thread = &during.open_threads[&promise];
    assert_eq!(during_thread.status, PromiseThreadStatus::Abandoned);
    assert_eq!(during_thread.transitions.len(), 2);
    let child_decision = during_thread.transitions.last().unwrap();

    switch(&svc, &project, &project.branch_id).await;
    restore_promise_save_point(&svc, &project, &later).await;
    backfill(&svc, &project).await;
    let restored = ratified(&svc, &project, &child, None).await;
    let thread = &restored.open_threads[&promise];
    assert_eq!(thread.status, expected);
    assert_eq!(thread.transitions.len(), 3, "plant and both decisions");
    assert_eq!(
        thread.transitions[if child_chapter < 2 { 1 } else { 2 }],
        *child_decision
    );
    assert_eq!(
        thread.transitions[if child_chapter < 2 { 2 } else { 1 }],
        parent_thread.transitions[1]
    );
    let mut scoped = project.clone();
    scoped.branch_id.clone_from(&child);
    let expected_status = match expected {
        PromiseThreadStatus::Abandoned => "abandoned",
        PromiseThreadStatus::Reinforced => "reinforced",
        _ => unreachable!("test always includes two status transitions"),
    };
    assert_eq!(
        rewind_promise_projection_status(&svc, &scoped, &promise).await,
        expected_status
    );
    for branch_id in [&project.branch_id, &sibling] {
        let view = ratified(&svc, &project, branch_id, None).await;
        assert_eq!(&view.open_threads[&promise], parent_thread);
    }
    let historical = ratified(&svc, &project, &child, Some(during.decision_watermark)).await;
    assert_eq!(&historical.open_threads[&promise], during_thread);
    backfill(&svc, &project).await;
    let repeated = ratified(&svc, &project, &child, None).await;
    assert_eq!(&repeated.open_threads[&promise], thread);
    assert_eq!(repeated.decision_watermark, restored.decision_watermark);
}

#[tokio::test]
async fn dual_to_legacy_restore_keeps_the_later_same_placement_decision() {
    dual_to_legacy_restore(2, PromiseThreadStatus::Abandoned).await;
}

#[tokio::test]
async fn dual_to_legacy_restore_preserves_story_placement_precedence() {
    dual_to_legacy_restore(1, PromiseThreadStatus::Reinforced).await;
    dual_to_legacy_restore(3, PromiseThreadStatus::Abandoned).await;
}

#[tokio::test]
async fn legacy_to_dual_restore_keeps_the_later_same_placement_decision() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) =
        unbackfilled_legacy_promise(&svc, "Begin mirroring during a rewind").await;
    let earlier = rewind_promise_save_point(&svc, &project, "Before parent decisions").await;
    let child = branch(&svc, &project, "Child").await;
    let sibling = branch(&svc, &project, "Sibling").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    record_rewind_promise_status(&svc, &promise, "abandoned", 2, None).await;
    let later = rewind_promise_save_point(&svc, &project, "After parent decisions").await;

    restore_promise_save_point(&svc, &project, &earlier).await;
    backfill(&svc, &project).await;
    svc.set_canon_cutover_mode(
        &project.project_id,
        CanonCutoverModeV1::DualWrite,
        "Begin mirroring while the parent is rewound",
    )
    .await
    .unwrap();
    switch(&svc, &project, &child).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    let during = ratified(&svc, &project, &child, None).await;
    let during_thread = &during.open_threads[&promise];
    assert_eq!(during_thread.status, PromiseThreadStatus::Reinforced);
    assert_eq!(during_thread.transitions.len(), 2);

    switch(&svc, &project, &project.branch_id).await;
    restore_promise_save_point(&svc, &project, &later).await;
    backfill(&svc, &project).await;
    let restored = ratified(&svc, &project, &child, None).await;
    let thread = &restored.open_threads[&promise];
    assert_eq!(thread.status, PromiseThreadStatus::Reinforced);
    assert_eq!(thread.transitions.len(), 4, "plant and all three decisions");
    assert_eq!(thread.transitions.last(), during_thread.transitions.last());
    for branch_id in [&project.branch_id, &sibling] {
        let view = ratified(&svc, &project, branch_id, None).await;
        let owner_thread = &view.open_threads[&promise];
        assert_eq!(owner_thread.status, PromiseThreadStatus::Abandoned);
        assert_eq!(owner_thread.transitions, thread.transitions[..3]);
    }
    let historical = ratified(&svc, &project, &child, Some(during.decision_watermark)).await;
    assert_eq!(&historical.open_threads[&promise], during_thread);
    backfill(&svc, &project).await;
    let repeated = ratified(&svc, &project, &child, None).await;
    assert_eq!(&repeated.open_threads[&promise], thread);
    assert_eq!(repeated.decision_watermark, restored.decision_watermark);
}

#[tokio::test]
async fn repeating_a_mirrored_promise_decision_keeps_its_canon_identity() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = promise_rewind_fixture(&svc, "Repeat a promise decision").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    let original = ratified(&svc, &project, &project.branch_id, None).await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    let repeated = ratified(&svc, &project, &project.branch_id, None).await;
    assert_eq!(
        repeated.open_threads[&promise],
        original.open_threads[&promise]
    );
}

async fn promise_parity(
    svc: &SqliteSpindleService,
    project: &CreateProjectOutput,
) -> ProjectCutoverReadinessV1 {
    svc.evaluate_project_canon_cutover_readiness(&project.project_id)
        .await
        .unwrap()
}

#[tokio::test]
async fn a_live_promise_snapshot_uses_the_persisted_row_timestamp() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = promise_rewind_fixture(&svc, "Live promise snapshot").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    let ready = promise_parity(&svc, &project).await;
    let timestamp_mismatch = ready
        .branch_reports
        .iter()
        .flat_map(|report| &report.differences)
        .find(|diff| diff.store_or_view == "narrative_promise");
    assert!(
        ready.cutover_allowed,
        "promise snapshot should match the authored row including updated_at: {:?}",
        timestamp_mismatch.map(|diff| (
            &diff.legacy_value["updated_at"],
            &diff.projected_value["updated_at"]
        ))
    );
}

async fn resume_promise_mirroring(retry: bool, legacy_edit: Option<(&str, i32)>) {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = promise_rewind_fixture(&svc, "Resume promise mirroring").await;
    let project_id = &project.project_id;
    let branch_id = &project.branch_id;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    let first = ratified(&svc, &project, branch_id, None).await;
    let first_thread = &first.open_threads[&promise];
    if retry {
        record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
        let repeated = ratified(&svc, &project, branch_id, None).await;
        assert_eq!(&repeated.open_threads[&promise], first_thread);
    }
    svc.set_canon_cutover_mode(project_id, CanonCutoverModeV1::Legacy, "Pause mirroring")
        .await
        .unwrap();
    if let Some((status, chapter)) = legacy_edit {
        record_rewind_promise_status(&svc, &promise, status, chapter, None).await;
        let ready = promise_parity(&svc, &project).await;
        assert!(
            ready
                .branch_reports
                .iter()
                .flat_map(|report| &report.differences)
                .any(|diff| diff.store_or_view == "narrative_promise"
                    && diff.legacy_value["status_history"]
                        != diff.projected_value["status_history"])
        );
        svc.set_canon_cutover_mode(
            project_id,
            CanonCutoverModeV1::DualWrite,
            "Refuse a genuinely stale journal",
        )
        .await
        .unwrap_err();
        assert_eq!(
            svc.canon_cutover_mode(project_id).await.unwrap(),
            CanonCutoverModeV1::Legacy
        );
    }
    backfill(&svc, &project).await;
    let before_resume = ratified(&svc, &project, branch_id, None).await;
    let before_thread = &before_resume.open_threads[&promise];
    let intervening_abandon = legacy_edit == Some(("abandoned", 2));
    assert_eq!(
        before_thread.status,
        if intervening_abandon {
            PromiseThreadStatus::Abandoned
        } else {
            PromiseThreadStatus::Reinforced
        }
    );
    assert_eq!(
        before_thread
            .transitions
            .iter()
            .find(|event| event.event_id == first_thread.transitions[1].event_id),
        Some(&first_thread.transitions[1])
    );
    svc.set_canon_cutover_mode(
        project_id,
        CanonCutoverModeV1::DualWrite,
        "Resume promise mirroring after backfill",
    )
    .await
    .unwrap_or_else(|error| panic!("re-entry should accept the backfilled journal: {error}"));
    assert_eq!(
        svc.canon_cutover_mode(project_id).await.unwrap(),
        CanonCutoverModeV1::DualWrite
    );

    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    let resumed = ratified(&svc, &project, branch_id, None).await;
    let resumed_thread = &resumed.open_threads[&promise];
    assert_eq!(resumed_thread.status, PromiseThreadStatus::Reinforced);
    if intervening_abandon {
        assert_eq!(
            &resumed_thread.transitions[..before_thread.transitions.len()],
            &before_thread.transitions
        );
    } else {
        assert_eq!(resumed_thread, before_thread);
    }
    assert_eq!(
        rewind_promise_projection_status(&svc, &project, &promise).await,
        "reinforced"
    );
    let ready = promise_parity(&svc, &project).await;
    assert!(ready.cutover_allowed, "{:?}", ready.blocking_reasons);

    for expected in [&first, &before_resume] {
        let past = ratified(&svc, &project, branch_id, Some(expected.decision_watermark)).await;
        assert_eq!(past.open_threads[&promise], expected.open_threads[&promise]);
    }
}

#[tokio::test]
async fn reentering_dual_write_with_an_unchanged_promise_preserves_its_transition() {
    resume_promise_mirroring(false, None).await;
}

#[tokio::test]
async fn reentering_dual_write_after_a_same_value_legacy_edit_keeps_the_full_journal() {
    resume_promise_mirroring(false, Some(("reinforced", 2))).await;
}

#[tokio::test]
async fn reentering_dual_write_after_an_intervening_abandon_accepts_a_new_reinforce() {
    resume_promise_mirroring(false, Some(("abandoned", 2))).await;
}

#[tokio::test]
async fn reentering_dual_write_keeps_a_retry_and_a_later_legacy_edit() {
    resume_promise_mirroring(true, Some(("abandoned", 2))).await;
}

#[tokio::test]
async fn reentering_dual_write_keeps_an_earlier_story_placement_in_the_journal() {
    resume_promise_mirroring(false, Some(("abandoned", 1))).await;
}

#[tokio::test]
async fn a_resumed_promise_snapshot_includes_edits_before_the_latest_story_placement() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = promise_rewind_fixture(&svc, "Resume across story positions").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    svc.set_canon_cutover_mode(&project.project_id, CanonCutoverModeV1::Legacy, "Pause")
        .await
        .unwrap();
    record_rewind_promise_status(&svc, &promise, "abandoned", 3, None).await;
    backfill(&svc, &project).await;
    svc.set_canon_cutover_mode(&project.project_id, CanonCutoverModeV1::DualWrite, "Resume")
        .await
        .unwrap();

    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    assert_eq!(
        rewind_promise_projection_status(&svc, &project, &promise).await,
        "abandoned"
    );
    let ready = promise_parity(&svc, &project).await;
    assert!(ready.cutover_allowed, "{:?}", ready.blocking_reasons);
}

#[tokio::test]
async fn a_backfilled_promise_snapshot_can_follow_an_older_unnumbered_live_snapshot() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise) = promise_rewind_fixture(&svc, "Older live snapshot").await;
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    // Match the persisted compatibility snapshot format used before live
    // snapshots and backfill shared the same slot within the story position.
    let snapshot = svc
        .list_canon_events_for_lineage(&project.project_id, &project.branch_id)
        .await
        .unwrap()
        .into_iter()
        .find(|event| {
            event.provenance == CanonProvenanceKind::ManualAuthor
                && matches!(&event.payload, CanonEventPayloadV1::Assertion {
                    assertion: ClaimAssertion::Attribute { key, .. },
                    ..
                } if key == "legacy.narrative_promise")
        })
        .unwrap();
    let id = snapshot.event_id.clone();
    assert_eq!(
        svc.repository()
            .pool()
            .write(move |conn| {
                conn.execute(
                    "UPDATE canon_event SET within_scene_order = NULL,
                     data = json_remove(data, '$.within_scene_order') WHERE id = ?1",
                    [id],
                )
            })
            .await
            .unwrap(),
        1
    );
    svc.set_canon_cutover_mode(&project.project_id, CanonCutoverModeV1::Legacy, "Pause")
        .await
        .unwrap();
    record_rewind_promise_status(&svc, &promise, "reinforced", 2, None).await;
    backfill(&svc, &project).await;
    let ready = promise_parity(&svc, &project).await;
    assert!(ready.cutover_allowed, "{:?}", ready.blocking_reasons);
    let stored = svc
        .list_canon_events_for_lineage(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert!(stored.iter().any(|event| {
        event.event_id == snapshot.event_id && event.within_scene_order.is_none()
    }));
}
