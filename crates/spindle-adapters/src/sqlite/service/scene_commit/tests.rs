use super::*;
use crate::sqlite::service::scene_commit::commit_scene_payload_hash;

use spindle_core::models::{CharacterEmotionalProfileData, CharacterVoiceProfileData};
use spindle_core::models::{
    CommitSceneCanonicalFactEntry, CommitSceneChapterSummary, CommitSceneCharacterStateEntry,
    CommitSceneCharacterStatePatch, CommitSceneContinuityPackage, CommitSceneInput,
    CommitSceneKnowledgeEntry, CommitSceneProseSource, CommitSceneQuantityStateEntry,
    CommitSceneRelationshipEntry, CommitSceneStoryPlacement, CommitSceneTimelineEventEntry,
    ContentRating, CreateBranchInput, CreateCharacterInput, CreateFutureKnowledgeInput,
    CreateLocationInput, CreateProjectInput, CreateRelationshipInput, PrepareSceneInput,
    PrepareSceneIntent, ReaderContract, RegisterCanonicalFactInput, SaveSceneDraftInput,
    SceneAuthorship, SceneBeatAnnotationInput, SwitchBranchInput,
};

fn base_commit(project_id: &str, text: &str) -> CommitSceneInput {
    CommitSceneInput {
        project_id: project_id.to_string(),
        branch_id: None,
        preparation_id: None,
        context_revision_token: None,
        dependency_tokens: None,
        scene_id: None,
        book_number: Some(1),
        chapter_number: Some(1),
        scene_order: Some(1),
        expected_scene_version: None,
        full_text: text.to_string(),
        prose_path: None,
        expected_sha256: None,
        summary: "scene summary".to_string(),
        content_rating: ContentRating::General,
        location_id: None,
        tone: None,
        authorship: SceneAuthorship::Human,
        generation_receipt: None,
        continuity: CommitSceneContinuityPackage::default(),
        beat_annotations: Vec::new(),
        chapter_summary: None,
        run_id: None,
        expected_phase: None,
        dry_run: false,
        idempotency_key: None,
    }
}

#[test]
fn preserves_pre_0_4_inline_payload_hash() {
    let input = base_commit("project:legacy", "Legacy inline prose.");
    let mut legacy = serde_json::to_value(&input).unwrap();
    if let Some(object) = legacy.as_object_mut() {
        object.remove("dry_run");
        object.remove("idempotency_key");
        object.remove("prose_path");
        object.remove("expected_sha256");
    }
    let legacy_hash = generation_sha256_hex(&serde_json::to_vec(&legacy).unwrap());
    assert_eq!(commit_scene_payload_hash(&input).unwrap(), legacy_hash);
}

async fn fresh_workspace_service() -> (tempfile::TempDir, SqliteSpindleService) {
    use crate::ai::ModelRouter;
    use crate::sqlite::{Repository, SqlitePool};

    let temp = tempfile::TempDir::new().unwrap();
    let root = temp.path().join("book");
    let data_dir = root.join(".spindle");
    std::fs::create_dir_all(&data_dir).unwrap();
    let pool = SqlitePool::open(&data_dir.join("spindle.db"))
        .await
        .unwrap();
    let repository = Repository::with_model_router(pool, data_dir, ModelRouter::local_only());
    (temp, SqliteSpindleService::new(repository))
}

async fn project(svc: &SqliteSpindleService, name: &str) -> CreateProjectOutput {
    svc.create_project(CreateProjectInput {
        name: name.to_string(),
        project_type: "novel".to_string(),
        genre: "fantasy".to_string(),
        reader_contract: ReaderContract {
            promise: "clean continuity".to_string(),
            style_notes: Vec::new(),
            boundaries: Vec::new(),
        },
    })
    .await
    .unwrap()
}

async fn character(svc: &SqliteSpindleService, project_id: &str, name: &str) -> String {
    svc.create_character(CreateCharacterInput {
        aliases: Vec::new(),
        project_id: project_id.to_string(),
        name: name.to_string(),
        summary: "A traveller.".to_string(),
        role: "protagonist".to_string(),
        realm: None,
        voice_profile: CharacterVoiceProfileData::default(),
        emotional_profile: CharacterEmotionalProfileData::default(),
        initial_state: None,
    })
    .await
    .unwrap()
    .character_id
}

async fn location(svc: &SqliteSpindleService, project_id: &str) -> String {
    svc.create_location(CreateLocationInput {
        project_id: project_id.to_string(),
        name: "The Lockhouse".to_string(),
        kind: "harbor".to_string(),
        realm: None,
        summary: "A lamplit stone room above the canal.".to_string(),
        initial_state: Default::default(),
    })
    .await
    .unwrap()
    .location_id
}

#[tokio::test]
async fn commit_scene_file_prose_receipt_matches_inline() {
    let (temp, svc) = fresh_workspace_service().await;
    let root = temp.path().join("book");
    std::fs::create_dir_all(root.join("scenes")).unwrap();
    let prose = "The lockhouse was quiet.\nMara barred the door.\n";
    std::fs::write(root.join("scenes/ch1.md"), prose).unwrap();
    let project = project(&svc, "prose-path-receipt").await;

    let mut inline = base_commit(&project.project_id, prose);
    inline.scene_order = Some(1);
    let inline = svc.commit_scene(inline).await.unwrap();
    let inline_receipt = inline.prose.expect("inline prose receipt");

    let mut file = base_commit(&project.project_id, "");
    file.scene_order = Some(2);
    file.prose_path = Some("scenes/ch1.md".to_string());
    let file = svc.commit_scene(file).await.unwrap();
    let file_receipt = file.prose.expect("file prose receipt");

    assert_eq!(inline_receipt.source, CommitSceneProseSource::Inline);
    assert_eq!(inline_receipt.path, None);
    assert_eq!(file_receipt.source, CommitSceneProseSource::File);
    assert_eq!(file_receipt.path.as_deref(), Some("scenes/ch1.md"));
    assert_eq!(file_receipt.byte_count, prose.len());
    assert_eq!(file_receipt.sha256, inline_receipt.sha256);
    assert_eq!(file_receipt.byte_count, inline_receipt.byte_count);
}

#[tokio::test]
async fn commit_scene_intensity_beat_update_preserves_only_current_measurement() {
    use spindle_core::models::AnnotateSceneBeatsInput;

    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "Intensity receipt").await;
    let mut commit = base_commit(&project.project_id, "Mara locks the door.");
    let first = svc.commit_scene(commit.clone()).await.unwrap();
    svc.annotate_scene_beats(AnnotateSceneBeatsInput {
        project_id: project.project_id.clone(),
        scene_id: first.scene_id.clone(),
        beats: vec![],
        motif_ids: vec![],
        theme_ids: vec![],
        conflict_ids: vec![],
        intensity: Some(0.7),
    })
    .await
    .unwrap();
    commit.scene_id = Some(first.scene_id.clone());
    commit.beat_annotations = vec![SceneBeatAnnotationInput {
        beat_type: "decision".into(),
        summary: "Mara chooses to bar the door.".into(),
    }];
    commit.summary = "An updated summary for the same prose.".into();
    svc.commit_scene(commit.clone()).await.unwrap();
    let annotation = svc
        .repository()
        .get_scene_beat_annotation(&project.branch_id, &first.scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(annotation.intensity, Some(0.7));

    commit.full_text = "Mara steps through the open door and waves down her brother.".into();
    svc.commit_scene(commit).await.unwrap();
    let annotation = svc
        .repository()
        .get_scene_beat_annotation(&project.branch_id, &first.scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(annotation.beats.len(), 1);
    assert_eq!(
        annotation.intensity, None,
        "old measurement copied onto the replacement"
    );
}

#[tokio::test]
async fn commit_scene_dry_run_has_zero_side_effects_and_replays_idempotently() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-idempotency").await;
    let character_id = character(&svc, &project.project_id, "Mara").await;

    let mut input = base_commit(&project.project_id, "Mara locked the door.");
    input.idempotency_key = Some("scene-1".to_string());
    input.continuity.character_states = vec![CommitSceneCharacterStateEntry {
        character_id: character_id.clone(),
        changes: CommitSceneCharacterStatePatch {
            notes: Some(vec!["wary".to_string()]),
            source_summary: Some("the lockhouse exchange".to_string()),
            ..Default::default()
        },
    }];
    input.beat_annotations = vec![SceneBeatAnnotationInput {
        beat_type: "decision".to_string(),
        summary: "Mara chooses to bar the door.".to_string(),
    }];
    input.chapter_summary = Some(CommitSceneChapterSummary {
        summary: "Mara secures the lockhouse.".to_string(),
        ..Default::default()
    });
    input.dry_run = true;

    let preview = svc.commit_scene(input.clone()).await.unwrap();
    assert!(preview.dry_run);
    assert_eq!(preview.blocking_count, 0);
    assert_eq!(preview.applied.total_applied, 1);
    assert_eq!(preview.beat_count, 1);
    assert_eq!(preview.version_number, 1);
    let branch_id = svc
        .repository
        .active_branch_id_public(&project.project_id)
        .await
        .unwrap();
    assert!(
        svc.repository
            .find_scene_by_natural_key(&project.project_id, &branch_id, 1, 1, 1)
            .await
            .unwrap()
            .is_none(),
        "dry run must not create a scene"
    );
    assert!(
        svc.repository
            .find_scene_commit_receipt("scene-1")
            .await
            .unwrap()
            .is_none(),
        "dry run must not claim the idempotency key"
    );

    input.dry_run = false;
    let committed = svc.commit_scene(input.clone()).await.unwrap();
    assert!(!committed.dry_run);
    assert!(!committed.idempotent_replay);
    assert_eq!(committed.applied.character_state_ids.len(), 1);
    assert_eq!(committed.beat_count, 1);
    assert!(committed.chapter_summary_saved);
    let cursor = svc
        .repository
        .get_writer_position(&project.project_id, &branch_id)
        .await
        .unwrap()
        .expect("writer cursor moves on a live commit");
    assert_eq!(
        cursor.scene_id.as_deref(),
        Some(committed.scene_id.as_str())
    );
    assert!(
        svc.repository
            .get_scene_beat_annotation(&branch_id, &committed.scene_id)
            .await
            .unwrap()
            .is_some(),
        "beats land with the commit"
    );
    assert!(
        svc.repository
            .get_chapter_summary(&project.project_id, &branch_id, 1, 1)
            .await
            .unwrap()
            .is_some(),
        "chapter summary lands with the commit"
    );

    // Same key + payload: the stored receipt returns, with no second write.
    let replay = svc.commit_scene(input.clone()).await.unwrap();
    assert!(replay.idempotent_replay);
    assert_eq!(replay.operation_id, committed.operation_id);
    assert_eq!(replay.scene_id, committed.scene_id);
    assert_eq!(
        replay.applied.total_applied,
        committed.applied.total_applied
    );

    // Same key + different payload: rejected.
    let mut conflicting = input;
    conflicting.summary = "a different summary".to_string();
    let error = svc.commit_scene(conflicting).await.unwrap_err();
    assert!(
        error.to_string().contains("different commit payload"),
        "{error:#}"
    );
}

