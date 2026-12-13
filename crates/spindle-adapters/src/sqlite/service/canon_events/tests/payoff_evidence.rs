use super::*;
use spindle_core::book_review::{
    BookReviewEntry, BookReviewEvidenceRole, BookReviewPromiseState, PrepareBookReviewInput,
};

const PAYOFF_PROSE: &str = "The porter handed her the brass key. He had taken it to open the locked waiting room when a child fell asleep inside. She tested the key in the old lock, then hung it back behind the ledger.";
const REWRITE: &str = "The station cat hopped onto the seat by the cold stove. A porter folded the last newspaper and laid it beneath a loose pane. Nobody had come for the evening train.";

struct Payoff {
    project: CreateProjectOutput,
    promise_id: String,
    scene_id: String,
}

impl Payoff {
    async fn new(svc: &SqliteSpindleService) -> Self {
        let (project, _, _) = project_with_scene(svc, "Recover the station key").await;
        let scene_id = Self::save_scene(svc, &project, PAYOFF_PROSE).await;
        let promise_id = svc
            .create_narrative_promise(CreateNarrativePromiseInput {
                project_id: project.project_id.clone(),
                promise_type: "mystery".into(),
                description: "Recover the station key".into(),
                planted_at: Self::placement(1),
                planned_payoff: Some(Self::placement(2)),
                notes: Vec::new(),
            })
            .await
            .unwrap()
            .narrative_promise_id;
        Self {
            project,
            promise_id,
            scene_id,
        }
    }

    fn placement(scene_order: i32) -> StoryPlacement {
        StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(scene_order),
            note: None,
        }
    }

    async fn save_scene(
        svc: &SqliteSpindleService,
        project: &CreateProjectOutput,
        full_text: &str,
    ) -> String {
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: full_text.into(),
            summary: "The porter closes the station.".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .scene_id
    }

    async fn record(&self, svc: &SqliteSpindleService) {
        svc.update_promise_status(UpdatePromiseStatusInput {
            narrative_promise_id: self.promise_id.clone(),
            status: "paid_off".into(),
            at: Some(Self::placement(2)),
            source_scene_id: Some(self.scene_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    }

    async fn save_point(&self, svc: &SqliteSpindleService) -> String {
        svc.create_save_point(CreateSavePointInput {
            project_id: self.project.project_id.clone(),
            name: "Saved version of the station".into(),
            description: None,
        })
        .await
        .unwrap()
        .save_point_id
    }

    async fn restore(&self, svc: &SqliteSpindleService, save_point_id: String) {
        let restored = svc
            .restore_save_point(RestoreSavePointInput {
                project_id: self.project.project_id.clone(),
                save_point_id,
            })
            .await
            .unwrap();
        assert_eq!(restored.status, "restored");
    }

    async fn backfill(&self, svc: &SqliteSpindleService) {
        svc.backfill_project_canon(&self.project.project_id)
            .await
            .unwrap();
    }

    async fn state(&self, svc: &SqliteSpindleService, watermark: Option<i64>) -> CanonStateViewV1 {
        self.branch_state(svc, &self.project.branch_id, CanonTier::Ratified, watermark)
            .await
    }

    async fn branch_state(
        &self,
        svc: &SqliteSpindleService,
        branch_id: &str,
        tier: CanonTier,
        watermark: Option<i64>,
    ) -> CanonStateViewV1 {
        svc.canon_state_at(
            &self.project.project_id,
            branch_id,
            CanonCursorV1::unbounded(),
            tier,
            watermark,
        )
        .await
        .unwrap()
    }

    fn payoff_transition<'a>(
        &self,
        state: &'a CanonStateViewV1,
    ) -> &'a ProjectedPromiseTransitionV1 {
        let thread = &state.open_threads[&self.promise_id];
        assert_eq!(thread.status, PromiseThreadStatus::PaidOff);
        thread
            .transitions
            .iter()
            .find(|transition| transition.operation == PromiseOperation::Payoff)
            .expect("the recorded payoff remains selected")
    }

    async fn review(&self, svc: &SqliteSpindleService) -> (BookReviewPromiseState, Option<String>) {
        let result = svc
            .prepare_book_review(PrepareBookReviewInput {
                project_id: self.project.project_id.clone(),
                book_number: 1,
                branch_id: None,
                page_size: None,
                continuation: None,
            })
            .await
            .unwrap();
        let promise = result
            .entries
            .into_iter()
            .find_map(|entry| match entry {
                BookReviewEntry::Promise(promise) if promise.promise_id == self.promise_id => {
                    Some(promise)
                }
                _ => None,
            })
            .unwrap();
        let digest = promise
            .evidence
            .into_iter()
            .find(|evidence| evidence.role == BookReviewEvidenceRole::StatusEvent)
            .and_then(|evidence| evidence.text_sha256);
        (promise.state, digest)
    }

    async fn raw_events(&self, svc: &SqliteSpindleService) -> Vec<CanonEventV1> {
        svc.list_canon_events_for_lineage(&self.project.project_id, &self.project.branch_id)
            .await
            .unwrap()
    }
}

