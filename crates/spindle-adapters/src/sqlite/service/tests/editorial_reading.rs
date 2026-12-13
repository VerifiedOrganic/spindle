use super::{fresh_service_local, recap_project, recap_scene, spawn_json_response_server};
use crate::sqlite::SqliteSpindleService;
use serde_json::{Value, json};
use spindle_core::models::{
    ConfigureAgentsInput, CreateBranchInput, CreateCharacterInput, CreateLocationInput,
    PrepareSceneInput,
};
use spindle_core::serial::{
    DecideEditorialItemInput, EditorialItemView, EditorialStatus, GetEditorialQueueInput,
    ReadEpisodeInput,
};

const QUOTE: &str = "Éva believed the third knock.";
const REACTION: &str = "The third knock made the hiding place hard to follow.";
const AUTHOR_NOTE: &str =
    "Keep the knock motif. Clarify where Éva hides. Check the room can be drawn.";

fn reader_reply(observe: bool) -> (u16, String) {
    let mut outcome = json!({"engagement": "steady", "notes": "A hidden visitor."});
    if observe {
        outcome["concerns"] =
            json!([{"severity": "info", "description": "General chapter concern"}]);
        outcome["reactions"] = json!({"observations": [
            {"kind": "confusion", "description": REACTION, "scene_order": 2, "quote": QUOTE},
            {"kind": "confusion", "description": "Ungrounded explanation", "scene_order": 2, "quote": "A line that never appeared"}
        ]});
    }
    (
        200,
        json!({"choices": [{"message": {"content": outcome.to_string()}, "finish_reason": "stop"}]})
            .to_string(),
    )
}

fn accept(project: &str, view: &EditorialItemView, note: &str) -> DecideEditorialItemInput {
    DecideEditorialItemInput {
        project_id: project.into(),
        item_id: view.item.id.clone(),
        expected_revision: view.item.revision,
        reviewed_source_hash: view.current_source_hash.clone(),
        status: EditorialStatus::Accepted,
        note: note.into(),
    }
}

async fn queue(
    svc: &SqliteSpindleService,
    input: &GetEditorialQueueInput,
) -> Vec<EditorialItemView> {
    svc.get_editorial_queue(input.clone()).await.unwrap().items
}

fn reaction(items: &[EditorialItemView]) -> &EditorialItemView {
    items
        .iter()
        .find(|row| row.item.description == REACTION)
        .expect("one verified observation should appear as its own selectable queue item")
}