#[tokio::test]
async fn commit_scene_rejects_stale_version_and_preparation_token_without_writing() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-stale").await;
    let location_id = location(&svc, &project.project_id).await;
    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "The lockhouse was quiet.".to_string(),
            summary: "quiet".to_string(),
            content_rating: ContentRating::General,
            location_id: Some(location_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();

    let mut input = base_commit(&project.project_id, "The lockhouse was not quiet.");
    input.scene_id = Some(saved.scene_id.clone());
    input.expected_scene_version = Some(42);
    let stale = svc.commit_scene(input.clone()).await.unwrap_err();
    assert!(stale.to_string().contains("stale expected_scene_version"));
    let after = svc.repository.get_scene(&saved.scene_id).await.unwrap();
    assert_eq!(after.full_text, "The lockhouse was quiet.");

    let prepared = svc
        .prepare_scene(PrepareSceneInput {
            project_id: project.project_id.clone(),
            scene_id: Some(saved.scene_id.clone()),
            location_id: Some(location_id),
            intent: Some(PrepareSceneIntent::Revise),
            ..Default::default()
        })
        .await
        .unwrap();

    let mut stale_token = input.clone();
    stale_token.expected_scene_version = Some(1);
    stale_token.context_revision_token = Some("bogus-token".to_string());
    let error = svc.commit_scene(stale_token).await.unwrap_err();
    assert!(error.to_string().contains("stale context_revision_token"));

    let mut live = input;
    live.expected_scene_version = Some(1);
    live.context_revision_token = Some(prepared.context_revision_token.clone());
    let output = svc.commit_scene(live).await.unwrap();
    assert_eq!(output.blocking_count, 0);
    let after = svc.repository.get_scene(&saved.scene_id).await.unwrap();
    assert_eq!(after.full_text, "The lockhouse was not quiet.");

    // The token prepared before the commit now fails the freshness check
    // because the scene text dependency changed.
    let mut replay_token = base_commit(&project.project_id, "Another pass.");
    replay_token.scene_id = Some(saved.scene_id);
    replay_token.expected_scene_version = Some(2);
    replay_token.context_revision_token = Some(prepared.context_revision_token);
    let error = svc.commit_scene(replay_token).await.unwrap_err();
    assert!(error.to_string().contains("stale context_revision_token"));
}

#[tokio::test]
async fn commit_scene_blocking_gate_writes_nothing() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-blocked").await;
    svc.register_canonical_fact(RegisterCanonicalFactInput {
        project_id: project.project_id.clone(),
        scene_id: None,
        book_number: 1,
        chapter_number: 1,
        fact_type: Some("world".to_string()),
        key: Some("sky_color".to_string()),
        value: Some("blue".to_string()),
        context: None,
        subject_table: Some("project".to_string()),
        subject_id: Some(project.project_id.clone()),
        predicate: Some("sky_color".to_string()),
        value_kind: Some("string".to_string()),
        value_text: Some("blue".to_string()),
        value_number: None,
        value_unit: None,
        value_json: None,
        aliases: Vec::new(),
        scope: None,
        valid_from: None,
        valid_until: None,
        legacy_untyped: None,
        supersedes_fact_id: None,
        secrecy: None,
    })
    .await
    .unwrap();

    let mut input = base_commit(&project.project_id, "The sky was green over the harbor.");
    input.continuity.canonical_facts = vec![CommitSceneCanonicalFactEntry {
        subject_table: Some("project".to_string()),
        subject_id: Some(project.project_id.clone()),
        predicate: Some("sky_color".to_string()),
        value_text: Some("green".to_string()),
        value_kind: Some("string".to_string()),
        ..Default::default()
    }];

    let output = svc.commit_scene(input).await.unwrap();
    assert!(output.blocking_count > 0);
    assert!(!output.dry_run);
    assert!(
        output
            .issues
            .iter()
            .any(|issue| issue.check_type == "canonical_fact_consistency")
    );
    let branch_id = svc
        .repository
        .active_branch_id_public(&project.project_id)
        .await
        .unwrap();
    assert!(
        svc.repository
            .find_scene_by_natural_key(&project.project_id, &branch_id, 1, 1, 1)
            .await
            .unwrap()
            .is_none(),
        "a blocking gate must not create the scene"
    );
    let facts = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(&project.project_id, &branch_id)
        .await
        .unwrap();
    assert_eq!(
        facts.len(),
        1,
        "the declared contradicting fact was not written"
    );
}

#[tokio::test]
async fn commit_scene_replaces_child_branch_continuity_deltas_and_canon() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-child-branch").await;
    let a = character(&svc, &project.project_id, "Rowan").await;
    let b = character(&svc, &project.project_id, "Sylvi").await;
    svc.create_relationship(CreateRelationshipInput {
        character_a_id: a.clone(),
        character_b_id: b.clone(),
        relationship_type: "companions".to_string(),
        initial_trust: 50,
        initial_tension: 30,
        dynamics: vec!["wary allies".to_string()],
    })
    .await
    .unwrap();
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            name: "child".to_string(),
            branch_type: "alternate".to_string(),
            description: None,
            parent_branch_id: Some(project.branch_id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();

    let mut first = base_commit(&project.project_id, "Rowan shared the rations.");
    first.continuity.relationship_updates = vec![CommitSceneRelationshipEntry {
        character_a_id: a.clone(),
        character_b_id: b.clone(),
        trust_delta: 10,
        tension_delta: -5,
        reason: "shared rations".to_string(),
    }];
    let first = svc.commit_scene(first).await.unwrap();
    let rels = svc
        .repository
        .list_relationships_by_branch(&child.branch_id)
        .await
        .unwrap();
    assert_eq!((rels[0].trust, rels[0].tension), (60, 25));

    // Recommitting with a different delta replaces the scene's prior
    // contribution on the child branch instead of stacking on top.
    let mut second = base_commit(&project.project_id, "Rowan saved Sylvi from the ambush.");
    second.scene_id = Some(first.scene_id.clone());
    second.continuity.relationship_updates = vec![CommitSceneRelationshipEntry {
        character_a_id: a.clone(),
        character_b_id: b.clone(),
        trust_delta: 15,
        tension_delta: -10,
        reason: "saved from ambush".to_string(),
    }];
    svc.commit_scene(second).await.unwrap();
    let rels = svc
        .repository
        .list_relationships_by_branch(&child.branch_id)
        .await
        .unwrap();
    assert_eq!((rels[0].trust, rels[0].tension), (65, 20));

    // Omitting the relationship this time reverses the scene's contribution.
    let mut third = base_commit(&project.project_id, "They walked in silence.");
    third.scene_id = Some(first.scene_id);
    svc.commit_scene(third).await.unwrap();
    let rels = svc
        .repository
        .list_relationships_by_branch(&child.branch_id)
        .await
        .unwrap();
    assert_eq!((rels[0].trust, rels[0].tension), (50, 30));

    // Canon replacement on the child branch: a superseding fact retires the
    // earlier one without leaking to the parent branch.
    let mut fact_one = base_commit(&project.project_id, "The blade was iron.");
    fact_one.continuity.canonical_facts = vec![CommitSceneCanonicalFactEntry {
        subject_table: Some("project".to_string()),
        subject_id: Some(project.project_id.clone()),
        predicate: Some("blade_metal".to_string()),
        value_text: Some("iron".to_string()),
        value_kind: Some("string".to_string()),
        ..Default::default()
    }];
    let fact_one = svc.commit_scene(fact_one).await.unwrap();
    let first_fact_id = fact_one.applied.canonical_fact_ids[0].clone();
    let mut fact_two = base_commit(&project.project_id, "The blade was reforged in steel.");
    fact_two.continuity.canonical_facts = vec![CommitSceneCanonicalFactEntry {
        subject_table: Some("project".to_string()),
        subject_id: Some(project.project_id.clone()),
        predicate: Some("blade_metal".to_string()),
        value_text: Some("steel".to_string()),
        value_kind: Some("string".to_string()),
        supersedes_fact_id: Some(first_fact_id.clone()),
        ..Default::default()
    }];
    svc.commit_scene(fact_two).await.unwrap();
    let child_facts = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(&project.project_id, &child.branch_id)
        .await
        .unwrap();
    assert!(
        child_facts.iter().all(|fact| fact.id != first_fact_id),
        "the superseded fact is inactive on the child branch"
    );
    assert!(
        child_facts
            .iter()
            .any(|fact| fact.predicate == "blade_metal"
                && fact.value_text.as_deref() == Some("steel")),
        "the replacement fact is active on the child branch"
    );
    let parent_facts = svc
        .repository
        .list_active_canonical_facts_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert!(
        parent_facts.is_empty(),
        "child-branch canon must not leak to the parent branch"
    );
}

