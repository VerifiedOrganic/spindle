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
    let (_temp, svc) = fresh_service_local().await;
    let project = recap_project(&svc, "Editorial freshness").await;
    let original = "MOCK_READER_DIP. Éva made the same bargain until the ferry left without her and she had to cross the river in a borrowed boat.";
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