#[tokio::test]
async fn canon_recovers_the_same_payoffs_scene_after_backfilling_during_a_rewrite() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    payoff.record(&svc).await;
    assert_eq!(
        payoff.review(&svc).await,
        (
            BookReviewPromiseState::Resolved,
            Some(exact_text_sha256(PAYOFF_PROSE))
        )
    );

    let saved = payoff.save_point(&svc).await;
    assert_eq!(
        Payoff::save_scene(&svc, &payoff.project, REWRITE).await,
        payoff.scene_id
    );
    assert_eq!(
        payoff.review(&svc).await,
        (BookReviewPromiseState::Unknown, None)
    );
    payoff.backfill(&svc).await;

    let before = payoff.state(&svc, None).await;
    let transition = payoff.payoff_transition(&before);
    let raw_event = payoff
        .raw_events(&svc)
        .await
        .into_iter()
        .find(|event| event.event_id == transition.event_id)
        .unwrap();
    assert_eq!(raw_event.scene_id, None);
    let historical = payoff.state(&svc, Some(before.decision_watermark)).await;

    payoff.restore(&svc, saved).await;
    assert_eq!(
        payoff.review(&svc).await,
        (
            BookReviewPromiseState::Resolved,
            Some(exact_text_sha256(PAYOFF_PROSE))
        )
    );
    payoff.backfill(&svc).await;
    let after = payoff.state(&svc, None).await;
    let restored = payoff.payoff_transition(&after);
    assert_eq!(restored.event_id, raw_event.event_id);
    assert_eq!(
        payoff
            .raw_events(&svc)
            .await
            .into_iter()
            .find(|event| event.event_id == restored.event_id)
            .unwrap(),
        raw_event
    );
    assert_eq!(
        payoff.state(&svc, Some(before.decision_watermark)).await,
        historical
    );
    assert_eq!(
        serde_json::to_value(restored).unwrap()["verified_payoff_scene_id"].as_str(),
        Some(payoff.scene_id.as_str()),
        "the live transition links the exact restored prose"
    );
}

fn verified_scene(transition: &ProjectedPromiseTransitionV1) -> serde_json::Value {
    serde_json::to_value(transition).unwrap()["verified_payoff_scene_id"].clone()
}

#[tokio::test]
async fn canon_links_a_payoff_first_backfilled_after_the_author_restores_its_prose() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    payoff.record(&svc).await;
    let saved = payoff.save_point(&svc).await;
    Payoff::save_scene(&svc, &payoff.project, REWRITE).await;
    payoff.restore(&svc, saved).await;
    payoff.backfill(&svc).await;

    let before = payoff.state(&svc, None).await;
    let transition = payoff.payoff_transition(&before);
    let event = payoff
        .raw_events(&svc)
        .await
        .into_iter()
        .find(|event| event.event_id == transition.event_id)
        .unwrap();
    assert_eq!(event.scene_id.as_ref(), Some(&payoff.scene_id));
    assert_eq!(
        verified_scene(transition).as_str(),
        Some(payoff.scene_id.as_str())
    );
    assert!(
        serde_json::to_value(
            payoff.payoff_transition(&payoff.state(&svc, Some(before.decision_watermark)).await)
        )
        .unwrap()
        .get("verified_payoff_scene_id")
        .is_none()
    );

    payoff.backfill(&svc).await;
    assert_eq!(payoff.state(&svc, None).await, before);
}