#[tokio::test]
async fn commit_scene_version_advances_on_each_revision_and_matches_prepare() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-version").await;
    let location_id = location(&svc, &project.project_id).await;
    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "The lockhouse was quiet.".to_string(),
            summary: "quiet".to_string(),
            content_rating: ContentRating::General,
            location_id: Some(location_id.clone()),
            ..Default::default()
        })
        .await
        .unwrap();

    let mut first = base_commit(&project.project_id, "The lockhouse was not quiet.");
    first.scene_id = Some(saved.scene_id.clone());
    first.expected_scene_version = Some(1);
    let first = svc.commit_scene(first).await.unwrap();
    assert_eq!(first.version_number, 2);

    let prepared = svc
        .prepare_scene(PrepareSceneInput {
            project_id: project.project_id.clone(),
            scene_id: Some(saved.scene_id.clone()),
            location_id: Some(location_id),
            intent: Some(PrepareSceneIntent::Revise),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(prepared.scene_version, Some(2));

    // The same expected version can no longer overwrite the revision.
    let mut stale = base_commit(&project.project_id, "A second overwrite attempt.");
    stale.scene_id = Some(saved.scene_id.clone());
    stale.expected_scene_version = Some(1);
    let error = svc.commit_scene(stale).await.unwrap_err();
    assert!(
        error.to_string().contains("stale expected_scene_version"),
        "{error:#}"
    );

    let mut second = base_commit(&project.project_id, "The lockhouse stayed quiet.");
    second.scene_id = Some(saved.scene_id.clone());
    second.expected_scene_version = Some(2);
    let second = svc.commit_scene(second).await.unwrap();
    assert_eq!(second.version_number, 3);
    let prepared = svc
        .prepare_scene(PrepareSceneInput {
            project_id: project.project_id.clone(),
            scene_id: Some(saved.scene_id),
            intent: Some(PrepareSceneIntent::Revise),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(prepared.scene_version, Some(3));
}

#[tokio::test]
async fn commit_scene_concurrent_creates_with_expected_zero_only_one_wins() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-concurrent").await;

    let mut first = base_commit(&project.project_id, "The first create attempt landed.");
    first.expected_scene_version = Some(0);
    let mut second = base_commit(&project.project_id, "The second create attempt must lose.");
    second.expected_scene_version = Some(0);

    let (first_result, second_result) =
        tokio::join!(svc.commit_scene(first), svc.commit_scene(second));
    let successes = [first_result.is_ok(), second_result.is_ok()]
        .into_iter()
        .filter(|ok| *ok)
        .count();
    assert_eq!(
        successes,
        1,
        "exactly one racing create with expected version 0 may win: {:?} / {:?}",
        first_result.as_ref().err().map(|error| error.to_string()),
        second_result.as_ref().err().map(|error| error.to_string())
    );
    let error = if let Err(err) = first_result {
        err
    } else {
        second_result.unwrap_err()
    };
    assert!(
        error.to_string().contains("stale expected_scene_version"),
        "{error:#}"
    );
    let branch_id = svc
        .repository
        .active_branch_id_public(&project.project_id)
        .await
        .unwrap();
    let scene = svc
        .repository
        .find_scene_by_natural_key(&project.project_id, &branch_id, 1, 1, 1)
        .await
        .unwrap()
        .expect("the winning create persisted one scene");
    assert!(
        scene.full_text == "The first create attempt landed."
            || scene.full_text == "The second create attempt must lose."
    );
}

#[tokio::test]
async fn commit_scene_rejects_stale_authoring_handoff_plan_revision() {
    use crate::sqlite::records::{AuthoringRun, AuthoringRunChapter, AuthoringRunScene};

    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-handoff").await;
    let branch_id = svc
        .repository
        .active_branch_id_public(&project.project_id)
        .await
        .unwrap();
    let run_id = format!(
        "authoring_run:{}",
        ulid::Ulid::new().to_string().to_lowercase()
    );
    let now = chrono::Utc::now();
    svc.repository
        .save_authoring_run(
            AuthoringRun {
                id: run_id.clone(),
                project_id: project.project_id.clone(),
                active_branch_id: branch_id,
                book_number: 1,
                start_chapter: 1,
                end_chapter: 1,
                checkpoint_interval: 1,
                last_checkpoint_end_chapter: 0,
                artifacts_dir: "../artifacts".to_string(),
                editorial_directives: Vec::new(),
                status: "active".to_string(),
                created_at: now,
                updated_at: now,
                mining_policy: None,
                max_revise_attempts: None,
                checkpoint_policy: None,
                replan_policy: None,
                draft_mode: None,
            },
            vec![AuthoringRunChapter {
                authoring_run_id: run_id.clone(),
                chapter_number: 1,
                planned: true,
                synopsis: "stale handoff".to_string(),
                pov_character_id: None,
                status: "in_progress".to_string(),
                summary_saved: false,
                summary_artifact_path: None,
                replan_status: None,
                replan_detail: None,
            }],
            vec![AuthoringRunScene {
                authoring_run_id: run_id.clone(),
                chapter_number: 1,
                scene_order: 1,
                character_ids: Vec::new(),
                location_id: "location:x".to_string(),
                content_rating: "general".to_string(),
                tone: None,
                source_path: None,
                phase: "draft_saved".to_string(),
                scene_id: None,
                scene_artifact_path: None,
                draft_diagnostics: Some(serde_json::json!({
                    "superseded_handoff_plan_revision": 1,
                    "handoff_plan_revision": 1
                })),
                blocked_reason: None,
                research_required: None,
                research_tags: Vec::new(),
                explicit_query: None,
                mine_status: None,
                mine_detail: None,
                verify_status: None,
                verify_detail: None,
                revise_attempts: 0,
                last_finding_fingerprint: None,
                replacement_for_revision: None,
            }],
            Vec::new(),
        )
        .await
        .unwrap();

    let mut input = base_commit(&project.project_id, "Stale handoff prose must not commit.");
    input.run_id = Some(run_id);
    let error = svc.commit_scene(input).await.unwrap_err();
    assert!(
        error.to_string().contains("stale host draft handoff"),
        "{error:#}"
    );
    assert!(
        svc.repository
            .find_scene_by_natural_key(
                &project.project_id,
                &svc.repository
                    .active_branch_id_public(&project.project_id)
                    .await
                    .unwrap(),
                1,
                1,
                1
            )
            .await
            .unwrap()
            .is_none(),
        "a rejected handoff must not create a scene"
    );
}

#[tokio::test]
async fn commit_scene_retcon_scan_uses_proposed_revision_text() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-retcon").await;
    let character_id = character(&svc, &project.project_id, "Mara").await;
    svc.create_future_knowledge(CreateFutureKnowledgeInput {
        project_id: project.project_id.clone(),
        character_id,
        knowledge_summary: "the hidden vault".to_string(),
        source: "an old letter".to_string(),
        learned_at: spindle_core::models::StoryPlacement {
            book_number: 3,
            chapter_number: 1,
            scene_order: Some(1),
            note: None,
        },
        expires_at: None,
        notes: Vec::new(),
    })
    .await
    .unwrap();

    // A revision that INTRODUCES future knowledge must be blocked even though
    // the persisted text was clean.
    let clean = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara waited by the door.".to_string(),
            summary: "waiting".to_string(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let mut introducing = base_commit(&project.project_id, "Mara mentioned the hidden vault.");
    introducing.scene_id = Some(clean.scene_id.clone());
    introducing.expected_scene_version = Some(1);
    let blocked = svc.commit_scene(introducing).await.unwrap();
    assert!(blocked.blocking_count > 0);
    assert!(
        blocked
            .issues
            .iter()
            .any(|issue| issue.check_type == "retcon_reachability"),
        "{:?}",
        blocked.issues
    );
    let unchanged = svc.repository.get_scene(&clean.scene_id).await.unwrap();
    assert_eq!(unchanged.full_text, "Mara waited by the door.");

    // A revision that REMOVES an existing violation must not inherit the
    // persisted text's finding.
    let offending = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            full_text: "Mara mentioned the hidden vault.".to_string(),
            summary: "telling".to_string(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let mut removing = base_commit(&project.project_id, "Mara waited in silence.");
    removing.scene_id = Some(offending.scene_id.clone());
    removing.expected_scene_version = Some(1);
    let clean_output = svc.commit_scene(removing).await.unwrap();
    assert_eq!(clean_output.blocking_count, 0);
    assert!(
        clean_output
            .issues
            .iter()
            .all(|issue| issue.check_type != "retcon_reachability")
    );
}

#[tokio::test]
async fn commit_scene_applies_quantity_promises_and_timeline_atomically() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "commit-package").await;
    let character_id = character(&svc, &project.project_id, "Mara").await;

    let mut input = base_commit(&project.project_id, "Mara spent two coins at the lock.");
    input.continuity.quantity_states = vec![CommitSceneQuantityStateEntry {
        subject_table: "character".to_string(),
        subject_id: character_id.clone(),
        measure: "coin".to_string(),
        state: Default::default(),
    }];
    input.continuity.narrative_promises = vec![spindle_core::models::CommitScenePromiseEntry {
        promise_type: "mystery".to_string(),
        description: "The lock-keeper knows more than she admits.".to_string(),
        planted_at: CommitSceneStoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            note: None,
        },
        planned_payoff: None,
        notes: Vec::new(),
    }];
    input.continuity.timeline_events = vec![CommitSceneTimelineEventEntry {
        title: "The lockhouse bargain".to_string(),
        event_type: "deal".to_string(),
        placement: CommitSceneStoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            note: None,
        },
        summary: "Mara trades the cipher coin.".to_string(),
        related_entity_ids: vec![character_id.clone()],
    }];
    input.continuity.knowledge_learned = vec![CommitSceneKnowledgeEntry {
        character_id: character_id.clone(),
        fact: "The lock-keeper is lying.".to_string(),
        source_summary: Some("the too-quick answer".to_string()),
        secret_of_fact_id: None,
        reader_visible: Some(true),
    }];

    let output = svc.commit_scene(input).await.unwrap();
    assert_eq!(output.blocking_count, 0);
    assert_eq!(output.applied.quantity_state_ids.len(), 1);
    assert_eq!(output.applied.narrative_promise_ids.len(), 1);
    assert_eq!(output.applied.timeline_event_ids.len(), 1);
    assert_eq!(output.applied.knowledge_fact_ids.len(), 1);
    assert_eq!(output.applied.total_applied, 4);
    assert_eq!(output.version_number, 1);
}