#[tokio::test]
async fn editorial_reaction_requires_author_selection_and_the_exact_current_passage() {
    let (temp, svc) = fresh_service_local().await;
    let project = recap_project(&svc, "Editorial selection").await;
    recap_scene(
        &svc, &project, 1, 1, 1,
        "The family agreed to ignore the door after midnight so nobody could tell whether they were still in the house.",
    ).await;
    let neighbor = recap_scene(
        &svc, &project, 1, 2, 1,
        "The neighbors crossed the bridge when the last ferry docked and hid their lamps in the gaps beneath the old stone.",
    ).await;
    let target = recap_scene(
        &svc, &project, 1, 2, 2,
        "Éva believed the third knock. She put the ledger beneath the sill and watched the shadow move across the only staircase.",
    ).await;
    let earlier_edit = "The family agreed to answer the door at midnight and leave the lantern burning where the ferryman could see it.";
    let location = svc
        .create_location(CreateLocationInput {
            project_id: project.clone(),
            name: "River house".into(),
            summary: "The house by the ferry".into(),
            realm: None,
            kind: "building".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    let character = svc
        .create_character(CreateCharacterInput {
            project_id: project.clone(),
            name: "Éva".into(),
            summary: "Maintains the river ledger".into(),
            role: "protagonist".into(),
            realm: None,
            aliases: Vec::new(),
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            initial_state: None,
        })
        .await
        .unwrap();

    let (endpoint, server) = spawn_json_response_server(vec![
        reader_reply(false),
        reader_reply(true),
        reader_reply(true),
        reader_reply(false),
        reader_reply(true),
    ]);
    let routes = temp.path().join("reader.toml");
    std::fs::write(
        &routes,
        format!("[health_check]\nenabled = false\n[[agents]]\nid = \"reader\"\nname = \"Reader\"\nprovider = \"openai-compatible\"\nendpoint = \"{endpoint}\"\nmodel = \"reader-test\"\nratings = [\"general\"]\n[[routing]]\nroute = \"reader_sim\"\nagent = \"reader\"\n"),
    ).unwrap();
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(routes.display().to_string()),
    })
    .unwrap();
    let branch = svc.repository.get_active_branch(&project).await.unwrap().id;
    let read = ReadEpisodeInput {
        project_id: project.clone(),
        book_number: 1,
        chapter_number: 1,
        branch_id: Some(branch.clone()),
        force: false,
    };
    let read_target = ReadEpisodeInput {
        chapter_number: 2,
        ..read.clone()
    };
    assert_eq!(
        svc.read_episode(read.clone()).await.unwrap().outcome.status,
        "read"
    );
    let original = svc.read_episode(read_target.clone()).await.unwrap();
    assert_eq!(original.outcome.status, "read");
    assert!(original.memory.unread_prior_chapters.is_empty());

    let queue_input = GetEditorialQueueInput {
        project_id: project.clone(),
        branch_id: Some(branch.clone()),
        status: None,
        offset: None,
        limit: None,
        preview_item_id: None,
    };
    let items = queue(&svc, &queue_input).await;
    let selected = reaction(&items);
    assert_eq!(
        items.len(),
        2,
        "the ungrounded observation must stay advisory"
    );
    let row = serde_json::to_value(selected).unwrap();
    assert_eq!(
        row["item"]["reader_observation"]["evidence"]["scene_id"],
        target
    );
    assert!(
        row["item"]["reader_observation"]["evidence"]
            .get("exact_quote")
            .is_none()
    );
    let preview = queue(
        &svc,
        &GetEditorialQueueInput {
            preview_item_id: Some(selected.item.id.clone()),
            ..queue_input.clone()
        },
    )
    .await;
    let selected_preview = serde_json::to_value(reaction(&preview)).unwrap();
    assert_eq!(
        selected_preview["chapter_preview"]["observation_quote"],
        QUOTE
    );
    assert_eq!(row["reader_observation_current"], true);
    assert_eq!(selected.item.status, EditorialStatus::Open);
    let prepare = |branch: &str, book, chapter, order| -> PrepareSceneInput {
        serde_json::from_value(json!({
            "project_id": project, "branch_id": branch, "book_number": book,
            "chapter_number": chapter, "scene_order": order, "location_id": location.location_id,
            "character_ids": [character.character_id], "intent": "revise"
        }))
        .unwrap()
    };
    let target_input = prepare(&branch, 1, 2, 2);
    let prepared = svc.prepare_scene(target_input.clone()).await.unwrap();
    assert_eq!(prepared.scene_id.as_deref(), Some(target.as_str()));
    assert!(
        prepared
            .scene_purpose
            .active_threads
            .iter()
            .all(|thread| thread.id != selected.item.id)
    );

    let decision = accept(&project, selected, AUTHOR_NOTE);
    let approved = svc.decide_editorial_item(decision.clone()).await.unwrap();
    assert_eq!(approved.revision, 1);
    let generic = items
        .iter()
        .find(|row| row.item.description == "General chapter concern")
        .unwrap();
    svc.decide_editorial_item(accept(&project, generic, "Keep the quiet chapter ending."))
        .await
        .unwrap();
    let visible = svc.prepare_scene(target_input.clone()).await.unwrap();
    let guidance = visible
        .scene_purpose
        .active_threads
        .iter()
        .find(|thread| thread.id == approved.id)
        .expect("accepted reaction should reach the exact affected scene");
    assert!(guidance.statement.contains(REACTION));
    assert_eq!(guidance.next_expectation.as_deref(), Some(AUTHOR_NOTE));
    let packet = visible
        .drafting_packet_v1
        .as_ref()
        .expect("scene has a POV and typed packet");
    let writer_instruction = packet
        .continuity
        .open_threads
        .iter()
        .find(|item| item.source.source_id == approved.id)
        .expect("typed packet binds the author instruction to the approved item");
    assert!(
        writer_instruction
            .text
            .starts_with("Author's selected revision: ")
    );
    assert!(writer_instruction.text.contains(AUTHOR_NOTE));
    assert!(writer_instruction.text.contains(REACTION));
    assert_eq!(
        Some(&writer_instruction.source.revision_hash),
        visible.dependency_tokens.editorial_revision_hash.as_ref()
    );
    let adjacent = svc.prepare_scene(prepare(&branch, 1, 2, 1)).await.unwrap();
    assert_eq!(adjacent.scene_id.as_deref(), Some(neighbor.as_str()));
    assert!(
        adjacent
            .scene_purpose
            .active_threads
            .iter()
            .all(|thread| thread.id != approved.id)
    );
    let generic_note = adjacent
        .scene_purpose
        .active_threads
        .iter()
        .find(|thread| thread.id == generic.item.id)
        .expect("author's chapter note reaches the other scene in that chapter");
    let serialized = serde_json::to_string(generic_note).unwrap();
    assert!(serialized.contains("Keep the quiet chapter ending."));
    assert!(!serialized.contains("General chapter concern"));
    for (book, chapter) in [(1, 1), (1, 3), (2, 2)] {
        let prepared = svc
            .prepare_scene(prepare(&branch, book, chapter, 2))
            .await
            .unwrap();
        assert!(
            prepared
                .scene_purpose
                .active_threads
                .iter()
                .all(|thread| { thread.id != approved.id && thread.id != generic.item.id })
        );
    }
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            name: "Alternate solution".into(),
            branch_type: "alternative".into(),
            description: None,
            parent_branch_id: Some(branch.clone()),
        })
        .await
        .unwrap()
        .branch_id;
    let alternate = svc.prepare_scene(prepare(&child, 1, 2, 2)).await.unwrap();
    assert!(
        alternate
            .scene_purpose
            .active_threads
            .iter()
            .all(|thread| thread.id != approved.id)
    );

    recap_scene(&svc, &project, 1, 1, 1, earlier_edit).await;
    let stale = svc.prepare_scene(target_input.clone()).await.unwrap();
    assert_eq!(stale.scene_id.as_deref(), Some(target.as_str()));
    assert_eq!(
        stale.dependency_tokens.scene_text_hash,
        visible.dependency_tokens.scene_text_hash
    );
    assert!(
        stale
            .scene_purpose
            .active_threads
            .iter()
            .all(|thread| thread.id != approved.id)
    );
    let items = queue(&svc, &queue_input).await;
    let old = reaction(&items);
    assert_eq!(
        old.item.status,
        EditorialStatus::Accepted,
        "history is preserved"
    );
    assert_eq!(
        serde_json::to_value(old).unwrap()["reader_observation_current"],
        false
    );
    assert!(
        svc.decide_editorial_item(accept(&project, old, AUTHOR_NOTE))
            .await
            .is_err()
    );
    let resolve = |view: &EditorialItemView| DecideEditorialItemInput {
        status: EditorialStatus::Resolved,
        note: "The new reading confirmed the room is clear.".into(),
        ..accept(&project, view, AUTHOR_NOTE)
    };
    assert!(svc.decide_editorial_item(resolve(old)).await.is_err());

    let detached = svc.read_episode(read_target.clone()).await.unwrap();
    assert_eq!(detached.outcome.status, "read");
    assert_eq!(detached.memory.unread_prior_chapters, ["1:1"]);
    let incomplete = queue(&svc, &queue_input).await;
    assert!(
        incomplete
            .iter()
            .filter(|row| row.item.description == REACTION)
            .all(|row| row.reader_observation_current == Some(false))
    );
    let unresolved = incomplete
        .iter()
        .find(|row| row.item.id == approved.id)
        .unwrap();
    assert!(
        svc.decide_editorial_item(resolve(unresolved))
            .await
            .is_err()
    );

    svc.read_episode(read).await.unwrap();
    let reread = svc.read_episode(read_target).await.unwrap();
    assert!(reread.memory.unread_prior_chapters.is_empty());
    assert_eq!(server.join().unwrap(), 5);
    let items = queue(&svc, &queue_input).await;
    let historical = items.iter().find(|row| row.item.id == approved.id).unwrap();
    let fresh = items
        .iter()
        .find(|row| {
            row.item.description == REACTION && row.reader_observation_current == Some(true)
        })
        .expect("rereading creates a new candidate for author selection");
    assert_eq!(fresh.item.status, EditorialStatus::Open);
    assert_eq!(
        serde_json::to_value(fresh).unwrap()["reader_observation_current"],
        true
    );
    assert_eq!(historical.item.decisions.len(), 1);
    assert_eq!(
        serde_json::to_value(historical).unwrap()["reader_observation_current"],
        false
    );
    assert!(
        svc.decide_editorial_item(accept(&project, historical, AUTHOR_NOTE))
            .await
            .is_err()
    );
    assert_eq!(
        svc.decide_editorial_item(resolve(historical))
            .await
            .unwrap()
            .status,
        EditorialStatus::Resolved
    );
    let prepared = svc.prepare_scene(target_input).await.unwrap();
    assert!(
        prepared
            .scene_purpose
            .active_threads
            .iter()
            .all(|thread| thread.id != fresh.item.id)
    );
    let output: Value = serde_json::to_value(prepared).unwrap();
    assert!(
        !output["scene_purpose"]["active_threads"]
            .to_string()
            .contains(AUTHOR_NOTE)
    );
}