#[tokio::test]
async fn canon_unlinks_a_payoff_when_the_author_saves_identical_text_again() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    payoff.record(&svc).await;
    payoff.backfill(&svc).await;
    let before = payoff.state(&svc, None).await;
    let original = payoff.payoff_transition(&before);

    assert_eq!(
        Payoff::save_scene(&svc, &payoff.project, PAYOFF_PROSE).await,
        payoff.scene_id
    );
    let after = payoff.state(&svc, None).await;
    let rewritten = payoff.payoff_transition(&after);
    assert_eq!(rewritten.event_id, original.event_id);
    assert!(verified_scene(rewritten).is_null());
    assert_eq!(
        payoff.review(&svc).await,
        (BookReviewPromiseState::Unknown, None)
    );
    assert_eq!(
        verified_scene(original).as_str(),
        Some(payoff.scene_id.as_str())
    );
}

#[tokio::test]
async fn canon_does_not_publish_an_old_write_fence_as_a_physical_payoff_receipt() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    payoff.record(&svc).await;
    let (_, old_write_fence) = svc
        .repository()
        .get_scene_draft_source(&payoff.scene_id)
        .await
        .unwrap();
    let id = payoff.promise_id.clone();

    // Model a journal recorded before physical prose receipts existed.
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE narrative_promise
             SET status_history = json_set(status_history, '$[0].source_scene_revision', ?1)
             WHERE id = ?2",
                [old_write_fence, id],
            )
        })
        .await
        .unwrap();

    payoff.backfill(&svc).await;
    let before = payoff.state(&svc, None).await;
    let transition = payoff.payoff_transition(&before);
    let raw = payoff
        .raw_events(&svc)
        .await
        .into_iter()
        .find(|event| event.event_id == transition.event_id)
        .unwrap();
    assert_eq!(raw.scene_id.as_ref(), Some(&payoff.scene_id));
    assert!(verified_scene(transition).is_null());

    let saved = payoff.save_point(&svc).await;
    Payoff::save_scene(&svc, &payoff.project, REWRITE).await;
    payoff.restore(&svc, saved).await;
    payoff.backfill(&svc).await;
    let after = payoff.state(&svc, None).await;
    assert_eq!(payoff.payoff_transition(&after).event_id, raw.event_id);
    assert!(verified_scene(payoff.payoff_transition(&after)).is_null());
}

#[tokio::test]
async fn canon_keeps_an_author_withdrawal_when_restoring_the_payoffs_prose() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    payoff.record(&svc).await;
    let saved = payoff.save_point(&svc).await;
    Payoff::save_scene(&svc, &payoff.project, REWRITE).await;
    payoff.backfill(&svc).await;
    let before = payoff.state(&svc, None).await;
    let original = payoff.payoff_transition(&before);
    let raw = payoff
        .raw_events(&svc)
        .await
        .into_iter()
        .find(|event| event.event_id == original.event_id)
        .unwrap();

    let revoked = svc
        .revoke_canon_decision_batch(RevokeCanonDecisionInputV1 {
            project_id: payoff.project.project_id.clone(),
            branch_id: payoff.project.branch_id.clone(),
            decision_id: raw.decision_id.clone(),
            actor: "author:human".into(),
            reason: "The key reveal was recorded too early".into(),
        })
        .await
        .unwrap();
    assert!(revoked.invalidated_event_ids.contains(&raw.event_id));
    payoff.restore(&svc, saved).await;
    payoff.backfill(&svc).await;

    let after = payoff.state(&svc, None).await;
    assert_eq!(
        after.open_threads[&payoff.promise_id].status,
        PromiseThreadStatus::Planted
    );
    assert!(!after.visible_event_ids.contains(&raw.event_id));
    assert_eq!(
        payoff
            .payoff_transition(&payoff.state(&svc, Some(before.decision_watermark)).await)
            .event_id,
        raw.event_id
    );
    assert!(payoff.raw_events(&svc).await.contains(&raw));
}