#[tokio::test]
async fn same_commit_respawn_state_supersedes_prior_death() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "respawn-commit").await;
    let character_id = character(&svc, &project.project_id, "Ada Ward").await;

    let mut death = base_commit(
        &project.project_id,
        "Ada Ward closed the atlas and went still.",
    );
    death.scene_order = Some(1);
    death.continuity.character_states = vec![CommitSceneCharacterStateEntry {
        character_id: character_id.clone(),
        changes: CommitSceneCharacterStatePatch {
            status: Some(vec!["dead at the crossing: killed by a rival".into()]),
            ..Default::default()
        },
    }];
    svc.commit_scene(death).await.unwrap();
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: project.project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();

    let mut respawn = base_commit(
        &project.project_id,
        "Ada Ward woke somewhere new and crossed the yard.",
    );
    respawn.book_number = Some(1);
    respawn.chapter_number = Some(2);
    respawn.scene_order = Some(1);
    respawn.continuity.character_states = vec![CommitSceneCharacterStateEntry {
        character_id: character_id.clone(),
        changes: CommitSceneCharacterStatePatch {
            status: Some(vec!["alive".into(), "respawned".into()]),
            ..Default::default()
        },
    }];
    let output = svc.commit_scene(respawn).await.unwrap();
    assert_eq!(output.blocking_count, 0, "{:?}", output.issues);
    assert!(
        !output
            .issues
            .iter()
            .any(|issue| issue.message.contains("Ada Ward")),
        "the respawn state committed with the scene must supersede the prior death: {:?}",
        output.issues
    );
}

#[tokio::test]
async fn commit_scene_blocks_conflicting_default_project_fact_without_writing_prose() {
    let (tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "atomic-project-fact-gate").await;
    let entry = |value: &str| CommitSceneCanonicalFactEntry {
        key: Some("expedition_motto".into()),
        value: Some(value.into()),
        ..Default::default()
    };

    let mut first = base_commit(
        &project.project_id,
        "The motto above the hatch read Keep a watch.",
    );
    first.continuity.canonical_facts = vec![entry("Keep a watch.")];
    first.idempotency_key = Some("motto-seed".into());
    let first_receipt = svc.commit_scene(first).await.unwrap();
    assert_eq!(first_receipt.applied.canonical_fact_ids.len(), 1);
    let first_history = svc
        .repository
        .list_scene_versions(&first_receipt.scene_id)
        .await
        .unwrap();
    let saved_receipt = svc
        .repository
        .find_scene_commit_receipt("motto-seed")
        .await
        .unwrap();
    assert!(saved_receipt.is_some());

    let mut conflicting = base_commit(
        &project.project_id,
        "The motto above the hatch read Travel alone.",
    );
    conflicting.scene_order = Some(2);
    conflicting.idempotency_key = Some("motto-blocked".into());
    conflicting.continuity.canonical_facts = vec![entry("Travel alone.")];
    let receipt = svc.commit_scene(conflicting).await.unwrap();
    assert!(
        receipt.issues.iter().any(|issue| {
            issue.check_type == "canonical_fact_consistency"
                && issue.message.contains("expedition_motto")
        }),
        "conflicting default project fact should be reported, got {:?}",
        receipt.issues
    );
    assert!(receipt.blocking_count > 0);
    assert!(receipt.applied.canonical_fact_ids.is_empty());
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert!(
        repo.find_scene_by_natural_key(&project.project_id, &receipt.branch_id, 1, 1, 2)
            .await
            .unwrap()
            .is_none()
    );
    let facts = repo
        .list_active_canonical_facts_by_project(&project.project_id)
        .await
        .unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].id, first_receipt.applied.canonical_fact_ids[0]);
    assert_eq!(facts[0].value_text.as_deref(), Some("Keep a watch."));
    assert_eq!(
        repo.get_scene(&first_receipt.scene_id)
            .await
            .unwrap()
            .full_text,
        "The motto above the hatch read Keep a watch."
    );
    assert_eq!(
        repo.list_scene_versions(&first_receipt.scene_id)
            .await
            .unwrap()
            .iter()
            .map(|v| &v.id)
            .collect::<Vec<_>>(),
        first_history.iter().map(|v| &v.id).collect::<Vec<_>>()
    );
    assert!(
        repo.find_scene_commit_receipt("motto-blocked")
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(
        repo.find_scene_commit_receipt("motto-seed").await.unwrap(),
        saved_receipt
    );
}

#[tokio::test]
async fn commit_scene_compares_normalized_project_facts_in_dry_run() {
    let (tmp, svc) = fresh_service_local().await;
    let other_project = project(&svc, "other-project-fact-dry-run").await;
    let project = project(&svc, "project-fact-dry-run").await;
    let mut first = base_commit(&project.project_id, "The motto was Keep a watch.");
    first.continuity.canonical_facts = vec![CommitSceneCanonicalFactEntry {
        key: Some("motto".into()),
        value: Some("Keep a watch.".into()),
        ..Default::default()
    }];
    let committed = svc.commit_scene(first).await.unwrap();
    assert_eq!(committed.applied.canonical_fact_ids.len(), 1);

    for (subject_table, subject_id, value, blocked) in [
        ("project", None, "Keep a watch.", false),
        ("character", Some("character:scout"), "Travel alone.", false),
        ("project", None, "Travel alone.", true),
        (
            "project",
            Some(project.project_id.as_str()),
            "Travel alone.",
            true,
        ),
        (
            "project",
            Some(other_project.project_id.as_str()),
            "Travel alone.",
            false,
        ),
    ] {
        let mut preview = base_commit(&project.project_id, "A new scene was proposed.");
        preview.scene_order = Some(2);
        preview.dry_run = true;
        preview.idempotency_key = Some("motto-preview".into());
        preview.continuity.canonical_facts = vec![CommitSceneCanonicalFactEntry {
            subject_table: Some(subject_table.into()),
            subject_id: subject_id.map(str::to_string),
            predicate: Some("motto".into()),
            value_kind: Some("string".into()),
            value_text: Some(value.into()),
            ..Default::default()
        }];
        let output = svc.commit_scene(preview).await.unwrap();
        assert!(output.dry_run);
        assert_eq!(output.blocking_count, usize::from(blocked));
        assert_eq!(
            output
                .issues
                .iter()
                .any(|issue| issue.check_type == "canonical_fact_consistency"),
            blocked
        );
        assert!(output.applied.canonical_fact_ids.is_empty());
    }

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert!(
        repo.find_scene_by_natural_key(&project.project_id, &committed.branch_id, 1, 1, 2)
            .await
            .unwrap()
            .is_none()
    );
    assert!(
        repo.find_scene_commit_receipt("motto-preview")
            .await
            .unwrap()
            .is_none()
    );
    let facts = repo
        .list_active_canonical_facts_by_project(&project.project_id)
        .await
        .unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(facts[0].id, committed.applied.canonical_fact_ids[0]);
}

#[tokio::test]
async fn commit_scene_compares_the_typed_numeric_value() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "atomic-project-typed-value").await;
    let entry = |value| CommitSceneCanonicalFactEntry {
        subject_table: Some("project".into()),
        predicate: Some("spare_cells".into()),
        value_text: Some("inventory".into()),
        value_kind: Some("number".into()),
        value_number: Some(value),
        ..Default::default()
    };
    let mut first = base_commit(&project.project_id, "Three cells remained.");
    first.continuity.canonical_facts = vec![entry(3.0)];
    let committed = svc.commit_scene(first).await.unwrap();
    assert_eq!(committed.applied.canonical_fact_ids.len(), 1);

    let mut second = base_commit(&project.project_id, "The locker was empty.");
    second.scene_order = Some(2);
    second.continuity.canonical_facts = vec![entry(0.0)];
    let rejected = svc.commit_scene(second).await.unwrap();
    assert_eq!(rejected.blocking_count, 1);
    assert!(rejected.issues.iter().any(|issue| {
        issue.check_type == "canonical_fact_consistency" && issue.message.contains("spare_cells")
    }));
    assert!(rejected.applied.canonical_fact_ids.is_empty());
}

#[tokio::test]
async fn commit_scene_rejects_invalid_fact_before_writing() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "invalid-scene-fact").await;
    for (predicate, number, expected) in [
        (" ", Some(3.0), "predicate or key is required"),
        ("spare_cells", None, "finite value_number"),
        ("spare_cells", Some(f64::NAN), "finite value_number"),
    ] {
        let mut input = base_commit(&project.project_id, "There were three cells.");
        input.idempotency_key = Some("invalid-fact".into());
        input.continuity.canonical_facts = vec![CommitSceneCanonicalFactEntry {
            predicate: Some(predicate.into()),
            value_kind: Some("number".into()),
            value_number: number,
            ..Default::default()
        }];
        let error = svc.commit_scene(input).await.expect_err("invalid fact");
        assert!(error.to_string().contains(expected), "{error}");
        assert!(
            svc.repository
                .find_scene_by_natural_key(&project.project_id, &project.branch_id, 1, 1, 1)
                .await
                .unwrap()
                .is_none()
        );
        assert!(
            svc.repository
                .find_scene_commit_receipt("invalid-fact")
                .await
                .unwrap()
                .is_none()
        );
    }
}

