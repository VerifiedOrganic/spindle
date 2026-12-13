use super::*;
use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

#[tokio::test]
async fn promise_rewind_recovers_descendant_history_after_the_owner_row_returns() {
    assert_detached_history(CanonCutoverModeV1::Legacy, true, false, false).await;
}

#[tokio::test]
async fn promise_rewind_recovers_an_unimported_descendant_journal() {
    assert_detached_history(CanonCutoverModeV1::Legacy, false, false, false).await;
}

#[tokio::test]
async fn promise_rewind_preserves_the_id_of_a_withdrawn_descendant_decision() {
    assert_detached_history(CanonCutoverModeV1::Legacy, true, true, false).await;
}

#[tokio::test]
async fn promise_rewind_recovers_a_staged_descendant_decision_without_ratifying_it() {
    assert_detached_history(CanonCutoverModeV1::DualWrite, false, false, false).await;
}

#[tokio::test]
async fn promise_rewind_is_atomic_if_a_branch_archive_write_is_ignored() {
    assert_detached_history(CanonCutoverModeV1::Legacy, true, false, true).await;
}

async fn refuse_archive_write(
    svc: &SqliteSpindleService,
    project: &str,
    child: &str,
    save: &str,
    operation: &'static str,
) {
    let events = svc
        .list_canon_events_for_lineage(project, child)
        .await
        .unwrap();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute_batch(&format!(
                "CREATE TRIGGER refuse_archive BEFORE {operation} ON detached_promise_history
             BEGIN SELECT RAISE(IGNORE); END;"
            ))
        })
        .await
        .unwrap();
    let result = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.to_owned(),
            save_point_id: save.to_owned(),
        })
        .await;
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER refuse_archive"))
        .await
        .unwrap();
    assert!(
        result.is_err(),
        "success despite skipped archive {operation}"
    );
    assert_eq!(
        svc.list_canon_events_for_lineage(project, child)
            .await
            .unwrap(),
        events
    );
}