#[tokio::test]
async fn editorial_author_decision_invalidates_an_older_preparation_at_commit() {
    let (temp, svc) = fresh_service_local().await;
    let project = recap_project(&svc, "Editorial freshness").await;
    let original = "Éva made the same bargain until the ferry left without her and she had to cross the river in a borrowed boat.";
    let scene = recap_scene(&svc, &project, 1, 1, 1, original).await;
    let location = svc
        .create_location(CreateLocationInput {
            project_id: project.clone(),
            name: "Ferry crossing".into(),
            summary: "A shelter below the path".into(),
            realm: None,
            kind: "landmark".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();
    let reader = start_editorial_reader(
        &svc,
        &temp,
        vec![reader_response(json!({
            "engagement": "dipping",
            "notes": "Éva misses the ferry.",
            "concerns": [{"severity": "info", "description": "The second bargain repeats the first."}]
        }))],
    );
    let read = svc
        .read_episode(ReadEpisodeInput {
            project_id: project.clone(),
            branch_id: None,
            book_number: 1,
            chapter_number: 1,
            force: false,
        })
        .await
        .unwrap();
    assert_eq!(read.outcome.status, "read");
    let items = queue(
        &svc,
        &GetEditorialQueueInput {
            project_id: project.clone(),
            branch_id: None,
            status: None,
            offset: None,
            limit: None,
            preview_item_id: None,
        },
    )
    .await;
    assert_eq!(items.len(), 1);
    assert_eq!(reader.join().unwrap(), 1);
    let input: PrepareSceneInput = serde_json::from_value(json!({
        "project_id": project, "scene_id": scene, "location_id": location.location_id,
        "intent": "revise"
    }))
    .unwrap();
    let prepared = svc.prepare_scene(input.clone()).await.unwrap();
    svc.decide_editorial_item(accept(&project, &items[0], "Keep the final bargain."))
        .await
        .unwrap();

    let commit: spindle_core::models::CommitSceneInput = serde_json::from_value(json!({
        "project_id": project, "branch_id": prepared.branch_id, "scene_id": scene,
        "dependency_tokens": prepared.dependency_tokens,
        "expected_scene_version": prepared.scene_version,
        "full_text": "Éva traded the fare for a dry coat and crossed in the morning.",
        "summary": "A different crossing", "content_rating": "general", "authorship": "human"
    }))
    .unwrap();
    let result = svc.commit_scene(commit).await;
    assert!(
        result
            .as_ref()
            .is_err_and(|error| error.to_string().contains("editorial")),
        "an approval made after preparation should reject the older correction: {result:?}"
    );
    assert_eq!(
        svc.repository.get_scene(&scene).await.unwrap().full_text,
        original
    );

    let fresh = svc.prepare_scene(input).await.unwrap();
    assert_ne!(
        fresh.context_revision_token,
        prepared.context_revision_token
    );
    assert_eq!(
        fresh.dependency_tokens.scene_text_hash,
        prepared.dependency_tokens.scene_text_hash
    );
}

fn reader_response(outcome: Value) -> (u16, String) {
    (200, json!({"choices": [{"message": {"content": outcome.to_string()}, "finish_reason": "stop"}]}).to_string())
}

fn start_editorial_reader(
    svc: &SqliteSpindleService,
    temp: &tempfile::TempDir,
    responses: Vec<(u16, String)>,
) -> std::thread::JoinHandle<usize> {
    let (endpoint, server) = spawn_json_response_server(responses);
    let routes = temp.path().join("editorial-reader.toml");
    std::fs::write(&routes, format!("[health_check]\nenabled = false\n[[agents]]\nid = \"reader\"\nname = \"Reader\"\nprovider = \"openai-compatible\"\nendpoint = \"{endpoint}\"\nmodel = \"reader-test\"\nratings = [\"general\", \"teen\"]\n[[routing]]\nroute = \"reader_sim\"\nagent = \"reader\"\n")).unwrap();
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(routes.display().to_string()),
    })
    .unwrap();
    server
}