async fn assert_rejected_fact_write(atomic: bool, legacy_space: bool) {
    use spindle_core::models::CommitSceneChangesInput;

    let (tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "c1-discriminating-write").await;
    let (stored, incoming) = if legacy_space {
        (
            vec![serde_json::json!({"predicate":" motto ", "value_text":"First"})],
            vec![serde_json::json!({"predicate":" motto ", "value_text":"Second"})],
        )
    } else {
        (
            vec![
                serde_json::json!({"predicate":"cargo_mass", "value_kind":"number", "value_number":3, "value_unit":"kg"}),
                serde_json::json!({"predicate":"lock_engaged", "value_kind":"json", "value_json":true}),
            ],
            vec![
                serde_json::json!({"predicate":"cargo_mass", "value_kind":"number", "value_number":3, "value_unit":"g"}),
                serde_json::json!({"predicate":"lock_engaged", "value_kind":"string", "value_text":"true"}),
            ],
        )
    };
    let expected_conflicts = stored.len();
    for mut entry in stored {
        entry["subject_table"] = serde_json::json!("project");
        register_fixture_fact(&svc, &project.project_id, entry).await;
    }
    let facts: Vec<CommitSceneCanonicalFactEntry> = incoming
        .into_iter()
        .map(|mut value| {
            value["subject_table"] = serde_json::json!("project");
            serde_json::from_value(value).unwrap()
        })
        .collect();
    let (gate, second_scene) = if atomic {
        let mut commit = base_commit(&project.project_id, "The locker stood open.");
        commit.idempotency_key = Some("review-c1-key".into());
        commit.continuity.canonical_facts = facts;
        let result = svc.commit_scene(commit).await.unwrap();
        (
            result
                .issues
                .iter()
                .filter(|issue| issue.check_type == "canonical_fact_consistency")
                .count(),
            None,
        )
    } else {
        let saved = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: "The locker stood open.".into(),
                summary: "The locker stood open.".into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let result = svc
            .commit_scene_changes(CommitSceneChangesInput {
                project_id: project.project_id.clone(),
                scene_id: saved.scene_id.clone(),
                character_states: Vec::new(),
                canonical_facts: facts.into_iter().map(Into::into).collect(),
                relationship_updates: Vec::new(),
                accept_world_rule_risks: false,
                accept_continuity_risks: false,
                continuity_gate: None,
            })
            .await;
        let gate = match result {
            Err(err) => {
                let description = err.to_string();
                assert!(description.contains("canonical fact"), "{description}");
                ["motto", "cargo_mass", "lock_engaged"]
                    .into_iter()
                    .filter(|predicate| description.contains(predicate))
                    .count()
            }
            Ok(result) => result.blocking_continuity_findings.len(),
        };
        (gate, Some(saved.scene_id))
    };
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let fact_rows = repo
        .list_active_canonical_facts_by_project(&project.project_id)
        .await
        .unwrap();
    let saved_scene = repo
        .find_scene_by_natural_key(&project.project_id, &project.branch_id, 1, 1, 1)
        .await
        .unwrap()
        .map(|scene| scene.id);
    let saved_receipt = repo
        .find_scene_commit_receipt("review-c1-key")
        .await
        .unwrap()
        .is_some();
    let stored_facts: Vec<_> = fact_rows
        .iter()
        .map(|row| {
            (
                &row.predicate,
                &row.value_kind,
                &row.value_text,
                row.value_number,
                &row.unit,
                &row.value_json,
            )
        })
        .collect();
    assert_eq!(
        (gate, fact_rows.len(), saved_scene, saved_receipt),
        (expected_conflicts, expected_conflicts, second_scene, false),
        "facts after reopening: {stored_facts:?}"
    );
}

#[tokio::test]
async fn canonical_fact_padding_blocks_atomic_commit() {
    assert_rejected_fact_write(true, true).await;
}

#[tokio::test]
async fn canonical_fact_padding_blocks_changes_only() {
    assert_rejected_fact_write(false, true).await;
}

#[tokio::test]
async fn canonical_fact_typed_conflicts_block_atomic_commit() {
    assert_rejected_fact_write(true, false).await;
}

#[tokio::test]
async fn canonical_fact_typed_conflicts_block_changes_only() {
    assert_rejected_fact_write(false, false).await;
}

#[tokio::test]
async fn canonical_fact_public_candidates_match_an_explicit_owner_id() {
    use crate::format::{
        candidate_from_canonical_fact, candidate_from_commit_entry, detect_fact_contradictions,
    };

    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "explicit-owner-candidates").await;
    let mut first = base_commit(&project.project_id, "The motto was Keep a watch.");
    first.continuity.canonical_facts = vec![CommitSceneCanonicalFactEntry {
        subject_table: Some("project".into()),
        subject_id: Some(project.project_id.clone()),
        predicate: Some("motto".into()),
        value_text: Some("Keep a watch.".into()),
        ..Default::default()
    }];
    let first = svc.commit_scene(first).await.unwrap();
    assert_eq!(first.applied.canonical_fact_ids.len(), 1);
    let stored = svc
        .repository
        .get_canonical_fact(&first.applied.canonical_fact_ids[0])
        .await
        .unwrap();
    let incoming = CommitSceneCanonicalFactEntry {
        subject_table: Some("project".into()),
        subject_id: Some(project.project_id),
        predicate: Some("motto".into()),
        value_text: Some("Travel alone.".into()),
        ..Default::default()
    }
    .into();

    let original = candidate_from_canonical_fact(&stored);
    let proposed = candidate_from_commit_entry(&incoming, "proposed".into()).unwrap();
    assert_eq!(original.key, proposed.key);
    let conflicts = detect_fact_contradictions(&[original, proposed]);
    assert_eq!(conflicts.len(), 1);
    assert_eq!(conflicts[0].values, ["Keep a watch.", "Travel alone."]);
}

async fn register_fixture_fact(
    svc: &SqliteSpindleService,
    project_id: &str,
    mut entry: serde_json::Value,
) -> String {
    entry["project_id"] = serde_json::json!(project_id);
    entry["book_number"] = serde_json::json!(1);
    entry["chapter_number"] = serde_json::json!(1);
    let input = serde_json::from_value(entry).unwrap();
    svc.register_canonical_fact(input)
        .await
        .unwrap()
        .canonical_fact_id
}

#[tokio::test]
async fn canonical_fact_padded_evolving_key_selects_the_nearest_branch() {
    use spindle_core::models::CommitSceneChangesInput;

    let (tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "legacy-evolving-branch").await;
    let parent_id = register_fixture_fact(
        &svc,
        &project.project_id,
        serde_json::json!({
            "subject_table": "project", "predicate": "stock",
            "scope": "evolving", "value_text": "3"
        }),
    )
    .await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            name: "child".into(),
            branch_type: "alternate".into(),
            description: None,
            parent_branch_id: Some(project.branch_id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();

    let padded_table = "\u{2003}project\t";
    let padded_id = format!(" {}\u{2003}", project.project_id);
    let padded_predicate = "\nstock\u{2003}";
    let child_id = register_fixture_fact(
        &svc,
        &project.project_id,
        serde_json::json!({
            "subject_table": padded_table, "subject_id": padded_id, "predicate": padded_predicate,
            "scope": "evolving", "value_text": "2"
        }),
    )
    .await;
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "The last cells were spent.".into(),
            summary: "No cells left.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let incoming = CommitSceneCanonicalFactEntry {
        key: Some("stock".into()),
        value: Some("0".into()),
        scope: Some(spindle_core::models::CanonicalFactScope::Evolving),
        ..Default::default()
    };
    let result = svc
        .commit_scene_changes(CommitSceneChangesInput {
            project_id: project.project_id.clone(),
            scene_id: scene.scene_id,
            character_states: vec![],
            canonical_facts: vec![incoming.into()],
            relationship_updates: vec![],
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: None,
        })
        .await
        .unwrap();
    let new_id = result.canonical_facts[0]
        .canonical_fact_id
        .as_deref()
        .unwrap();
    assert_eq!(
        result.canonical_facts[0].superseded_fact_id.as_deref(),
        Some(child_id.as_str())
    );

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let child_active = repo
        .list_active_canonical_facts_by_project_and_branch(&project.project_id, &child.branch_id)
        .await
        .unwrap();
    assert_eq!(
        child_active
            .iter()
            .map(|fact| fact.id.as_str())
            .collect::<Vec<_>>(),
        [new_id]
    );
    let parent_active = repo
        .list_active_canonical_facts_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap();
    assert_eq!(
        parent_active
            .iter()
            .map(|fact| fact.id.as_str())
            .collect::<Vec<_>>(),
        [parent_id.as_str()]
    );
    let old = repo.get_canonical_fact(&child_id).await.unwrap();
    assert_eq!(
        (
            old.subject_table.as_str(),
            old.subject_id.as_deref(),
            old.predicate.as_str()
        ),
        (padded_table, Some(padded_id.as_str()), padded_predicate)
    );
    assert_eq!(old.superseded_by, None);
    assert_eq!(child_active[0].supersedes_fact_id, None);
    for (scene_order, id) in [(0, child_id.as_str()), (1, new_id)] {
        let effective = repo
            .effective_facts_at(
                &project.project_id,
                &child.branch_id,
                &spindle_core::models::StoryPlacement {
                    book_number: 1,
                    chapter_number: 1,
                    scene_order: Some(scene_order),
                    note: None,
                },
            )
            .await
            .unwrap();
        assert_eq!(
            effective
                .iter()
                .map(|fact| fact.id.as_str())
                .collect::<Vec<_>>(),
            [id]
        );
    }
}