#[tokio::test]
async fn canon_links_a_payoff_only_in_the_branch_that_owns_its_prose() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    payoff.record(&svc).await;
    let child = svc
        .create_branch(spindle_core::models::CreateBranchInput {
            project_id: payoff.project.project_id.clone(),
            name: "Station without the key".into(),
            branch_type: "what_if".into(),
            description: None,
            parent_branch_id: Some(payoff.project.branch_id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(spindle_core::models::SwitchBranchInput {
        project_id: payoff.project.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    let child_scene = Payoff::save_scene(&svc, &payoff.project, PAYOFF_PROSE).await;
    assert_ne!(child_scene, payoff.scene_id);
    payoff.backfill(&svc).await;

    let parent = payoff.state(&svc, None).await;
    let alternative = payoff
        .branch_state(&svc, &child.branch_id, CanonTier::Ratified, None)
        .await;
    let parent_payoff = payoff.payoff_transition(&parent);
    let child_payoff = payoff.payoff_transition(&alternative);
    assert_eq!(parent_payoff.event_id, child_payoff.event_id);
    assert!(verified_scene(child_payoff).is_null());
    assert_eq!(
        verified_scene(parent_payoff).as_str(),
        Some(payoff.scene_id.as_str())
    );
}

#[tokio::test]
async fn canon_does_not_link_a_payoff_recorded_on_placeholder_prose() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    assert_eq!(
        Payoff::save_scene(&svc, &payoff.project, "placeholder").await,
        payoff.scene_id
    );
    payoff.record(&svc).await;
    payoff.backfill(&svc).await;

    let state = payoff.state(&svc, None).await;
    let transition = payoff.payoff_transition(&state);
    assert!(verified_scene(transition).is_null());
    let raw = payoff
        .raw_events(&svc)
        .await
        .into_iter()
        .find(|event| event.event_id == transition.event_id)
        .unwrap();
    assert_eq!(raw.scene_id.as_ref(), Some(&payoff.scene_id));
}

#[tokio::test]
async fn canon_recovers_provisional_payoff_evidence_without_ratifying_it() {
    let (_tmp, svc) = fresh_service_local().await;
    let payoff = Payoff::new(&svc).await;
    payoff.backfill(&svc).await;
    svc.set_canon_cutover_mode(
        &payoff.project.project_id,
        CanonCutoverModeV1::DualWrite,
        "exercise live payoff evidence",
    )
    .await
    .unwrap();

    payoff.record(&svc).await;
    let saved = payoff.save_point(&svc).await;
    Payoff::save_scene(&svc, &payoff.project, REWRITE).await;
    let hidden = payoff
        .branch_state(
            &svc,
            &payoff.project.branch_id,
            CanonTier::Provisional,
            None,
        )
        .await;
    assert!(verified_scene(payoff.payoff_transition(&hidden)).is_null());

    payoff.restore(&svc, saved).await;
    payoff.backfill(&svc).await;
    let verified = payoff
        .branch_state(
            &svc,
            &payoff.project.branch_id,
            CanonTier::Provisional,
            None,
        )
        .await;
    let provisional_payoff = payoff.payoff_transition(&verified);
    assert_eq!(
        provisional_payoff.event_id,
        payoff.payoff_transition(&hidden).event_id
    );
    assert_eq!(
        payoff.state(&svc, None).await.open_threads[&payoff.promise_id].status,
        PromiseThreadStatus::Planted
    );
    assert_eq!(
        verified_scene(provisional_payoff).as_str(),
        Some(payoff.scene_id.as_str())
    );
}