async fn editorial_scene_fixture(
    responses: Vec<(u16, String)>,
) -> (
    tempfile::TempDir,
    SqliteSpindleService,
    String,
    String,
    PrepareSceneInput,
    GetEditorialQueueInput,
    std::thread::JoinHandle<usize>,
) {
    let (temp, svc) = fresh_service_local().await;
    let project = recap_project(&svc, "Editorial independent review").await;
    let location = svc
        .create_location(CreateLocationInput {
            project_id: project.clone(),
            name: "House".into(),
            summary: "River house".into(),
            realm: None,
            kind: "building".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();
    let branch = svc.repository.get_active_branch(&project).await.unwrap().id;
    recap_scene(
        &svc, &project, 1, 1, 1,
        "The neighbors crossed the bridge after the last ferry docked and hid their lamps in the gaps beneath the old stone.",
    ).await;
    let scene = recap_scene(&svc, &project, 1, 1, 2,
        "Éva believed the third knock. She hid the ledger beneath the sill and watched the shadow move across the only staircase.").await;
    let server = start_editorial_reader(&svc, &temp, responses);
    let prepare = serde_json::from_value(json!({
        "project_id": project, "branch_id": branch, "scene_id": scene,
        "location_id": location.location_id, "intent": "revise"
    }))
    .unwrap();
    let queue = GetEditorialQueueInput {
        project_id: project.clone(),
        branch_id: Some(branch),
        status: None,
        offset: None,
        limit: None,
        preview_item_id: None,
    };
    (temp, svc, project, scene, prepare, queue, server)
}

async fn read_fixture_chapter(svc: &SqliteSpindleService, q: &GetEditorialQueueInput) {
    let out = svc
        .read_episode(ReadEpisodeInput {
            project_id: q.project_id.clone(),
            branch_id: q.branch_id.clone(),
            book_number: 1,
            chapter_number: 1,
            force: false,
        })
        .await
        .unwrap();
    assert_eq!(out.outcome.status, "read");
}

#[tokio::test]
async fn editorial_all_selected_notes_are_reachable_and_a_sixth_changes_freshness() {
    let observations: Vec<_> = (1..=6).map(|n| json!({
        "kind": "confusion", "description": format!("Conversation {n} hid a different clue"),
        "scene_order": 2, "quote": QUOTE,
    })).collect();
    let outcome = json!({"engagement": "steady", "notes": "A hidden visitor.",
        "reactions": {"observations": observations}});
    let response = reader_response(outcome);
    let (_temp, svc, project, scene, mut prep, q, server) =
        editorial_scene_fixture(vec![response]).await;
    let pov = svc
        .create_character(CreateCharacterInput {
            project_id: project.clone(),
            name: "Éva".into(),
            summary: "Keeps the river ledger".into(),
            role: "protagonist".into(),
            realm: None,
            aliases: vec![],
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            initial_state: None,
        })
        .await
        .unwrap();
    prep.character_ids.push(pov.character_id);
    read_fixture_chapter(&svc, &q).await;
    let rows = queue(&svc, &q).await;
    assert_eq!(rows.len(), 6);
    let long_note = format!(
        "Preserve the quiet knock. {}Check that Éva leaves by the cellar.",
        "Clues should belong to Éva’s point of view and follow the river path. ".repeat(48)
    );
    assert!(
        (3000..=4000).contains(&long_note.len()),
        "{} bytes",
        long_note.len()
    );
    for (index, row) in rows.iter().enumerate() {
        assert_eq!(row.reader_observation_current, Some(true));
        let note = if index == 0 {
            long_note.clone()
        } else {
            format!(
                "Retain the knock. Clarify the clue raised in {}. Check its placement.",
                row.item.description
            )
        };
        svc.decide_editorial_item(accept(&project, row, &note))
            .await
            .unwrap();
    }
    let full = svc.prepare_scene(prep.clone()).await.unwrap();
    let threads = &full.scene_purpose.active_threads;
    let seen = threads
        .iter()
        .filter(|thread| thread.kind == "editorial")
        .count();
    assert_eq!(
        seen, 6,
        "all author-selected notes must reach the scene when budget allows"
    );
    assert!(
        full.coverage.truncated_sections.is_empty(),
        "{:?}",
        full.coverage.truncated_sections
    );
    let note = threads
        .iter()
        .find(|thread| thread.id == rows[0].item.id)
        .unwrap();
    assert_eq!(note.next_expectation.as_deref(), Some(long_note.as_str()));
    let packet = full.drafting_packet_v1.as_ref().unwrap();
    let packet_note = packet
        .continuity
        .open_threads
        .iter()
        .find(|item| item.source.source_id == rows[0].item.id)
        .unwrap();
    assert!(packet_note.text.contains(&long_note));

    let tight = svc
        .prepare_scene(PrepareSceneInput {
            budget_tokens: Some(full.coverage.hard_constraint_tokens + 300),
            ..prep.clone()
        })
        .await
        .unwrap();
    let retained = tight
        .scene_purpose
        .active_threads
        .iter()
        .filter(|thread| thread.kind == "editorial")
        .count();
    assert!(
        (1..6).contains(&retained),
        "fit whole notes when some remain affordable"
    );
    assert!(tight.coverage.estimated_tokens <= tight.coverage.budget_tokens);
    assert!(
        tight
            .coverage
            .truncated_sections
            .iter()
            .any(|section| section == "active_threads")
    );
    let omission = tight
        .coverage
        .unavailable_passes
        .iter()
        .find(|pass| pass.pass == "editorial_guidance")
        .expect("coverage identifies omitted editorial instructions");
    assert!(
        omission
            .reason
            .contains(&format!("omitted {}", 6 - retained))
    );
    for selected in threads {
        let kept = tight
            .scene_purpose
            .active_threads
            .iter()
            .any(|thread| thread.id == selected.id);
        assert_eq!(
            omission.reason.contains(&selected.id),
            !kept,
            "coverage matches the omitted items"
        );
    }
    assert_eq!(tight.existing_prose, full.existing_prose);
    assert_eq!(
        tight.dependency_tokens.editorial_revision_hash,
        full.dependency_tokens.editorial_revision_hash
    );
    for selected in &tight.scene_purpose.active_threads {
        assert!(threads.iter().any(
            |item| item.id == selected.id && item.next_expectation == selected.next_expectation
        ));
    }

    // The queue is oldest-first. Changing the oldest approved item was invisible to the old cap.
    let current_rows = queue(&svc, &q).await;
    svc.decide_editorial_item(accept(
        &project,
        &current_rows[0],
        "Keep the knock. Illuminate the other exit.",
    ))
    .await
    .unwrap();
    let stale = svc
        .check_prepare_scene_freshness(
            &project,
            &full.branch_id,
            &full.placement,
            Some(&scene),
            &full.dependency_tokens,
        )
        .await
        .unwrap();
    assert_eq!(stale.stale_components, ["editorial"]);
    assert_eq!(server.join().unwrap(), 1);
}

#[tokio::test]
async fn editorial_decision_after_preflight_does_not_publish_receipt() {
    use crate::sqlite::service::scene_commit::AFTER_SCENE_PREFLIGHT;
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;

    let (_temp, svc, project, scene, prep, q, server) =
        editorial_scene_fixture(vec![reader_reply(true)]).await;
    read_fixture_chapter(&svc, &q).await;
    let rows = queue(&svc, &q).await;
    let selected = reaction(&rows);
    let prior = svc.prepare_scene(prep.clone()).await.unwrap();
    let incumbent = svc.repository.get_scene(&scene).await.unwrap().full_text;
    let mut commit: spindle_core::models::CommitSceneInput = serde_json::from_value(json!({
        "project_id": project, "branch_id": prior.branch_id, "scene_id": scene,
        "dependency_tokens": prior.dependency_tokens,
        "expected_scene_version": prior.scene_version,
        "idempotency_key": "editorial-after-preflight",
        "full_text": "Éva traded the fare for a dry coat and crossed in the morning.",
        "summary": "A different crossing", "content_rating": "general", "authorship": "human"
    }))
    .unwrap();
    let gate = Arc::new((Notify::new(), Notify::new()));
    let delayed = AFTER_SCENE_PREFLIGHT.scope(gate.clone(), svc.commit_scene(commit.clone()));
    let approval = async {
        gate.0.notified().await;
        let decision = svc
            .decide_editorial_item(accept(&project, selected, AUTHOR_NOTE))
            .await;
        gate.1.notify_one();
        decision.unwrap();
    };
    let (result, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(delayed, approval)
    })
    .await
    .unwrap();
    let error = result.unwrap_err();
    assert!(error.to_string().contains("editorial"), "{error:#}");
    assert_eq!(
        svc.repository.get_scene(&scene).await.unwrap().full_text,
        incumbent
    );
    assert!(svc.commit_scene_replay(&commit).await.unwrap().is_none());
    let new = svc.prepare_scene(prep).await.unwrap();
    assert_eq!(new.scene_version, prior.scene_version);
    commit.dependency_tokens = Some(new.dependency_tokens);
    let success = svc.commit_scene(commit.clone()).await.unwrap();
    assert_eq!(success.blocking_count, 0);
    assert!(!success.idempotent_replay);
    let replay = svc.commit_scene(commit).await.unwrap();
    assert!(replay.idempotent_replay);
    assert_eq!(replay.operation_id, success.operation_id);
    assert_eq!(server.join().unwrap(), 1);
}

#[tokio::test]
async fn editorial_revision_budget_preserves_the_incumbent_tail_after_selection() {
    let (_temp, svc, project, scene, prep, q, server) =
        editorial_scene_fixture(vec![reader_reply(true)]).await;
    let original = format!(
        "{}The cellar key at the end must survive. {QUOTE}",
        "The ferry rose and fell in the darkness beneath the iron pier. ".repeat(110),
    );
    assert_eq!(recap_scene(&svc, &project, 1, 1, 2, &original).await, scene);
    read_fixture_chapter(&svc, &q).await;
    let rows = queue(&svc, &q).await;
    let chosen = reaction(&rows);
    assert_eq!(chosen.reader_observation_current, Some(true));

    let full = svc.prepare_scene(prep.clone()).await.unwrap();
    let prepare = || {
        svc.prepare_scene(PrepareSceneInput {
            budget_tokens: Some(full.coverage.estimated_tokens + 20),
            ..prep.clone()
        })
    };
    let baseline = prepare().await.unwrap();
    assert_eq!(baseline.existing_prose.as_deref(), Some(original.as_str()));
    assert!(baseline.scene_purpose.active_threads.is_empty());

    let long_note = format!(
        "Retain the cellar key. {}Check the ferryman arrives in time.",
        "Add only gestures the ferryman could see distinctly from where he waits. ".repeat(50),
    );
    svc.decide_editorial_item(accept(&project, chosen, &long_note))
        .await
        .unwrap();
    let selected = prepare().await.unwrap();
    assert_eq!(
        selected
            .existing_prose
            .as_ref()
            .map(|prose| (prose.len(), prose.ends_with(QUOTE))),
        Some((original.len(), true)),
        "the accepted note cannot displace its supporting passage from the incumbent"
    );
    assert_eq!(selected.existing_prose, baseline.existing_prose);
    assert_eq!(
        selected.coverage.hard_constraint_tokens,
        baseline.coverage.hard_constraint_tokens
    );
    assert_eq!(
        serde_json::to_value(&selected.hard_constraints).unwrap(),
        serde_json::to_value(&baseline.hard_constraints).unwrap()
    );
    assert!(selected.coverage.estimated_tokens <= selected.coverage.budget_tokens);
    assert!(selected.scene_purpose.active_threads.is_empty());
    assert!(
        selected
            .coverage
            .unavailable_passes
            .iter()
            .any(|pass| pass.pass == "editorial_guidance" && pass.reason.contains(&chosen.item.id))
    );
    assert!(
        !selected
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "existing_prose")
    );
    assert_eq!(server.join().unwrap(), 1);
}