#[tokio::test]
async fn canonical_fact_equivalent_typed_and_legacy_payloads_are_accepted() {
    let (tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "equivalent-typed-facts").await;
    for entry in [
        serde_json::json!({"subject_table":"project", "predicate":"mass", "value_kind":"number", "value_number":3, "value_unit":"kg", "value_text":"old display"}),
        serde_json::json!({"subject_table":"project", "predicate":"enabled", "value_kind":"json", "value_json":true}),
        serde_json::json!({"subject_table":"project", "predicate":"counter", "value_kind":"number", "value_text":"4"}),
        serde_json::json!({"subject_table":"project", "predicate":"motto", "value_kind":"text", "value_text":"Keep watch"}),
    ] {
        register_fixture_fact(&svc, &project.project_id, entry).await;
    }
    let mut commit = base_commit(&project.project_id, "They carried the same kit.");
    commit.idempotency_key = Some("same-typed-facts".into());
    commit.continuity.canonical_facts = serde_json::from_value(serde_json::json!([
        {"predicate":"mass", "value_kind":"number", "value_number":3, "value_unit":"kg", "value_text":"new display"},
        {"predicate":"enabled", "value_kind":"json", "value_json":true},
        {"predicate":"counter", "value_kind":"number", "value_number":4},
        {"key":"motto", "value":"Keep watch"}
    ])).unwrap();
    let output = svc.commit_scene(commit).await.unwrap();
    assert_eq!(output.blocking_count, 0, "{:?}", output.issues);
    assert_eq!(output.applied.canonical_fact_ids.len(), 4);
    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    assert!(
        repo.find_scene_commit_receipt("same-typed-facts")
            .await
            .unwrap()
            .is_some()
    );
    let persisted = repo
        .get_canonical_fact(&output.applied.canonical_fact_ids[0])
        .await
        .unwrap();
    assert_eq!(persisted.value_number, Some(3.0));
    assert_eq!(persisted.unit.as_deref(), Some("kg"));
    assert_eq!(persisted.value_text, None);
}

async fn assert_comparison_write(
    atomic: bool,
    stored: serde_json::Value,
    proposed: serde_json::Value,
    blocked: bool,
) {
    use spindle_core::models::CommitSceneChangesInput;

    let (tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "compare-durable-facts").await;
    let original_id = register_fixture_fact(&svc, &project.project_id, stored.clone()).await;
    let fact: CommitSceneCanonicalFactEntry = serde_json::from_value(proposed.clone()).unwrap();
    let prose = "They walked across the harbor.";
    let receipt_key = "compare-durable-facts";
    let (actual_blockers, new_id) = if atomic {
        let mut commit = base_commit(&project.project_id, prose);
        commit.idempotency_key = Some(receipt_key.into());
        commit.continuity.canonical_facts = vec![fact];
        let output = svc.commit_scene(commit).await.unwrap();
        assert_eq!(
            output.blocking_count,
            usize::from(blocked),
            "{:?}",
            output.issues
        );
        if blocked {
            assert_eq!(output.issues[0].check_type, "canonical_fact_consistency");
        }
        (
            output.blocking_count,
            output.applied.canonical_fact_ids.into_iter().next(),
        )
    } else {
        let scene = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: prose.into(),
                summary: prose.into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let result = svc
            .commit_scene_changes(CommitSceneChangesInput {
                project_id: project.project_id.clone(),
                scene_id: scene.scene_id,
                canonical_facts: vec![fact.into()],
                character_states: vec![],
                relationship_updates: vec![],
                accept_world_rule_risks: false,
                accept_continuity_risks: false,
                continuity_gate: None,
            })
            .await;
        match result {
            Ok(output) => (
                output.blocking_continuity_findings.len(),
                output
                    .canonical_facts
                    .into_iter()
                    .next()
                    .unwrap()
                    .canonical_fact_id,
            ),
            Err(error) => {
                let message = error.to_string();
                assert!(message.contains("canonical fact"), "{message}");
                assert!(
                    message.contains(proposed["predicate"].as_str().unwrap()),
                    "{message}"
                );
                (1, None)
            }
        }
    };

    drop(svc);
    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = Repository::new(pool, tmp.path().join("data"));
    let rows = repo
        .list_active_canonical_facts_by_project(&project.project_id)
        .await
        .unwrap();
    let receipt = repo.find_scene_commit_receipt(receipt_key).await.unwrap();
    let scene = repo
        .find_scene_by_natural_key(&project.project_id, &project.branch_id, 1, 1, 1)
        .await
        .unwrap();
    assert_eq!(
        (
            actual_blockers,
            rows.len(),
            receipt.is_some(),
            scene.as_ref().map(|scene| scene.full_text.as_str())
        ),
        (
            usize::from(blocked),
            if blocked { 1 } else { 2 },
            atomic && !blocked,
            (!atomic || !blocked).then_some(prose)
        ),
    );
    let original = rows.iter().find(|fact| fact.id == original_id).unwrap();
    assert_eq!(
        original.subject_id.as_deref(),
        stored["subject_id"].as_str()
    );
    assert_eq!(original.predicate, stored["predicate"].as_str().unwrap());
    assert_eq!(original.value_number, stored["value_number"].as_f64());
    assert_eq!(original.unit.as_deref(), stored["value_unit"].as_str());
    if let Some(new_id) = new_id {
        assert!(!blocked);
        let new = rows.iter().find(|fact| fact.id == new_id).unwrap();
        assert_eq!(new.value_number, proposed["value_number"].as_f64());
        assert_eq!(new.unit.as_deref(), proposed["value_unit"].as_str());
    } else {
        assert!(
            blocked,
            "the accepted operation must return a durable fact ID"
        );
    }
}

async fn assert_tuple_boundaries(atomic: bool) {
    let stored = serde_json::json!({
        "subject_table":"project", "subject_id":" project:series ", "predicate":"tag",
        "value_text":"foreign subject"
    });
    assert_comparison_write(
        atomic,
        stored.clone(),
        serde_json::json!({
            "predicate":"series:tag", "value_text":"own project"
        }),
        false,
    )
    .await;
    assert_comparison_write(
        atomic,
        stored,
        serde_json::json!({
            "subject_table":"project", "subject_id":"project:series", "predicate":"tag",
            "value_text":"conflicting foreign subject"
        }),
        true,
    )
    .await;
}

#[tokio::test]
async fn canonical_fact_atomic_commit_preserves_tuple_boundaries() {
    assert_tuple_boundaries(true).await;
}

#[tokio::test]
async fn canonical_fact_changes_only_preserves_tuple_boundaries() {
    assert_tuple_boundaries(false).await;
}

async fn assert_legacy_numeric_unit(atomic: bool) {
    let stored = serde_json::json!({
        "subject_table":"project", "predicate":"mass", "value_kind":"number",
        "value_text":"3", "value_unit":"kg"
    });
    for (unit, blocked) in [("g", true), ("kg", false)] {
        assert_comparison_write(
            atomic,
            stored.clone(),
            serde_json::json!({
                "predicate":"mass", "value_kind":"number", "value_number":3, "value_unit":unit
            }),
            blocked,
        )
        .await;
    }
}

#[tokio::test]
async fn canonical_fact_atomic_commit_checks_the_known_legacy_unit() {
    assert_legacy_numeric_unit(true).await;
}

#[tokio::test]
async fn canonical_fact_changes_only_checks_the_known_legacy_unit() {
    assert_legacy_numeric_unit(false).await;
}

#[test]
fn canonical_fact_public_subject_key_retains_supplied_spelling() {
    use crate::format::{
        ContradictionCandidate, contradiction_subject_key, detect_fact_contradictions,
    };
    let existing = " project : owner : motto ";
    let generated = contradiction_subject_key(" project ", Some(" owner "), " motto ");
    assert_eq!(generated, existing);
    assert_eq!(
        contradiction_subject_key("project", Some(""), "motto"),
        "project::motto"
    );
    let candidate = |id: &str, key: String, value: &str| ContradictionCandidate {
        id: id.into(),
        key,
        value: value.into(),
        from_index: None,
        until_index: None,
        supersedes: None,
    };
    assert_eq!(
        detect_fact_contradictions(&[
            candidate("stored", existing.into(), "First"),
            candidate("generated", generated, "Second"),
        ])[0]
            .composite_key,
        existing
    );
}

async fn assert_unit_padding(atomic: bool) {
    let padded = "\u{2003}kg\t";
    for (old_unit, proposed_unit, blocked) in [
        (padded, "kg", false),
        ("kg", padded, false),
        (padded, "g", true),
    ] {
        assert_comparison_write(
            atomic,
            serde_json::json!({"subject_table":"project", "predicate":"mass", "value_kind":"number", "value_number":3, "value_unit":old_unit}),
            serde_json::json!({"predicate":"mass", "value_kind":"number", "value_number":3, "value_unit":proposed_unit}),
            blocked,
        ).await;
    }
}

#[tokio::test]
async fn canonical_fact_atomic_commit_trims_unit_for_comparison() {
    assert_unit_padding(true).await;
}

#[tokio::test]
async fn canonical_fact_changes_only_trims_unit_for_comparison() {
    assert_unit_padding(false).await;
}