async fn assert_detached_history(
    mode: CanonCutoverModeV1,
    import: bool,
    revoke: bool,
    force_rollback: bool,
) {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, _) = project_with_scene(&svc, "A decision on a borrowed promise").await;
    let pid = &project.project_id;
    let parent = &project.branch_id;
    let before = rewind_promise_save_point(&svc, &project, "Before the promise").await;
    let promise_id = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: pid.clone(),
            promise_type: "mystery".into(),
            description: "Find the missing ferry ticket".into(),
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
        .unwrap()
        .narrative_promise_id;
    let planted = rewind_promise_save_point(&svc, &project, "Before the child edited").await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: pid.clone(),
            parent_branch_id: Some(parent.clone()),
            name: "Other crossing".into(),
            branch_type: "what_if".into(),
            description: None,
        })
        .await
        .unwrap()
        .branch_id;
    if mode == CanonCutoverModeV1::DualWrite {
        svc.backfill_project_canon(pid).await.unwrap();
        svc.set_canon_cutover_mode(pid, mode, "test").await.unwrap();
    }
    let branch = |branch_id: &String| SwitchBranchInput {
        project_id: pid.clone(),
        branch_id: branch_id.clone(),
    };
    svc.switch_branch(branch(&child)).await.unwrap();
    record_rewind_promise_status(&svc, &promise_id, "abandoned", 2, None).await;
    svc.switch_branch(branch(parent)).await.unwrap();
    let initial = svc
        .repository()
        .get_narrative_promise(&promise_id)
        .await
        .unwrap();
    assert_eq!(initial.status_history.len(), 1);
    assert_eq!(
        initial.status_history[0].source_branch_id.as_deref(),
        Some(child.as_str())
    );
    if import {
        svc.backfill_project_canon(pid).await.unwrap();
    }
    let transition = |event: &&CanonEventV1| {
        event.branch_id == child
            && event.withdraws_event_id.is_none()
            && event.predicate == "promise"
            && event.operation == "abandon"
            && matches!(event.payload, CanonEventPayloadV1::Assertion { .. })
    };
    let events = svc
        .list_canon_events_for_lineage(pid, &child)
        .await
        .unwrap();
    let original = events.iter().find(transition);
    assert_eq!(
        original.is_some(),
        import || mode == CanonCutoverModeV1::DualWrite
    );
    if revoke {
        svc.revoke_canon_decision_batch(RevokeCanonDecisionInputV1 {
            project_id: pid.clone(),
            branch_id: child.clone(),
            decision_id: original.unwrap().decision_id.clone(),
            actor: "author:human".into(),
            reason: "Keep this route open".into(),
        })
        .await
        .unwrap();
    }
    if force_rollback {
        refuse_archive_write(&svc, pid, &child, &before, "INSERT").await;
        assert_eq!(
            svc.repository()
                .get_narrative_promise(&promise_id)
                .await
                .unwrap()
                .status_history[0]
                .id,
            initial.status_history[0].id
        );
    }
    let backup = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: pid.clone(),
            save_point_id: before.clone(),
        })
        .await
        .unwrap()
        .backup_save_point_id;
    assert!(
        svc.repository()
            .get_narrative_promise(&promise_id)
            .await
            .is_err()
    );
    // A save point may only be restored after the next program start.
    drop(svc);
    let pool = SqlitePool::open(&tmp.path().join("svc.db")).await.unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        pool,
        tmp.path().join("data"),
        crate::ai::ModelRouter::local_only(),
    ));
    if mode == CanonCutoverModeV1::DualWrite {
        let absent = svc
            .canon_state_at(
                pid,
                &child,
                CanonCursorV1::unbounded(),
                CanonTier::Provisional,
                None,
            )
            .await
            .unwrap();
        assert!(
            !absent
                .open_threads
                .get(&promise_id)
                .is_some_and(|thread| thread
                    .source_event_ids
                    .contains(&original.unwrap().event_id)),
            "detached child event still active"
        );
    }
    if import {
        svc.backfill_project_canon(pid).await.unwrap();
        let absent = svc
            .canon_state_at(
                pid,
                &child,
                CanonCursorV1::unbounded(),
                CanonTier::Ratified,
                None,
            )
            .await
            .unwrap();
        assert!(
            !absent.open_threads.contains_key(&promise_id),
            "detached history is not an active thread"
        );
    }
    if force_rollback {
        refuse_archive_write(&svc, pid, &child, &planted, "DELETE").await;
        assert!(
            svc.repository()
                .get_narrative_promise(&promise_id)
                .await
                .is_err()
        );
    }
    for target in [planted, backup] {
        restore_promise_save_point(&svc, &project, &target).await;
        if import {
            svc.backfill_project_canon(pid).await.unwrap();
        }
        let restored = svc
            .repository()
            .get_narrative_promise(&promise_id)
            .await
            .unwrap();
        assert_eq!(
            serde_json::to_value(&restored.status_history).unwrap(),
            serde_json::to_value(&initial.status_history).unwrap()
        );
        if let Some(original) = original {
            let active = svc
                .list_canon_events_for_lineage(pid, &child)
                .await
                .unwrap();
            if revoke {
                assert!(
                    active
                        .iter()
                        .any(|event| event.withdraws_event_id.as_deref()
                            == Some(original.event_id.as_str()))
                );
            }
            let ids: Vec<_> = active
                .iter()
                .filter(transition)
                .map(|event| &event.event_id)
                .collect();
            assert_eq!(
                ids,
                [&original.event_id],
                "restore must not issue another decision"
            );
            let read = |branch_id, tier| {
                svc.canon_state_at(pid, branch_id, CanonCursorV1::unbounded(), tier, None)
            };
            let parent_state = read(parent, CanonTier::Provisional).await.unwrap();
            assert_eq!(
                parent_state.open_threads[&promise_id].status,
                PromiseThreadStatus::Planted
            );
            for tier in [CanonTier::Ratified, CanonTier::Provisional] {
                let child_state = read(&child, tier).await.unwrap();
                let expected = if revoke || (!import && tier == CanonTier::Ratified) {
                    PromiseThreadStatus::Planted
                } else {
                    PromiseThreadStatus::Abandoned
                };
                assert_eq!(child_state.open_threads[&promise_id].status, expected);
            }
        }
        restore_promise_save_point(&svc, &project, &before).await;
    }
}

#[tokio::test]
async fn promise_rewind_removes_a_mapped_plant_until_exact_forward_restore() {
    assert_seed_round_trip(false, false).await;
}