#[tokio::test]
async fn editorial_revision_budget_fits_whole_notes_at_the_threshold() {
    let descriptions = ["The stairs seemed to shift.", "The ledger changed hands."];
    let observations: Vec<_> = descriptions
        .iter()
        .map(|description| {
            json!({
                "kind": "confusion", "description": description, "scene_order": 2, "quote": QUOTE,
            })
        })
        .collect();
    let response = reader_response(json!({
        "engagement": "steady", "notes": "A hidden visitor.",
        "reactions": {"observations": observations}
    }));
    let (_temp, svc, project, scene, prep, q, server) =
        editorial_scene_fixture(vec![response]).await;
    let original = format!(
        "{}At the far end of the ferry, Éva pulled the key from her boot. {QUOTE}",
        "The ferry rose and fell in the darkness beneath the iron pier. ".repeat(65),
    );
    assert_eq!(recap_scene(&svc, &project, 1, 1, 2, &original).await, scene);
    read_fixture_chapter(&svc, &q).await;
    let rows = queue(&svc, &q).await;
    assert_eq!(rows.len(), 2);
    let notes = [
        "Keep Éva on the cellar stairs. Check she still sees the door.".to_string(),
        format!(
            "Keep the brass latch. {}Check the ledger is still dry.",
            "Give the ferryman one observable reason to wait before he turns back. ".repeat(9)
        ),
    ];
    let first_line = format!(
        "- [editorial] Selected reader reaction in scene 2 — {} — “{QUOTE}” (accepted; unresolved) | next: {}",
        descriptions[0], notes[0]
    );
    let second_line = format!(
        "- [editorial] Selected reader reaction in scene 2 — {} — “{QUOTE}” (accepted; unresolved) | next: {}",
        descriptions[1], notes[1]
    );
    let full = svc.prepare_scene(prep.clone()).await.unwrap();
    let mandatory = full.coverage.hard_constraint_tokens + original.chars().count() / 4;
    let both_threshold = mandatory
        + format!("## ACTIVE THREADS\n{first_line}\n{second_line}")
            .chars()
            .count()
            / 4;
    let prepare = |budget| {
        svc.prepare_scene(PrepareSceneInput {
            budget_tokens: Some(budget),
            ..prep.clone()
        })
    };
    let before = prepare(both_threshold - 1).await.unwrap();
    assert_eq!(before.existing_prose.as_deref(), Some(original.as_str()));
    assert!(before.scene_purpose.active_threads.is_empty());

    let mut selected_ids = Vec::new();
    for index in [0, 1] {
        let row = rows
            .iter()
            .find(|row| row.item.description == descriptions[index])
            .unwrap();
        assert_eq!(row.reader_observation_current, Some(true));
        svc.decide_editorial_item(accept(&project, row, &notes[index]))
            .await
            .unwrap();
        selected_ids.push(row.item.id.as_str());
    }
    let below = prepare(both_threshold - 1).await.unwrap();
    assert_eq!(
        below.existing_prose.as_ref().map(|prose| prose.len()),
        Some(original.len())
    );
    assert_eq!(below.existing_prose, before.existing_prose);
    let retained = &below.scene_purpose.active_threads;
    assert_eq!(retained.len(), 1);
    let kept = selected_ids
        .iter()
        .position(|id| *id == retained[0].id)
        .unwrap();
    let omitted = 1 - kept;
    assert_eq!(
        retained[0].next_expectation.as_deref(),
        Some(notes[kept].as_str())
    );
    let omitted_prefix: String = notes[omitted].chars().take(20).collect();
    assert!(
        !serde_json::to_string(&below)
            .unwrap()
            .contains(&omitted_prefix)
    );
    let omission = below
        .coverage
        .unavailable_passes
        .iter()
        .find(|pass| pass.pass == "editorial_guidance")
        .unwrap();
    assert!(omission.reason.contains("omitted 1"));
    assert!(omission.reason.contains(selected_ids[omitted]));
    assert!(!omission.reason.contains(selected_ids[kept]));
    assert!(
        below
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "active_threads")
    );
    assert!(
        below
            .coverage
            .included_sections
            .iter()
            .any(|s| s == "active_threads")
    );
    assert!(below.coverage.estimated_tokens <= both_threshold - 1);

    let exact = prepare(both_threshold).await.unwrap();
    assert_eq!(exact.existing_prose, before.existing_prose);
    assert_eq!(exact.scene_purpose.active_threads.len(), 2);
    for thread in &exact.scene_purpose.active_threads {
        let index = selected_ids.iter().position(|id| *id == thread.id).unwrap();
        assert_eq!(
            thread.next_expectation.as_deref(),
            Some(notes[index].as_str())
        );
    }
    assert_eq!(exact.coverage.estimated_tokens, both_threshold);
    assert!(
        !exact
            .coverage
            .unavailable_passes
            .iter()
            .any(|p| p.pass == "editorial_guidance")
    );
    assert!(
        !exact
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "active_threads")
    );
    assert_eq!(
        below.dependency_tokens.editorial_revision_hash,
        exact.dependency_tokens.editorial_revision_hash
    );
    assert_eq!(server.join().unwrap(), 1);
}