#[tokio::test]
async fn canonical_fact_public_candidates_preserve_raw_key_fields() {
    use crate::format::{
        candidate_from_canonical_fact, candidate_from_commit_entry, detect_fact_contradictions,
    };

    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "literal-fact-candidates").await;
    let mut entry = serde_json::json!({
        "subject_table": " project ", "subject_id":" owner ", "predicate":" motto ",
        "value_text":"First"
    });
    let id = register_fixture_fact(&svc, &project.project_id, entry.clone()).await;
    let fact = svc.repository.get_canonical_fact(&id).await.unwrap();
    let original = candidate_from_canonical_fact(&fact);
    entry["value_text"] = serde_json::json!("Second");
    let proposed =
        candidate_from_commit_entry(&serde_json::from_value(entry).unwrap(), "pending".into())
            .unwrap();
    assert_eq!(original.key, " project : owner : motto ");
    assert_eq!(proposed.key, original.key);
    assert_eq!(detect_fact_contradictions(&[original, proposed]).len(), 1);
}

#[tokio::test]
async fn concurrent_identical_service_commits_share_one_receipt() {
    let (_tmp, svc) = fresh_service_local().await;
    let p = project(&svc, "Concurrent retries").await;
    let mut input = base_commit(&p.project_id, "The last train passed.");
    input.expected_scene_version = Some(0);
    input.idempotency_key = Some("passage".to_string());
    let gate = tokio::sync::Barrier::new(2);
    let (a, b) = tokio::join!(
        svc.commit_scene_after_lookup(input.clone(), || async {
            gate.wait().await;
        }),
        svc.commit_scene_after_lookup(input.clone(), || async {
            gate.wait().await;
        })
    );
    let a = a.unwrap();
    let b = b.unwrap();
    assert_eq!(a.operation_id, b.operation_id);
    assert_ne!(a.idempotent_replay, b.idempotent_replay);
    let retry = svc.commit_scene(input).await.unwrap();
    assert!(retry.idempotent_replay);
    assert_eq!(a.operation_id, retry.operation_id);
}

mod competing_receipts {
    use super::*;

    fn counts(tmp: &TempDir) -> (usize, usize, usize, usize) {
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        conn.query_row(
            "SELECT (SELECT COUNT(*) FROM scene), (SELECT COUNT(*) FROM scene_version),
             (SELECT COUNT(*) FROM scene_commit_receipt),
             (SELECT COUNT(*) FROM session_activity WHERE kind='scene_committed')",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?)),
        )
        .unwrap()
    }

    async fn keyed() -> (TempDir, SqliteSpindleService, CommitSceneInput, String) {
        let (tmp, svc) = fresh_service_local().await;
        let p = project(&svc, "One receipt").await;
        let mut input = base_commit(&p.project_id, "Last train.");
        input.expected_scene_version = Some(0);
        input.idempotency_key = Some("  train ".into());
        (tmp, svc, input, p.branch_id)
    }

    async fn switch_to_child(svc: &SqliteSpindleService, project_id: &str, main: &str) -> String {
        let branch_id = svc
            .create_branch(CreateBranchInput {
                project_id: project_id.to_owned(),
                name: "Another draft".into(),
                branch_type: "draft".into(),
                parent_branch_id: Some(main.to_owned()),
                description: None,
            })
            .await
            .unwrap()
            .branch_id;
        svc.switch_branch(SwitchBranchInput {
            project_id: project_id.to_owned(),
            branch_id: branch_id.clone(),
        })
        .await
        .unwrap();
        branch_id
    }

    #[tokio::test]
    async fn simultaneous_independent_writers_replay_unversioned_commit_once() {
        let (tmp, svc, mut input, _) = keyed().await;
        input.expected_scene_version = None;
        let other = SqliteSpindleService::new(Repository::with_model_router(
            SqlitePool::open(&tmp.path().join("svc.db")).await.unwrap(),
            tmp.path().join("data"),
            crate::ai::ModelRouter::local_only(),
        ));
        let gate = tokio::sync::Barrier::new(2);
        let (first, other) = tokio::join!(
            svc.commit_scene_after_lookup(input.clone(), || async {
                gate.wait().await;
            }),
            other.commit_scene_after_lookup(input.clone(), || async {
                gate.wait().await;
            })
        );
        let (first, other) = (first.unwrap(), other.unwrap());
        assert_eq!(first.operation_id, other.operation_id);
        assert_ne!(first.idempotent_replay, other.idempotent_replay);
        assert_eq!(counts(&tmp), (1, 0, 1, 1));
        let mut preview = input.clone();
        preview.dry_run = true;
        let preview = svc.commit_scene(preview).await.unwrap();
        assert!(preview.dry_run && !preview.idempotent_replay);
        assert_eq!(counts(&tmp), (1, 0, 1, 1));
    }

    #[tokio::test]
    async fn commit_scene_rechecks_preparation_without_losing_an_independent_winners_receipt() {
        use crate::sqlite::service::scene_commit::AFTER_SCENE_PREFLIGHT;
        use tokio::sync::Notify;

        let (tmp, svc, mut input, _) = keyed().await;
        let other = SqliteSpindleService::new(Repository::with_model_router(
            SqlitePool::open(&tmp.path().join("svc.db")).await.unwrap(),
            tmp.path().join("data"),
            crate::ai::ModelRouter::local_only(),
        ));
        let place = location(&svc, &input.project_id).await;
        let packet = svc
            .prepare_scene(PrepareSceneInput {
                project_id: input.project_id.clone(),
                location_id: Some(place.clone()),
                book_number: Some(1),
                chapter_number: Some(1),
                scene_order: Some(1),
                ..Default::default()
            })
            .await
            .unwrap();
        input.expected_scene_version = None;
        input.context_revision_token = Some(packet.context_revision_token);
        input.dependency_tokens = Some(packet.dependency_tokens);
        input.location_id = Some(place);
        let gate = std::sync::Arc::new((Notify::new(), Notify::new()));
        let delayed = AFTER_SCENE_PREFLIGHT.scope(gate.clone(), svc.commit_scene(input.clone()));
        let first = async {
            gate.0.notified().await;
            let saved = other.commit_scene(input).await.unwrap();
            gate.1.notify_one();
            saved
        };
        let (delayed, first) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::join!(delayed, first)
        })
        .await
        .expect("an independent connection can win before publication");
        let delayed = delayed.unwrap();
        assert!(!first.idempotent_replay);
        assert!(delayed.idempotent_replay);
        assert_eq!(first.operation_id, delayed.operation_id);
        assert_eq!(counts(&tmp), (1, 0, 1, 1));
    }

    #[tokio::test]
    async fn stale_preflight_recovers_a_winner_committed_after_lookup() {
        let (tmp, svc, input, _) = keyed().await;
        let mut winner = None;
        let retry = svc
            .commit_scene_after_lookup(input.clone(), || async {
                winner = Some(svc.commit_scene(input.clone()).await.unwrap());
            })
            .await
            .unwrap();
        let winner = winner.unwrap();
        assert!(retry.idempotent_replay);
        assert!(!winner.idempotent_replay);
        assert_eq!(retry.operation_id, winner.operation_id);
        assert_eq!(counts(&tmp), (1, 0, 1, 1));
    }

    #[tokio::test]
    async fn missed_receipt_never_redirects_an_implicit_retry_after_a_branch_switch() {
        let (tmp, svc, input, main) = keyed().await;
        let mut winner = None;
        let mut child = None;
        let receipt = svc
            .commit_scene_after_lookup(input.clone(), || async {
                winner = Some(svc.commit_scene(input.clone()).await.unwrap());
                child = Some(switch_to_child(&svc, &input.project_id, &main).await);
            })
            .await
            .unwrap();
        assert_eq!(receipt.operation_id, winner.unwrap().operation_id);
        assert_eq!(receipt.branch_id, main);
        assert!(receipt.idempotent_replay);
        let retry = svc.commit_scene(input.clone()).await.unwrap();
        assert_eq!(retry.operation_id, receipt.operation_id);
        assert!(retry.idempotent_replay);
        let mut explicit = input;
        explicit.branch_id = child;
        let error = svc.commit_scene(explicit).await.unwrap_err();
        assert!(
            error.to_string().contains("different commit payload"),
            "{error:#}"
        );
        assert_eq!(counts(&tmp), (1, 0, 1, 1));
    }

    #[tokio::test]
    async fn mismatched_payload_or_project_is_a_conflict_even_when_the_scene_becomes_stale() {
        for foreign in [false, true] {
            let (tmp, svc, input, _) = keyed().await;
            let mut other = input.clone();
            if foreign {
                other.project_id = project(&svc, "Other book").await.project_id;
            } else {
                other.full_text.push_str(" Changed.");
            }
            let error = svc
                .commit_scene_after_lookup(other, || async {
                    svc.commit_scene(input).await.unwrap();
                })
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("different commit payload"),
                "{error:#}"
            );
            assert_eq!(counts(&tmp), (1, 0, 1, 1));
        }
    }

    #[tokio::test]
    async fn replay_rejects_a_receipt_that_disagrees_with_its_stored_identity() {
        let (tmp, svc, input, _) = keyed().await;
        svc.commit_scene(input.clone()).await.unwrap();
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        for field in ["project_id", "branch_id", "scene_id", "operation_id"] {
            let old: String = conn
                .query_row(
                    &format!("SELECT {field} FROM scene_commit_receipt"),
                    [],
                    |r| r.get(0),
                )
                .unwrap();
            let statement = format!("UPDATE scene_commit_receipt SET {field}=?1");
            conn.execute(&statement, ["another"]).unwrap();
            let result = svc.commit_scene(input.clone()).await;
            assert!(result.is_err(), "accepted inconsistent {field}: {result:?}");
            conn.execute(&statement, [old]).unwrap();
            assert!(
                svc.commit_scene(input.clone())
                    .await
                    .unwrap()
                    .idempotent_replay
            );
        }
        assert_eq!(counts(&tmp), (1, 0, 1, 1));
    }

    #[tokio::test]
    async fn file_commit_uses_the_bytes_resolved_for_the_initial_lookup() {
        let (tmp, svc) = fresh_workspace_service().await;
        let p = project(&svc, "File draft").await;
        let path = tmp.path().join("book/ch1.md");
        let before = "The first draft.";
        std::fs::write(&path, before).unwrap();
        let mut input = base_commit(&p.project_id, "");
        input.prose_path = Some("ch1.md".into());
        input.idempotency_key = Some("revision".into());
        let saved = svc
            .commit_scene_after_lookup(input.clone(), || async {
                std::fs::write(&path, "The next draft.").unwrap();
            })
            .await
            .unwrap();
        let scene = svc.repository.get_scene(&saved.scene_id).await.unwrap();
        assert_eq!(scene.full_text, before);
        assert!(
            svc.commit_scene_replay(&input)
                .await
                .unwrap_err()
                .to_string()
                .contains("different commit payload")
        );
        std::fs::write(&path, before).unwrap();
        let replay = svc.commit_scene_replay(&input).await.unwrap().unwrap();
        assert_eq!(saved.operation_id, replay.operation_id);
        assert!(replay.idempotent_replay);
    }
}