#[tokio::test]
async fn promise_rewind_does_not_reissue_a_withdrawn_plant_after_intervening_backfill() {
    assert_seed_round_trip(true, true).await;
}

#[tokio::test]
async fn promise_rewind_respects_a_withdrawal_without_intervening_backfill() {
    assert_seed_round_trip(true, false).await;
}

async fn seed_fixture(
    svc: &SqliteSpindleService,
) -> (CreateProjectOutput, String, String, String, String) {
    let (project, _, _) = project_with_scene(svc, "Ferry schedule").await;
    let pid = &project.project_id;
    let owner = &project.branch_id;
    let before = rewind_promise_save_point(svc, &project, "Before the missing trip").await;
    let promise = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: pid.clone(),
            promise_type: "mystery".into(),
            description: "Who removed the midnight crossing?".into(),
            planted_at: StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                note: None,
            },
            planned_payoff: None,
            notes: vec![],
        })
        .await
        .unwrap()
        .narrative_promise_id;
    let after = rewind_promise_save_point(svc, &project, "With the mystery").await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: pid.clone(),
            parent_branch_id: Some(owner.clone()),
            name: "Second draft".into(),
            branch_type: "what_if".into(),
            description: None,
        })
        .await
        .unwrap()
        .branch_id;
    (project, promise, before, after, child)
}

async fn assert_seed_round_trip(revoke: bool, import_absent: bool) {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise, before, after, child) = seed_fixture(&svc).await;
    let pid = &project.project_id;
    let owner = &project.branch_id;
    svc.backfill_project_canon(pid).await.unwrap();
    let read = |branch_id, watermark| {
        svc.canon_state_at(
            pid,
            branch_id,
            CanonCursorV1::unbounded(),
            CanonTier::Ratified,
            watermark,
        )
    };
    let planted = read(&child, None).await.unwrap();
    let seed = &planted.open_threads[&promise].transitions[0].event_id;
    let ledger = svc.list_canon_events_for_lineage(pid, owner).await.unwrap();
    let event = ledger.iter().find(|event| &event.event_id == seed).unwrap();
    if revoke {
        let withdrawn = svc
            .revoke_canon_decision_batch(RevokeCanonDecisionInputV1 {
                project_id: pid.clone(),
                branch_id: owner.clone(),
                decision_id: event.decision_id.clone(),
                actor: "author:human".into(),
                reason: "The crossing was never scheduled".into(),
            })
            .await
            .unwrap();
        assert!(withdrawn.invalidated_event_ids.contains(seed));
    }
    let expected = read(&child, None).await.unwrap();
    assert_eq!(expected.open_threads.contains_key(&promise), !revoke);
    for _ in 0..2 {
        restore_promise_save_point(&svc, &project, &before).await;
        for branch in [owner, &child] {
            assert!(
                !read(branch, None)
                    .await
                    .unwrap()
                    .open_threads
                    .contains_key(&promise),
                "a promise removed on rewind still has a live Plant"
            );
        }
        if import_absent {
            svc.backfill_project_canon(pid).await.unwrap();
        }
        restore_promise_save_point(&svc, &project, &after).await;
        assert_eq!(
            read(&child, None).await.unwrap().open_threads,
            expected.open_threads
        );
        svc.backfill_project_canon(pid).await.unwrap();
        let restored = read(&child, None).await.unwrap();
        assert_eq!(
            restored.open_threads, expected.open_threads,
            "a reimport replaced the author's original decision"
        );
        let prior = read(&child, Some(planted.decision_watermark))
            .await
            .unwrap();
        assert_eq!(prior.open_threads, planted.open_threads);
    }
}

#[tokio::test]
async fn legacy_child_journal_survives_both_rewinds_with_missing_source_scene() {
    legacy_child_rewind(false, false).await;
}

#[tokio::test]
async fn legacy_child_journal_retains_mapped_identity_during_separate_reimports() {
    legacy_child_rewind(true, false).await;
}

#[tokio::test]
async fn legacy_child_journal_does_not_assume_a_branch_from_a_changed_decision() {
    legacy_child_rewind(false, true).await;
}