#[tokio::test]
async fn editorial_revision_budget_discloses_a_partial_incumbent_without_a_selection() {
    let (_temp, svc, project, scene, prep, q, server) =
        editorial_scene_fixture(vec![reader_reply(true)]).await;
    let original = format!(
        "{}Only Éva knew where the ledger was hidden. {QUOTE}",
        "The ferry rose and fell in the darkness beneath the iron pier. ".repeat(75),
    );
    assert_eq!(recap_scene(&svc, &project, 1, 1, 2, &original).await, scene);
    read_fixture_chapter(&svc, &q).await;

    let full = svc.prepare_scene(prep.clone()).await.unwrap();
    let hard = full.coverage.hard_constraint_tokens;
    let too_small = svc
        .prepare_scene(PrepareSceneInput {
            budget_tokens: Some(hard - 1),
            ..prep.clone()
        })
        .await
        .unwrap_err();
    assert!(
        too_small
            .to_string()
            .contains("too small to fit hard constraints")
    );
    let partial = svc
        .prepare_scene(PrepareSceneInput {
            budget_tokens: Some(hard + 100),
            ..prep.clone()
        })
        .await
        .unwrap();
    let excerpt = partial
        .existing_prose
        .as_deref()
        .expect("some incumbent fits");
    assert!(original.starts_with(excerpt.trim_end_matches('.')));
    assert!(!excerpt.contains(QUOTE));
    assert!(partial.coverage.estimated_tokens <= hard + 100);
    assert!(
        partial
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "existing_prose")
    );
    assert!(
        !partial
            .coverage
            .included_sections
            .iter()
            .any(|s| s == "existing_prose")
    );
    assert!(partial.scene_purpose.active_threads.is_empty());
    assert!(
        !partial
            .coverage
            .unavailable_passes
            .iter()
            .any(|p| p.pass == "editorial_guidance")
    );
    let notice = partial
        .coverage
        .unavailable_passes
        .iter()
        .find(|pass| pass.pass == "existing_prose")
        .expect("the revision response identifies the omitted source");
    let source_id = notice
        .reason
        .split_whitespace()
        .find_map(|word| word.strip_prefix("bible://"))
        .unwrap();
    assert_eq!(partial.scene_id.as_deref(), Some(source_id));
    assert_eq!(source_id, scene);
    let source = svc.read_entity_by_id(source_id).await.unwrap();
    assert_eq!(source["full_text"].as_str(), Some(original.as_str()));

    let rows = queue(&svc, &q).await;
    svc.decide_editorial_item(accept(&project, reaction(&rows), AUTHOR_NOTE))
        .await
        .unwrap();
    let selected = svc
        .prepare_scene(PrepareSceneInput {
            budget_tokens: Some(hard + 100),
            ..prep
        })
        .await
        .unwrap();
    assert!(
        selected
            .existing_prose
            .as_ref()
            .is_some_and(|prose| prose.len() >= excerpt.len()
                && original.starts_with(prose.trim_end_matches('.')))
    );
    assert!(selected.coverage.estimated_tokens <= hard + 100);
    assert_eq!(server.join().unwrap(), 1);
}