#[tokio::test]
async fn canonical_fact_audit_keeps_ambiguous_legacy_amount_and_unit_pairs_distinct() {
    assert_legacy_fact_audit_distinguishes(
        [("3 kg", Some("g")), ("3", Some("kg g"))],
        [r#""3 kg" "g""#, r#""3" "kg g""#],
    )
    .await;
}

#[tokio::test]
async fn canonical_fact_audit_distinguishes_an_embedded_unit_from_an_optional_unit() {
    assert_legacy_fact_audit_distinguishes(
        [("3 kg", Some("g")), (r#""3 kg" "g""#, None)],
        [r#""3 kg" "g""#, r#""\"3 kg\" \"g\"""#],
    )
    .await;
}

async fn assert_legacy_fact_audit_distinguishes(
    facts: [(&str, Option<&str>); 2],
    rendered_values: [&str; 2],
) {
    use spindle_core::models::{CheckConsistencyInput, ConsistencyScopeInput};
    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "Legacy amount boundaries").await;
    let mut expected = Vec::new();
    for (amount, unit) in facts {
        expected.push(
            register_fixture_fact(
                &svc,
                &project.project_id,
                serde_json::json!({
                    "subject_table":"project","predicate":"mass","value_kind":"number",
                    "value_text":amount,"value_unit":unit
                }),
            )
            .await,
        );
    }
    expected.sort();
    let report = svc
        .check_consistency(CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: project.project_id,
            scope: ConsistencyScopeInput::full(),
            checks: vec!["canonical_fact_consistency".to_string()],
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    let issues = report
        .issues
        .iter()
        .filter(|i| i.check_type == "canonical_fact_consistency")
        .collect::<Vec<_>>();
    assert_eq!(issues.len(), 1);
    let issue = issues[0];
    assert_eq!(issue.severity, "error");
    assert_eq!(issue.entity_ids, expected);
    assert!(issue.message.contains(" vs "), "{}", issue.message);
    for value in rendered_values {
        assert!(issue.message.contains(value), "{}", issue.message);
    }
}

#[tokio::test]
async fn commit_scene_pacing_updates_with_summary_once_and_only_on_commit() {
    use spindle_core::models::{CreateCharacterArcInput, SetArcPacingConstraintsInput};
    use std::collections::BTreeMap;

    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "atomic-arc-evidence").await;
    let character_id = character(&svc, &project.project_id, "Mara").await;
    let arc = svc
        .create_character_arc(CreateCharacterArcInput {
            project_id: project.project_id.clone(),
            character_id,
            arc_type: "growth".into(),
            starting_state: "Withdrawn".into(),
            ending_state: "Committed".into(),
            milestones: Vec::new(),
            thematic_purpose: "Responsibility".into(),
            connected_theme_ids: Vec::new(),
        })
        .await
        .unwrap();
    svc.set_arc_pacing_constraints(SetArcPacingConstraintsInput {
        project_id: project.project_id.clone(),
        character_arc_id: arc.character_arc_id.clone(),
        per_book_budget: BTreeMap::from([("1".into(), 0.25)]),
        max_progress_per_chapter: Some(0.125),
        milestone_spacing: None,
        sprint_allowance: None,
        regression_budget: None,
    })
    .await
    .unwrap();
    let mut input = base_commit(&project.project_id, "Mara answered before the council.");
    input.chapter_summary = Some(CommitSceneChapterSummary {
        summary: "Mara took responsibility.".into(),
        arc_advances: vec![arc.character_arc_id],
        ..Default::default()
    });
    input.idempotency_key = Some("chapter-1-arc-evidence".into());
    input.dry_run = true;
    assert!(svc.commit_scene(input.clone()).await.unwrap().dry_run);
    let preview = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(preview.current_progress, 0.0);

    input.dry_run = false;
    assert!(
        svc.commit_scene(input.clone())
            .await
            .unwrap()
            .chapter_summary_saved
    );
    assert!(svc.commit_scene(input).await.unwrap().idempotent_replay);
    let committed = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(committed.current_progress, 0.125);
    assert_eq!(committed.budget_remaining, 0.125);
}

#[tokio::test]
async fn commit_scene_rechecks_preparation_token_after_preflight() {
    race_prepared_save(true, false).await;
}

#[tokio::test]
async fn commit_scene_rechecks_preparation_dependencies_after_preflight() {
    race_prepared_save(false, true).await;
}

async fn race_prepared_save(composite: bool, individual: bool) {
    use crate::sqlite::service::scene_commit::AFTER_SCENE_PREFLIGHT;
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;

    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "Between preflight and commit").await;
    let location_id = location(&svc, &project.project_id).await;
    let save = |text: &str| SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: text.to_owned(),
        summary: "An argument by the canal.".into(),
        content_rating: ContentRating::General,
        location_id: Some(location_id.clone()),
        ..Default::default()
    };
    let saved = svc
        .save_scene_draft(save("He left the key in the lock."))
        .await
        .unwrap();
    let prepare = || {
        svc.prepare_scene(PrepareSceneInput {
            project_id: project.project_id.clone(),
            scene_id: Some(saved.scene_id.clone()),
            location_id: Some(location_id.clone()),
            intent: Some(PrepareSceneIntent::Revise),
            ..Default::default()
        })
    };
    let prepared = prepare().await.unwrap();
    let mut attempt = base_commit(&project.project_id, "At dawn he came back for the key.");
    attempt.scene_id = Some(saved.scene_id.clone());
    attempt.location_id = Some(location_id.clone());
    attempt.idempotency_key = Some("revision:lockhouse".into());
    if composite {
        attempt.context_revision_token = Some(prepared.context_revision_token);
    }
    if individual {
        attempt.dependency_tokens = Some(prepared.dependency_tokens);
    }
    let gate = Arc::new((Notify::new(), Notify::new()));
    let request = AFTER_SCENE_PREFLIGHT.scope(gate.clone(), svc.commit_scene(attempt.clone()));
    let author_text = "She took the key and turned the lock herself.";
    let author = async {
        gate.0.notified().await;
        let edited = svc.save_scene_draft(save(author_text)).await.unwrap();
        gate.1.notify_one();
        edited
    };
    let (reply, edited) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(request, author)
    })
    .await
    .expect("preflight should not hold the database writer");
    assert_eq!(edited.scene_id, saved.scene_id);
    let after = svc.repository.get_scene(&saved.scene_id).await.unwrap();
    assert_eq!(
        after.full_text, author_text,
        "an edit committed during preflight was lost"
    );
    let error = reply.unwrap_err();
    assert!(error.to_string().contains("stale"), "{error:#}");
    assert!(svc.commit_scene_replay(&attempt).await.unwrap().is_none());

    // A fresh request can use the same unconsumed key, then replay exactly once.
    let current = prepare().await.unwrap();
    attempt.context_revision_token = Some(current.context_revision_token);
    attempt.dependency_tokens = Some(current.dependency_tokens);
    let accepted = svc.commit_scene(attempt.clone()).await.unwrap();
    assert_eq!(accepted.blocking_count, 0);
    assert!(!accepted.idempotent_replay);
    let replay = svc.commit_scene(attempt).await.unwrap();
    assert!(replay.idempotent_replay);
    assert_eq!(accepted.operation_id, replay.operation_id);
}

#[tokio::test]
async fn t42_commit_scene_does_not_carry_forward_invalid_historical_intensity() {
    use spindle_core::models::AnnotateSceneBeatsInput;

    let (_tmp, svc) = fresh_service_local().await;
    let project = project(&svc, "Historical intensity receipt").await;
    let mut commit = base_commit(&project.project_id, "Mara locks the door.");
    let scene_id = svc.commit_scene(commit.clone()).await.unwrap().scene_id;
    svc.annotate_scene_beats(AnnotateSceneBeatsInput {
        project_id: project.project_id.clone(),
        scene_id: scene_id.clone(),
        beats: vec![],
        motif_ids: vec![],
        theme_ids: vec![],
        conflict_ids: vec![],
        intensity: Some(0.7),
    })
    .await
    .unwrap();

    let stored_scene_id = scene_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE scene_beat_annotation SET intensity = 2.0 WHERE scene_id = ?1",
                [stored_scene_id],
            )
        })
        .await
        .unwrap();

    commit.scene_id = Some(scene_id.clone());
    commit.beat_annotations = vec![SceneBeatAnnotationInput {
        beat_type: "decision".into(),
        summary: "Mara chooses to bar the door.".into(),
    }];
    svc.commit_scene(commit).await.unwrap();
    let annotation = svc
        .repository()
        .get_scene_beat_annotation(&project.branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(annotation.beats.len(), 1);
    assert_eq!(annotation.intensity, None);
}