async fn legacy_child_rewind(reimport: bool, change_payload: bool) {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, promise, before, after, child) = seed_fixture(&svc).await;
    let pid = &project.project_id;
    let owner = &project.branch_id;
    let switch = |branch: &String| SwitchBranchInput {
        project_id: pid.clone(),
        branch_id: branch.clone(),
    };
    svc.switch_branch(switch(&child)).await.unwrap();
    let empty_child = rewind_promise_save_point(&svc, &project, "Before the source scene").await;
    let source = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: pid.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: "Inez lifts a loose plank and finds a discarded midnight ferry ticket."
                .into(),
            summary: "The lost ticket.".into(),
            content_rating: spindle_core::models::ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap()
        .scene_id;
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: promise.clone(),
        source_scene_id: Some(source.clone()),
        status: "reinforced".into(),
        ..Default::default()
    })
    .await
    .unwrap();

    // The released 0.4.5 writer recorded the source scene without a branch
    // or revision. Keep every other field exactly as recorded.
    let id = promise.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            assert_eq!(
                conn.execute(
                    "UPDATE narrative_promise SET status_history = json_remove(status_history,
            '$[0].source_branch_id', '$[0].source_scene_revision') WHERE id = ?1",
                    [id]
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    let history = svc
        .repository()
        .get_narrative_promise(&promise)
        .await
        .unwrap()
        .status_history;
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].source_scene_id.as_deref(), Some(source.as_str()));
    assert!(history[0].source_branch_id.is_none());
    let with_source = rewind_promise_save_point(&svc, &project, "With the source scene").await;
    svc.backfill_project_canon(pid).await.unwrap();
    let read = |branch| {
        svc.canon_state_at(
            pid,
            branch,
            CanonCursorV1::unbounded(),
            CanonTier::Ratified,
            None,
        )
    };
    let initial = read(&child).await.unwrap();
    assert_eq!(
        initial.open_threads[&promise].status,
        PromiseThreadStatus::Reinforced
    );
    restore_promise_save_point(&svc, &project, &empty_child).await;
    assert!(svc.repository().get_scene(&source).await.is_err());
    if change_payload {
        // The same ID alone cannot attribute a changed legacy decision.
        let id = promise.clone();
        svc.repository()
            .pool()
            .write(move |conn| {
                assert_eq!(
                    conn.execute(
                        "UPDATE narrative_promise SET status_history = json_set(
                status_history, '$[0].note','Different evidence') WHERE id = ?1",
                        [id]
                    )?,
                    1
                );
                Ok(())
            })
            .await
            .unwrap();
    }
    for branch in [&child, owner] {
        let scoped = svc
            .repository()
            .list_narrative_promise_history_by_branch(pid, branch)
            .await
            .unwrap();
        let decision = scoped
            .iter()
            .find(|item| item.promise.id == promise)
            .unwrap();
        assert_eq!(decision.unknown_legacy_scope_from.is_some(), change_payload);
        assert_eq!(
            decision.promise.status_history.len(),
            usize::from(!change_payload && branch == &child)
        );
    }
    if change_payload {
        return;
    }
    if reimport {
        svc.backfill_project_canon(pid).await.unwrap();
    }
    svc.switch_branch(switch(owner)).await.unwrap();
    restore_promise_save_point(&svc, &project, &before).await;
    assert!(
        !read(&child)
            .await
            .unwrap()
            .open_threads
            .contains_key(&promise)
    );
    if reimport {
        svc.backfill_project_canon(pid).await.unwrap();
    }

    svc.switch_branch(switch(&child)).await.unwrap();
    restore_promise_save_point(&svc, &project, &with_source).await;
    svc.switch_branch(switch(owner)).await.unwrap();
    restore_promise_save_point(&svc, &project, &after).await;
    svc.backfill_project_canon(pid).await.unwrap();
    let restored = svc
        .repository()
        .get_narrative_promise(&promise)
        .await
        .unwrap()
        .status_history;
    assert_eq!(
        serde_json::to_value(&restored).unwrap(),
        serde_json::to_value(&history).unwrap()
    );
    assert_eq!(
        read(owner).await.unwrap().open_threads[&promise].status,
        PromiseThreadStatus::Planted
    );
    assert_eq!(
        read(&child).await.unwrap().open_threads,
        initial.open_threads
    );
}
