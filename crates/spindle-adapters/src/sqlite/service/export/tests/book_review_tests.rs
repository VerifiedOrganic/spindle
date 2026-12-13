use super::*;
use serde_json::Value;
use spindle_core::book_review::PrepareBookReviewInput;
use spindle_core::models::{
    AnnotateSceneBeatsInput, CreateBranchInput, SaveSummaryInput, SwitchBranchInput,
};

fn input(project: &CreateProjectOutput) -> PrepareBookReviewInput {
    PrepareBookReviewInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        branch_id: None,
        page_size: Some(24),
        continuation: None,
    }
}

fn item<'a>(output: &'a Value, kind: &str, chapter: i32, scene: Option<i32>) -> &'a Value {
    output["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["kind"] == kind
                && entry["chapter_number"] == chapter
                && entry["scene_order"].as_i64() == scene.map(i64::from)
        })
        .unwrap_or_else(|| panic!("missing {kind} at {chapter}.{scene:?}: {output}"))
}

#[tokio::test]
async fn book_review_distinguishes_structural_gaps_and_branch_positions() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Branch review").await;
    let id = &project.project_id;
    publication_plan(&svc, id, 1, 1, &[1, 2, 3, 4, 5]).await;
    publication_plan(&svc, id, 1, 2, &[1]).await;
    publication_draft(&svc, id, 1, 1, 5, PUBLICATION_SECOND_PROSE).await;
    publication_draft(&svc, id, 1, 1, 3, PUBLICATION_PROSE).await;
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
    publication_draft(&svc, id, 1, 1, 4, PUBLICATION_PROSE).await;
    let project_id = id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE scene SET full_text = '  ' WHERE project_id = ?1 AND chapter_number = 1 AND scene_order = 3",
                [&project_id],
            )?;
            conn.execute(
                "UPDATE scene SET full_text = 'placeholder' WHERE project_id = ?1 AND chapter_number = 1 AND scene_order = 4",
                [&project_id],
            )
        })
        .await
        .unwrap();
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "review-child".into(),
            branch_type: "alternative".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_SECOND_PROSE).await;

    let main = serde_json::to_value(
        svc.prepare_book_review(PrepareBookReviewInput {
            branch_id: Some(project.branch_id.clone()),
            ..input(&project)
        })
        .await
        .unwrap(),
    )
    .unwrap();
    let active =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(main["branch_id"], project.branch_id);
    assert_eq!(active["branch_id"], child.branch_id);
    assert_ne!(main["source_snapshot_hash"], active["source_snapshot_hash"]);
    let main_scene = item(&main, "scene", 1, Some(1));
    let child_scene = item(&active, "scene", 1, Some(1));
    assert_ne!(main_scene["scene_id"], child_scene["scene_id"]);
    assert_ne!(main_scene["text_sha256"], child_scene["text_sha256"]);
    assert_eq!(item(&main, "scene", 1, Some(2))["state"], "missing");
    assert_eq!(item(&main, "scene", 1, Some(3))["state"], "empty");
    assert_eq!(item(&main, "scene", 1, Some(4))["state"], "unreadable");
    assert_eq!(item(&main, "chapter", 2, None)["state"], "no_prose");
    assert_eq!(
        item(&main, "chapter", 1, None)["reading_state"],
        "unreviewed"
    );
    assert_eq!(main["coverage"]["readable_scenes"], 2);
    assert_eq!(main["coverage"]["missing_slots"], 2);
    assert_eq!(main["coverage"]["empty_scenes"], 1);
    assert_eq!(main["coverage"]["unreadable_scenes"], 1);
    let ordered: Vec<_> = main["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "scene" && e["chapter_number"] == 1)
        .map(|e| e["scene_order"].as_i64().unwrap())
        .collect();
    assert_eq!(ordered, [1, 2, 3, 4, 5]);
    assert_eq!(item(&active, "scene", 1, Some(5))["state"], "missing");

    let other = publication_project(&svc, "Wrong branch").await;
    assert!(
        svc.prepare_book_review(PrepareBookReviewInput {
            branch_id: Some(other.branch_id),
            ..input(&project)
        })
        .await
        .is_err()
    );
}

#[tokio::test]
async fn book_review_intensity_ignores_old_annotation_on_in_place_rewrite() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Harbor book review").await;
    let project_id = &project.project_id;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project_id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "Quiet draft".into(),
            branch_type: "alternative".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child.branch_id,
    })
    .await
    .unwrap();
    let mut original = None;
    for (chapter, intensity) in [(1, 0.88), (2, 0.31)] {
        publication_plan(&svc, project_id, 1, chapter, &[1]).await;
        let saved = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project_id.clone(),
                book_number: 1,
                chapter_number: chapter,
                scene_order: 1,
                summary: "A search for the ledger.".into(),
                full_text: PUBLICATION_PROSE.into(),
                ..Default::default()
            })
            .await
            .unwrap();
        let annotation = svc
            .annotate_scene_beats(AnnotateSceneBeatsInput {
                project_id: project_id.clone(),
                scene_id: saved.scene_id.clone(),
                beats: vec![],
                motif_ids: vec![],
                theme_ids: vec![],
                conflict_ids: vec![],
                intensity: Some(intensity),
            })
            .await
            .unwrap();
        if chapter == 1 {
            original = Some((saved.scene_id, annotation.scene_annotation_id));
        }
    }
    let (scene_id, annotation_id) = original.unwrap();
    let before =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(item(&before, "pacing_point", 1, None)["intensity"], 0.88);
    assert_eq!(item(&before, "pacing_point", 2, None)["intensity"], 0.31);
    let updated = svc.revise_scene(spindle_core::models::ReviseSceneInput {
        project_id: project_id.clone(),
        scene_id: scene_id.clone(),
        full_text: "A tortoiseshell cat squeezed through the laundry window and perched on the folded towels. The floorboards warmed in the afternoon sun while she watched dust float slowly through the room.".into(),
        summary: "A quiet afternoon.".into(),
        content_rating: spindle_core::models::ContentRating::General,
        tone: None,
    }).await.unwrap();
    assert_eq!(updated.scene_id, scene_id);
    let after =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    let current_scene = item(&after, "scene", 1, Some(1));
    assert_ne!(
        current_scene["text_sha256"],
        item(&before, "scene", 1, Some(1))["text_sha256"]
    );
    assert_eq!(current_scene["state"], "readable");
    assert_eq!(item(&after, "pacing_point", 2, None)["intensity"], 0.31);
    let stale = after["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|r| r["kind"] == "pacing_point" && r["chapter_number"] == 1);
    assert!(
        stale.is_none(),
        "chapter 1 uses annotation {annotation_id} from the earlier draft: {stale:?}"
    );
}

async fn intensity_review_fixture() -> (TempDir, SqliteSpindleService, CreateProjectOutput, String)
{
    let (tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Intensity provenance").await;
    publication_plan(&svc, &project.project_id, 1, 1, &[1]).await;
    publication_draft(&svc, &project.project_id, 1, 1, 1, PUBLICATION_PROSE).await;
    let review =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    let scene_id = item(&review, "scene", 1, Some(1))["scene_id"]
        .as_str()
        .unwrap()
        .to_owned();
    svc.annotate_scene_beats(AnnotateSceneBeatsInput {
        project_id: project.project_id.clone(),
        scene_id: scene_id.clone(),
        beats: vec![],
        motif_ids: vec![],
        theme_ids: vec![],
        conflict_ids: vec![],
        intensity: Some(0.88),
    })
    .await
    .unwrap();
    (tmp, svc, project, scene_id)
}

async fn assert_review_without_intensity(
    svc: &SqliteSpindleService,
    project: &CreateProjectOutput,
) {
    let review =
        serde_json::to_value(svc.prepare_book_review(input(project)).await.unwrap()).unwrap();
    assert_eq!(item(&review, "scene", 1, Some(1))["state"], "readable");
    assert_eq!(review["coverage"]["pacing_points"], 0);
}

#[tokio::test]
async fn book_review_intensity_ignores_motif_only_edit_after_rewrite() {
    use spindle_core::models::CreateMotifInput;

    let (_tmp, svc, project, scene_id) = intensity_review_fixture().await;
    let motif = svc
        .create_motif(CreateMotifInput {
            project_id: project.project_id.clone(),
            name: "Candle".into(),
            description: "A candle is passed between friends.".into(),
            max_uses_per_chapter: None,
            connected_theme_ids: vec![],
        })
        .await
        .unwrap();
    let annotation = AnnotateSceneBeatsInput {
        project_id: project.project_id.clone(),
        scene_id: scene_id.clone(),
        beats: vec![],
        motif_ids: vec![motif.motif_id.clone()],
        theme_ids: vec![],
        conflict_ids: vec![],
        intensity: None,
    };
    svc.annotate_scene_beats(annotation.clone()).await.unwrap();
    let unchanged =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(item(&unchanged, "pacing_point", 1, None)["intensity"], 0.88);

    publication_draft(&svc, &project.project_id, 1, 1, 1, PUBLICATION_SECOND_PROSE).await;
    svc.annotate_scene_beats(annotation.clone()).await.unwrap();
    let stored = svc
        .repository()
        .get_scene_beat_annotation(&project.branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.motif_ids, [motif.motif_id]);
    assert_review_without_intensity(&svc, &project).await;

    let explicit = svc
        .annotate_scene_beats(AnnotateSceneBeatsInput {
            intensity: Some(0.26),
            ..annotation
        })
        .await
        .unwrap();
    let current =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    let measurement = item(&current, "pacing_point", 1, None);
    assert_eq!(measurement["intensity"], 0.26);
    assert_eq!(
        measurement["evidence"][0]["record_id"],
        explicit.scene_annotation_id
    );
    assert_eq!(
        measurement["evidence"][0]["text_sha256"],
        item(&current, "scene", 1, Some(1))["text_sha256"]
    );
}

#[tokio::test]
async fn book_review_intensity_exact_restore_recovers_the_saved_evidence() {
    assert_exact_restore_recovers_intensity(PUBLICATION_PROSE).await;
    assert_exact_restore_recovers_intensity(PUBLICATION_SECOND_PROSE).await;
}

async fn assert_exact_restore_recovers_intensity(live_prose: &str) {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let (_tmp, svc, project, _scene_id) = intensity_review_fixture().await;
    let before =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    let saved = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "Before the edits".into(),
            description: None,
        })
        .await
        .unwrap();
    publication_draft(&svc, &project.project_id, 1, 1, 1, PUBLICATION_SECOND_PROSE).await;
    publication_draft(&svc, &project.project_id, 1, 1, 1, live_prose).await;
    assert_review_without_intensity(&svc, &project).await;

    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.project_id.clone(),
            save_point_id: saved.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let after =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(
        item(&before, "pacing_point", 1, None),
        item(&after, "pacing_point", 1, None)
    );
}

async fn legacy_intensity_fixture(version: u32) -> (TempDir, SqliteSpindleService) {
    let (_warm_tmp, _warm) = fresh_service_local().await;
    let tmp = TempDir::new().unwrap();
    let path = tmp.path().join("legacy.db");
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(version))
            .run(&mut conn)
            .unwrap();
        conn.execute_batch(r#"
            INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at)
                VALUES ('project:legacy', 'Legacy intensity', 'novel', 'fantasy',
                        '{"promise":"The door opens.","style_notes":[],"boundaries":[]}', 1, 1);
            INSERT INTO bible_branch (id, project_id, name, status, created_at)
                VALUES ('bible_branch:legacy', 'project:legacy', 'main', 'active', 1);
            UPDATE project SET active_branch_id = 'bible_branch:legacy' WHERE id = 'project:legacy';
            INSERT INTO book (id, project_id, book_number, created_at)
                VALUES ('book:legacy', 'project:legacy', 1, 1);
            INSERT INTO chapter (id, project_id, book_id, book_number, chapter_number, created_at)
                VALUES ('chapter:legacy', 'project:legacy', 'book:legacy', 1, 1, 1);
            INSERT INTO scene (
                id, project_id, branch_id, book_id, chapter_id, book_number, chapter_number,
                scene_order, full_text, summary, content_rating, created_at, updated_at
            ) VALUES ('scene:legacy', 'project:legacy', 'bible_branch:legacy', 'book:legacy',
                      'chapter:legacy', 1, 1, 1, 'PROSE_FIXTURE', 'Old watch', 'General', 1, 1);
            INSERT INTO scene_beat_annotation (
                id, project_id, branch_id, scene_id, beats, motif_ids, theme_ids,
                conflict_ids, created_at, updated_at, intensity
            ) VALUES ('scene_beat_annotation:legacy', 'project:legacy', 'bible_branch:legacy',
                      'scene:legacy', '[]', '[]', '[]', '[]', 2, 3, 0.88);
        "#.replace("PROSE_FIXTURE", PUBLICATION_PROSE).as_str()).unwrap();
    }
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        SqlitePool::open(&path).await.unwrap(),
        tmp.path().to_path_buf(),
        crate::ai::ModelRouter::local_only(),
    ));
    (tmp, svc)
}

#[tokio::test]
async fn book_review_intensity_upgrade_keeps_v77_rows_out_of_current_evidence() {
    let (_tmp, svc) = legacy_intensity_fixture(77).await;
    let stored = svc
        .repository()
        .get_scene_beat_annotation("bible_branch:legacy", "scene:legacy")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(stored.id, "scene_beat_annotation:legacy");
    assert_eq!(
        stored.intensity,
        Some(0.88),
        "historical intensity survives upgrade"
    );
    let review = svc
        .prepare_book_review(PrepareBookReviewInput {
            project_id: "project:legacy".into(),
            book_number: 1,
            branch_id: None,
            page_size: None,
            continuation: None,
        })
        .await
        .unwrap();
    assert_eq!(review.coverage.readable_scenes, 1);
    assert_eq!(
        review.coverage.pacing_points, 0,
        "upgrade must not guess the prose source"
    );

    let original = svc.repository().get_scene("scene:legacy").await.unwrap();
    svc.annotate_scene_beats(AnnotateSceneBeatsInput {
        project_id: "project:legacy".into(),
        scene_id: original.id.clone(),
        beats: vec![],
        motif_ids: vec![],
        theme_ids: vec![],
        conflict_ids: vec![],
        intensity: Some(0.0),
    })
    .await
    .unwrap();
    let current = svc
        .prepare_book_review(PrepareBookReviewInput {
            project_id: "project:legacy".into(),
            book_number: 1,
            branch_id: None,
            page_size: None,
            continuation: None,
        })
        .await
        .unwrap();
    assert_eq!(current.coverage.pacing_points, 1);
    let measured = svc.repository().get_scene(&original.id).await.unwrap();
    assert_eq!(
        serde_json::to_value(measured).unwrap(),
        serde_json::to_value(original).unwrap()
    );
}

#[tokio::test]
async fn book_review_intensity_v75_snapshot_retry_requires_the_unchanged_scene() {
    use spindle_core::models::CreateSavePointInput;

    let (_tmp, svc) = legacy_intensity_fixture(75).await;
    let request = CreateSavePointInput {
        project_id: "project:legacy".into(),
        name: "Interrupted v75 checkpoint".into(),
        description: None,
    };
    let branch = Some("bible_branch:legacy");
    let saved = svc.create_save_point(request.clone()).await.unwrap();
    let repository = svc.repository();
    let registered = repository
        .get_save_point(&saved.save_point_id)
        .await
        .unwrap();
    let path = repository
        .data_dir()
        .join(registered.snapshot_file_path.unwrap());
    let mut payload: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    payload["dependency_manifest_version"] = 2.into();
    for (table, column) in [
        ("scene", "prose_revision"),
        ("scene_beat_annotation", "intensity_source"),
    ] {
        payload["tables"][table][0]
            .as_object_mut()
            .unwrap()
            .remove(column);
    }
    let original_file = serde_json::to_vec_pretty(&payload).unwrap();
    std::fs::write(&path, &original_file).unwrap();
    let pretend_file_only = || {
        let id = saved.save_point_id.clone();
        repository.pool().write(move |conn| {
            conn.execute("DELETE FROM save_point WHERE id = ?1", [id])?;
            Ok(())
        })
    };
    pretend_file_only().await.unwrap();
    for _ in 0..2 {
        let retried = svc
            .create_save_point_with_id(request.clone(), branch, &saved.save_point_id)
            .await
            .unwrap();
        assert_eq!(retried.save_point_id, saved.save_point_id);
    }
    assert_eq!(std::fs::read(&path).unwrap(), original_file);

    pretend_file_only().await.unwrap();
    repository
        .pool()
        .write(|conn| {
            for text in [PUBLICATION_SECOND_PROSE, PUBLICATION_PROSE] {
                conn.execute(
                    "UPDATE scene SET full_text = ?1 WHERE id = 'scene:legacy'",
                    [text],
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    let retry = svc
        .create_save_point_with_id(request, branch, &saved.save_point_id)
        .await;
    assert!(
        retry.is_err(),
        "the interrupted file belongs to an earlier physical revision"
    );
    assert!(
        repository
            .find_save_point(&saved.save_point_id)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(std::fs::read(&path).unwrap(), original_file);
}

#[tokio::test]
async fn book_review_intensity_old_snapshot_does_not_inherit_live_provenance() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let (_tmp, svc, project, scene_id) = intensity_review_fixture().await;
    let out = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "Before source receipts".into(),
            description: None,
        })
        .await
        .unwrap();
    let saved = svc
        .repository()
        .get_save_point(&out.save_point_id)
        .await
        .unwrap();
    let path = svc
        .repository()
        .data_dir()
        .join(saved.snapshot_file_path.unwrap());
    let mut payload: Value = serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    payload["tables"]["scene_beat_annotation"][0]
        .as_object_mut()
        .unwrap()
        .remove("intensity_source");
    let bytes = serde_json::to_vec_pretty(&payload).unwrap();
    std::fs::write(path, &bytes).unwrap();
    let digest = crate::sqlite::import::sha256_hex(&bytes);
    let save_point_id = out.save_point_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE save_point SET snapshot_sha256 = ?1 WHERE id = ?2",
                (digest, save_point_id),
            )
        })
        .await
        .unwrap();
    svc.restore_save_point(RestoreSavePointInput {
        project_id: project.project_id.clone(),
        save_point_id: out.save_point_id,
    })
    .await
    .unwrap();
    let restored = svc
        .repository()
        .get_scene_beat_annotation(&project.branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        restored.intensity,
        Some(0.88),
        "historical intensity survives restore"
    );
    assert_review_without_intensity(&svc, &project).await;
}

enum SceneSnapshotFormat {
    Current,
    BeforeProseRevision,
    Legacy,
}

enum LiveScene {
    Deleted,
    ChangedBeforeUpgrade,
    ChangedAfterUpgrade,
    Unchanged,
}

#[tokio::test]
async fn restore_prose_revision_current_snapshot_reinserts_unknown() {
    assert_unknown_scene_restore(SceneSnapshotFormat::Current, LiveScene::Deleted).await;
}

#[tokio::test]
async fn restore_prose_revision_older_v2_snapshot_reinserts_unknown() {
    assert_unknown_scene_restore(SceneSnapshotFormat::BeforeProseRevision, LiveScene::Deleted)
        .await;
}

#[tokio::test]
async fn restore_prose_revision_v2_rewinds_a_different_unknown_body() {
    assert_unknown_scene_restore(
        SceneSnapshotFormat::Current,
        LiveScene::ChangedBeforeUpgrade,
    )
    .await;
}

#[tokio::test]
async fn restore_prose_revision_older_v2_rewinds_a_different_unknown_body() {
    assert_unknown_scene_restore(
        SceneSnapshotFormat::BeforeProseRevision,
        LiveScene::ChangedBeforeUpgrade,
    )
    .await;
}

#[tokio::test]
async fn restore_prose_revision_v1_snapshot_reinserts_unknown() {
    assert_unknown_scene_restore(SceneSnapshotFormat::Legacy, LiveScene::Deleted).await;
}

#[tokio::test]
async fn restore_prose_revision_v1_rewinds_a_different_unknown_body() {
    assert_unknown_scene_restore(SceneSnapshotFormat::Legacy, LiveScene::ChangedBeforeUpgrade)
        .await;
}

#[tokio::test]
async fn restore_prose_revision_unknown_snapshot_replaces_known_live_revision() {
    assert_unknown_scene_restore(SceneSnapshotFormat::Current, LiveScene::ChangedAfterUpgrade)
        .await;
}

#[tokio::test]
async fn restore_prose_revision_unknown_scene_stays_unknown_when_unchanged() {
    assert_unknown_scene_restore(SceneSnapshotFormat::Current, LiveScene::Unchanged).await;
}

#[tokio::test]
async fn restore_prose_revision_known_scene_keeps_its_saved_evidence_when_reinserted() {
    use spindle_core::models::{CreateSavePointInput, DeleteSceneInput, RestoreSavePointInput};

    let (_tmp, svc, project, scene_id) = intensity_review_fixture().await;
    let project_id = &project.project_id;
    let repo = svc.repository();
    let original = repo.get_scene(&scene_id).await.unwrap();
    assert!(!original.prose_revision.is_empty());
    let saved = svc
        .create_save_point(CreateSavePointInput {
            project_id: project_id.clone(),
            name: "Measured prose".into(),
            description: None,
        })
        .await
        .unwrap();
    publication_draft(&svc, project_id, 1, 1, 1, PUBLICATION_SECOND_PROSE).await;
    let changed = repo.get_scene(&scene_id).await.unwrap();
    assert!(!changed.prose_revision.is_empty());
    assert_ne!(changed.prose_revision, original.prose_revision);
    assert_review_without_intensity(&svc, &project).await;

    svc.delete_scene(DeleteSceneInput {
        project_id: project_id.clone(),
        scene_id: Some(scene_id.clone()),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
    })
    .await
    .unwrap();
    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project_id.clone(),
            save_point_id: saved.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let scene = repo.get_scene(&scene_id).await.unwrap();
    assert_eq!(scene.full_text, PUBLICATION_PROSE);
    assert_eq!(scene.prose_revision, original.prose_revision);
    let review = svc.prepare_book_review(input(&project)).await.unwrap();
    assert_eq!(review.coverage.pacing_points, 1);
}

#[tokio::test]
async fn restore_prose_revision_v2_rejects_mixed_scene_column_sets() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let (_tmp, svc, project, scene_id) = intensity_review_fixture().await;
    let repo = svc.repository();
    let project_id = &project.project_id;
    publication_plan(&svc, project_id, 1, 2, &[1]).await;
    publication_draft(&svc, project_id, 1, 2, 1, PUBLICATION_PROSE).await;
    let saved = svc
        .create_save_point(CreateSavePointInput {
            project_id: project_id.clone(),
            name: "Two scenes with revisions".into(),
            description: None,
        })
        .await
        .unwrap();
    let (path, mut payload) = read_scene_snapshot(
        &svc,
        project_id,
        &saved.save_point_id,
        SceneSnapshotFormat::Current,
    )
    .await;
    let scenes = payload["tables"]["scene"].as_array_mut().unwrap();
    assert_eq!(scenes.len(), 2);
    assert!(scenes.iter().all(|row| {
        row["prose_revision"]
            .as_str()
            .is_some_and(|s| !s.is_empty())
    }));
    scenes[0].as_object_mut().unwrap().remove("prose_revision");
    replace_scene_snapshot(repo, path, saved.save_point_id.clone(), &payload).await;

    publication_draft(&svc, project_id, 1, 1, 1, PUBLICATION_SECOND_PROSE).await;
    let live = repo.get_scene(&scene_id).await.unwrap();
    let error = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project_id.clone(),
            save_point_id: saved.save_point_id,
        })
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("mixed prose revision column sets"));
    let scene = repo.get_scene(&scene_id).await.unwrap();
    assert_eq!(scene.full_text, PUBLICATION_SECOND_PROSE);
    assert_eq!(scene.prose_revision, live.prose_revision);
    assert_review_without_intensity(&svc, &project).await;
}

async fn assert_unknown_scene_restore(format: SceneSnapshotFormat, live: LiveScene) {
    use spindle_core::models::{CreateSavePointInput, DeleteSceneInput, RestoreSavePointInput};

    let (_tmp, svc) = legacy_intensity_fixture(78).await;
    let (project_id, branch_id, scene_id) =
        ("project:legacy", "bible_branch:legacy", "scene:legacy");
    let repo = svc.repository();
    assert!(
        repo.get_scene(scene_id)
            .await
            .unwrap()
            .prose_revision
            .is_empty()
    );
    let saved = svc
        .create_save_point(CreateSavePointInput {
            project_id: project_id.into(),
            name: "Before the edit to migrated prose".into(),
            description: None,
        })
        .await
        .unwrap();
    if !matches!(format, SceneSnapshotFormat::Current) {
        let (path, mut payload) =
            read_scene_snapshot(&svc, project_id, &saved.save_point_id, format).await;
        payload["tables"]["scene"][0]
            .as_object_mut()
            .unwrap()
            .remove("prose_revision");
        replace_scene_snapshot(repo, path, saved.save_point_id.clone(), &payload).await;
    }
    match live {
        LiveScene::Deleted => {
            svc.delete_scene(DeleteSceneInput {
                project_id: project_id.into(),
                scene_id: Some(scene_id.into()),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
            })
            .await
            .unwrap();
            assert!(repo.get_scene(scene_id).await.is_err());
        }
        LiveScene::ChangedBeforeUpgrade | LiveScene::ChangedAfterUpgrade => {
            let unknown = matches!(live, LiveScene::ChangedBeforeUpgrade);
            repo.pool()
                .write(move |conn| {
                    conn.execute(
                        "UPDATE scene SET full_text = ?1 WHERE id = ?2",
                        (PUBLICATION_SECOND_PROSE, scene_id),
                    )?;
                    if unknown {
                        // Reconstruct live prose edited before revision tracking existed.
                        conn.execute(
                            "UPDATE scene SET prose_revision = '' WHERE id = ?1",
                            [scene_id],
                        )?;
                    }
                    Ok(())
                })
                .await
                .unwrap();
            let scene = repo.get_scene(scene_id).await.unwrap();
            assert_eq!(scene.full_text, PUBLICATION_SECOND_PROSE);
            assert_eq!(scene.prose_revision.is_empty(), unknown);
        }
        LiveScene::Unchanged => {}
    }

    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project_id.into(),
            save_point_id: saved.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let scene = repo.get_scene(scene_id).await.unwrap();
    assert!(
        scene.prose_revision.is_empty(),
        "restored revision was {:?}",
        scene.prose_revision
    );
    assert_eq!(scene.full_text, PUBLICATION_PROSE);
    assert_eq!(
        repo.get_scene_beat_annotation(branch_id, scene_id)
            .await
            .unwrap()
            .unwrap()
            .intensity,
        Some(0.88)
    );
    let review = svc
        .prepare_book_review(PrepareBookReviewInput {
            project_id: project_id.into(),
            book_number: 1,
            branch_id: None,
            page_size: None,
            continuation: None,
        })
        .await
        .unwrap();
    assert_eq!(review.coverage.readable_scenes, 1);
    assert_eq!(review.coverage.pacing_points, 0);
}

async fn read_scene_snapshot(
    svc: &SqliteSpindleService,
    project_id: &str,
    save_point_id: &str,
    format: SceneSnapshotFormat,
) -> (std::path::PathBuf, Value) {
    let repo = svc.repository();
    let saved = repo.get_save_point(save_point_id).await.unwrap();
    let path = repo.data_dir().join(saved.snapshot_file_path.unwrap());
    let payload = if matches!(format, SceneSnapshotFormat::Legacy) {
        let mut export = svc
            .build_project_export_payload(
                project_id,
                "spindle-save-point-v1",
                std::collections::BTreeMap::new(),
            )
            .await
            .unwrap()
            .payload;
        export["save_point_id"] = saved.id.into();
        export
    } else {
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap()
    };
    (path, payload)
}

async fn replace_scene_snapshot(
    repo: &Repository,
    path: std::path::PathBuf,
    save_point_id: String,
    payload: &Value,
) {
    let bytes = serde_json::to_vec_pretty(payload).unwrap();
    std::fs::write(path, &bytes).unwrap();
    let digest = crate::sqlite::import::sha256_hex(&bytes);
    let format = payload["format"].as_str().unwrap().to_owned();
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE save_point SET snapshot_sha256 = ?1, snapshot_format = ?2 WHERE id = ?3",
                (digest, format, save_point_id),
            )
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn book_review_intensity_v1_restore_cannot_borrow_a_live_prose_revision() {
    assert_review_without_intensity_after_omitting_scene_revision(true).await;
}

#[tokio::test]
async fn book_review_intensity_v2_restore_cannot_borrow_a_live_prose_revision() {
    assert_review_without_intensity_after_omitting_scene_revision(false).await;
}

async fn assert_review_without_intensity_after_omitting_scene_revision(legacy: bool) {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let (_tmp, svc, project, scene_id) = intensity_review_fixture().await;
    let out = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "Checkpoint without a physical scene revision".into(),
            description: None,
        })
        .await
        .unwrap();
    let format = if legacy {
        SceneSnapshotFormat::Legacy
    } else {
        SceneSnapshotFormat::BeforeProseRevision
    };
    let (path, mut payload) =
        read_scene_snapshot(&svc, &project.project_id, &out.save_point_id, format).await;
    payload["tables"]["scene"][0]
        .as_object_mut()
        .unwrap()
        .remove("prose_revision");
    replace_scene_snapshot(svc.repository(), path, out.save_point_id.clone(), &payload).await;
    svc.restore_save_point(RestoreSavePointInput {
        project_id: project.project_id.clone(),
        save_point_id: out.save_point_id,
    })
    .await
    .unwrap();
    let restored = svc
        .repository()
        .get_scene_beat_annotation(&project.branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(restored.intensity, Some(0.88));
    assert_review_without_intensity(&svc, &project).await;
}

#[tokio::test]
async fn book_review_intensity_continuation_fences_a_same_text_physical_rewrite() {
    let (_tmp, svc, project, scene_id) = intensity_review_fixture().await;
    let mut request = input(&project);
    request.page_size = Some(1);
    let before = svc.prepare_book_review(request.clone()).await.unwrap();
    assert_eq!(before.coverage.pacing_points, 1);
    request.continuation = Some(before.next_continuation.unwrap());
    svc.repository()
        .pool()
        .write(move |conn| {
            for text in [PUBLICATION_SECOND_PROSE, PUBLICATION_PROSE] {
                conn.execute(
                    "UPDATE scene SET full_text = ?1 WHERE id = ?2",
                    (text, &scene_id),
                )?;
            }
            Ok(())
        })
        .await
        .unwrap();
    assert_review_without_intensity(&svc, &project).await;
    let error = svc.prepare_book_review(request).await.unwrap_err();
    assert!(error.to_string().contains("continuation"));
}

#[tokio::test]
async fn book_review_binds_advice_to_summary_pacing_refrain_and_payoff_evidence() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Evidence review").await;
    let id = &project.project_id;
    let refrain = "At dawn, the bells remembered.";
    for (chapter, intensity) in [(1, 0.88), (2, 0.31)] {
        publication_plan(&svc, id, 1, chapter, &[1]).await;
        let saved = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: id.clone(),
                book_number: 1,
                chapter_number: chapter,
                scene_order: 1,
                summary: "Mara selects a route.".into(),
                full_text: format!(
                    "{refrain} {}",
                    if chapter == 1 {
                        PUBLICATION_PROSE
                    } else {
                        PUBLICATION_SECOND_PROSE
                    }
                ),
                ..Default::default()
            })
            .await
            .unwrap();
        svc.annotate_scene_beats(AnnotateSceneBeatsInput {
            project_id: id.clone(),
            scene_id: saved.scene_id,
            beats: Vec::new(),
            motif_ids: Vec::new(),
            theme_ids: Vec::new(),
            conflict_ids: Vec::new(),
            intensity: Some(intensity),
        })
        .await
        .unwrap();
    }
    publication_plan(&svc, id, 1, 6, &[1]).await;
    svc.save_summary(SaveSummaryInput {
        generated_for_branch: None,
        project_id: id.clone(),
        book_number: 1,
        chapter_number: 1,
        summary: "An old account.".into(),
        entity_type: None,
        entity_id: None,
        key_events: Vec::new(),
        character_changes: Vec::new(),
        relationship_shifts: Vec::new(),
        arc_advances: Vec::new(),
        promise_events: Vec::new(),
    })
    .await
    .unwrap();
    let project_id = id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
        "UPDATE chapter_summary SET updated_at = 0 WHERE project_id = ?1 AND chapter_number = 1",
        [&project_id],
    )
        })
        .await
        .unwrap();

    let placement = |book_number, chapter_number| StoryPlacement {
        book_number,
        chapter_number,
        scene_order: Some(1),
        note: None,
    };
    let mut promise_ids = Vec::new();
    for (name, book, chapter) in [
        ("The lost ledger", 1, 2),
        ("The winter ship", 2, 1),
        ("The brass coin", 1, 2),
        ("The silent beacon", 1, 5),
        ("The sealed gate", 1, 2),
    ] {
        let promise = svc
            .create_narrative_promise(CreateNarrativePromiseInput {
                project_id: id.clone(),
                promise_type: "mystery".into(),
                description: name.into(),
                planted_at: placement(1, 1),
                planned_payoff: Some(placement(book, chapter)),
                notes: vec![],
            })
            .await
            .unwrap();
        promise_ids.push(promise.narrative_promise_id);
    }
    for (idx, status, note) in [
        (
            2,
            "deferred",
            Some("Leave this open for the sequel.".into()),
        ),
        (4, "paid_off", None),
    ] {
        svc.update_promise_status(UpdatePromiseStatusInput {
            narrative_promise_id: promise_ids[idx].clone(),
            status: status.into(),
            at: Some(placement(1, 2)),
            note,
            ..Default::default()
        })
        .await
        .unwrap();
    }

    let out =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(item(&out, "chapter", 1, None)["summary_state"], "stale");
    assert_eq!(item(&out, "chapter", 2, None)["summary_state"], "missing");
    assert_eq!(item(&out, "pacing_point", 1, None)["intensity"], 0.88);
    assert_eq!(item(&out, "pacing_point", 2, None)["intensity"], 0.31);
    let findings: Vec<_> = out["entries"]
        .as_array()
        .unwrap()
        .iter()
        .filter(|e| e["kind"] == "finding")
        .collect();
    let pacing = findings
        .iter()
        .find(|e| e["advisory_kind"] == "pacing_trajectory")
        .unwrap();
    assert_eq!(pacing["evidence"][0]["chapter_number"], 1);
    assert_eq!(pacing["evidence"][1]["chapter_number"], 2);
    let repeats = findings
        .iter()
        .find(|e| e["advisory_kind"] == "repeated_device")
        .unwrap();
    assert_eq!(repeats["evidence"][0]["chapter_number"], 1);
    assert_eq!(repeats["evidence"][1]["chapter_number"], 2);
    assert_eq!(repeats["evidence"][0]["excerpt"], refrain);
    assert_ne!(
        repeats["evidence"][0]["scene_id"],
        repeats["evidence"][1]["scene_id"]
    );
    let promises: Vec<_> = findings
        .iter()
        .filter(|e| e["advisory_kind"] == "unresolved_promise")
        .collect();
    assert_eq!(promises.len(), 1);
    assert_eq!(promises[0]["chapter_number"], 2);
    assert!(
        promises[0]["description"]
            .as_str()
            .unwrap()
            .contains("The lost ledger")
    );
    assert!(
        !promises[0]["description"]
            .as_str()
            .unwrap()
            .contains("Some(")
    );
    assert_eq!(promises[0]["evidence"][0]["chapter_number"], 1);
    assert_eq!(promises[0]["evidence"][1]["chapter_number"], 2);
    assert!(findings.iter().all(|e| e["advisory"] == true));
    for (id, state) in promise_ids
        .iter()
        .zip(["due", "upcoming", "deferred", "upcoming", "resolved"])
    {
        let row = out["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["kind"] == "promise" && entry["promise_id"] == *id)
            .unwrap();
        assert_eq!(row["state"], state);
    }
    assert_eq!(repeats["evidence"][0]["start_byte"], 0);
    assert_eq!(repeats["evidence"][0]["end_byte"], refrain.len());
}

#[tokio::test]
async fn book_review_pages_are_read_only_and_stop_at_a_new_source() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Paging review").await;
    let id = &project.project_id;
    let second = svc
        .create_book(CreateBookInput {
            project_id: id.clone(),
            title: None,
        })
        .await
        .unwrap();
    let empty = serde_json::to_value(
        svc.prepare_book_review(PrepareBookReviewInput {
            book_number: second.book_number,
            ..input(&project)
        })
        .await
        .unwrap(),
    )
    .unwrap();
    assert_eq!(empty["coverage"]["status"], "empty");
    assert_eq!(empty["entries"], serde_json::json!([]));
    assert!(empty["next_continuation"].is_null());

    publication_plan(&svc, id, 1, 1, &[1, 2]).await;
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
    let mut prepared = input(&project);
    prepared.page_size = Some(1);
    let tables = [
        ("project", "id"),
        ("book", "project_id"),
        ("chapter", "project_id"),
        ("scene", "project_id"),
        ("chapter_plan", "project_id"),
        ("chapter_summary", "project_id"),
        ("reader_memory", "project_id"),
        ("editorial_item", "project_id"),
    ];
    let mut before = Vec::new();
    for (table, column) in tables {
        before.push(
            svc.repository()
                .dump_table_by_column(table, column, id)
                .await
                .unwrap(),
        );
    }
    let first = svc.prepare_book_review(prepared.clone()).await.unwrap();
    let first_again = svc.prepare_book_review(prepared.clone()).await.unwrap();
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(first_again).unwrap()
    );
    prepared.continuation = first.next_continuation;
    let second = svc.prepare_book_review(prepared.clone()).await.unwrap();
    assert_eq!(second.source_snapshot_hash, first.source_snapshot_hash);
    assert_ne!(second.next_continuation, prepared.continuation);
    for ((table, column), original) in tables.into_iter().zip(before) {
        assert_eq!(
            svc.repository()
                .dump_table_by_column(table, column, id)
                .await
                .unwrap(),
            original
        );
    }
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_SECOND_PROSE).await;
    let error = svc.prepare_book_review(prepared).await.unwrap_err();
    assert!(error.to_string().contains("stale") && error.to_string().contains("restart"));
}

#[tokio::test]
async fn book_review_requires_a_current_successful_reader_receipt() {
    use spindle_core::serial::ReadEpisodeInput;
    let (tmp, svc) = fresh_service_local().await;
    crate::ai::reader_test_support::ReaderHttpFixture::install(
        svc.repository().model_router(),
        tmp.path(),
        "review",
    )
    .await;
    let project = publication_project(&svc, "Reader evidence").await;
    let id = &project.project_id;
    for chapter in 1..=2 {
        publication_plan(&svc, id, 1, chapter, &[1]).await;
        publication_draft(&svc, id, 1, chapter, 1, PUBLICATION_PROSE).await;
    }
    let episode = |chapter_number| ReadEpisodeInput {
        project_id: id.clone(),
        book_number: 1,
        chapter_number,
        branch_id: None,
        force: false,
    };
    let out_of_order = svc.read_episode(episode(2)).await.unwrap();
    assert_eq!(out_of_order.outcome.status, "read");
    assert_eq!(out_of_order.memory.unread_prior_chapters, ["1:1"]);
    let gap =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(
        item(&gap, "chapter", 1, None)["reading_state"],
        "unreviewed"
    );
    assert_eq!(item(&gap, "chapter", 2, None)["reading_state"], "unknown");
    assert!(item(&gap, "chapter", 2, None)["reader_memory_id"].is_null());

    let opening = svc.read_episode(episode(1)).await.unwrap();
    let actual = svc.read_episode(episode(2)).await.unwrap();
    assert_eq!(actual.outcome.status, "read");
    assert_eq!(
        actual.memory.loaded_memory_id,
        opening.memory.stored_memory_id
    );
    assert!(actual.memory.unread_prior_chapters.is_empty());
    let receipt_id = actual.memory.stored_memory_id.unwrap();
    let out =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(
        item(&out, "chapter", 1, None)["reading_state"],
        "model_read"
    );
    assert_eq!(
        item(&out, "chapter", 2, None)["reading_state"],
        "model_read"
    );
    assert_eq!(
        item(&out, "chapter", 2, None)["reader_memory_id"],
        receipt_id
    );

    let removed_id = receipt_id.clone();
    svc.repository().pool().write(move |conn| {
        conn.execute(
            "UPDATE reader_memory SET payload = json_remove(payload, '$.outcome.provenance') WHERE id = ?1",
            [removed_id],
        )?;
        Ok(())
    }).await.unwrap();
    let legacy =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(
        item(&legacy, "chapter", 2, None)["reading_state"],
        "unknown"
    );
    assert!(item(&legacy, "chapter", 2, None)["reader_memory_id"].is_null());
    let refreshed = svc.read_episode(episode(2)).await.unwrap();
    assert!(!refreshed.memory.cached);
    assert_ne!(
        refreshed.memory.stored_memory_id.as_deref(),
        Some(receipt_id.as_str())
    );

    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_SECOND_PROSE).await;
    let changed =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    assert_eq!(
        item(&changed, "chapter", 2, None)["reading_state"],
        "unknown"
    );
    assert!(item(&changed, "chapter", 2, None)["reader_memory_id"].is_null());
    assert_eq!(changed["coverage"]["model_read_chapters"], 0);
}

#[tokio::test]
async fn book_review_does_not_credit_a_payoff_from_another_branch() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Branch payoff review").await;
    let id = &project.project_id;
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
    publication_plan(&svc, id, 1, 2, &[1]).await;
    publication_draft(&svc, id, 1, 2, 1, PUBLICATION_PROSE).await;
    let placement = |chapter_number| StoryPlacement {
        book_number: 1,
        chapter_number,
        scene_order: Some(1),
        note: None,
    };
    let promise = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: id.clone(),
            promise_type: "mystery".into(),
            description: "Where the watchman went".into(),
            planted_at: placement(1),
            planned_payoff: Some(placement(2)),
            notes: vec![],
        })
        .await
        .unwrap();
    let branch = svc
        .create_branch(CreateBranchInput {
            project_id: id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "alternate payoff".into(),
            branch_type: "alternative".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: id.clone(),
        branch_id: branch.branch_id,
    })
    .await
    .unwrap();
    let child = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: id.clone(),
            book_number: 1,
            chapter_number: 2,
            scene_order: 1,
            full_text: PUBLICATION_SECOND_PROSE.into(),
            summary: "The watchman explains.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: promise.narrative_promise_id,
        status: "paid_off".into(),
        source_scene_id: Some(child.scene_id),
        ..Default::default()
    })
    .await
    .unwrap();

    for (branch_id, expected, recorded_status) in [
        (Some(project.branch_id.clone()), "due", "planted"),
        (None, "resolved", "paid_off"),
    ] {
        let out = serde_json::to_value(
            svc.prepare_book_review(PrepareBookReviewInput {
                branch_id,
                ..input(&project)
            })
            .await
            .unwrap(),
        )
        .unwrap();
        let row = out["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "promise")
            .unwrap();
        assert_eq!(row["state"], expected);
        assert_eq!(row["recorded_status"], recorded_status);
        assert_eq!(
            row["evidence"].as_array().unwrap().len(),
            if expected == "resolved" { 3 } else { 2 }
        );
    }
}

#[tokio::test]
async fn book_review_holds_a_chapter_level_payoff_until_the_chapter_is_drafted() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Unfinished payoff chapter").await;
    let id = &project.project_id;
    publication_plan(&svc, id, 1, 1, &[1, 2]).await;
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
    let planting = StoryPlacement {
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(1),
        note: None,
    };
    svc.create_narrative_promise(CreateNarrativePromiseInput {
        project_id: id.clone(),
        promise_type: "mystery".into(),
        description: "The cellar key".into(),
        planted_at: planting.clone(),
        planned_payoff: Some(StoryPlacement {
            scene_order: None,
            ..planting
        }),
        notes: vec![],
    })
    .await
    .unwrap();

    for (completed, expectation) in [(false, "upcoming"), (true, "due")] {
        if completed {
            publication_draft(&svc, id, 1, 1, 2, PUBLICATION_SECOND_PROSE).await;
        }
        let out =
            serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
        let entries = out["entries"].as_array().unwrap();
        let promise = entries.iter().find(|row| row["kind"] == "promise").unwrap();
        assert_eq!(promise["state"], expectation);
        assert_eq!(
            entries
                .iter()
                .any(|row| row["advisory_kind"] == "unresolved_promise"),
            completed
        );
    }
}

#[tokio::test]
async fn book_review_links_closing_refrains_after_quoted_dialogue() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Quoted closing lines").await;
    let refrain = "The river kept its own counsel.";
    let first =
        format!("{PUBLICATION_PROSE}\n\nMara heard Cal say, “Keep the torch alight.” {refrain}");
    let second =
        format!("{PUBLICATION_SECOND_PROSE}\n\nEno asked, \"Can the ferry wait?\" {refrain}");
    let interior = format!(
        "{PUBLICATION_PROSE}\n\nRen asked, “Is this the end?” {refrain} Their argument resumed."
    );
    for (chapter, text) in [(1, &first), (2, &second), (3, &interior)] {
        let id = &project.project_id;
        publication_plan(&svc, id, 1, chapter, &[1]).await;
        publication_draft(&svc, id, 1, chapter, 1, text).await;
    }

    let out =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    let finding = out["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["advisory_kind"] == "repeated_device"
                && entry["evidence"][0]["role"] == "closing"
                && entry["evidence"][0]["excerpt"] == refrain
        })
        .expect("a closing sentence after quoted dialogue can recur");
    assert_eq!(finding["evidence_total"], 2);
    for (index, (anchor, text)) in finding["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .zip([first, second])
        .enumerate()
    {
        assert_eq!(anchor["chapter_number"], index + 1);
        let start = anchor["start_byte"].as_u64().unwrap() as usize;
        let end = anchor["end_byte"].as_u64().unwrap() as usize;
        assert_eq!(&text[start..end], refrain);
        assert_eq!(end, text.len());
    }
}

struct PayoffReviewFixture {
    project: CreateProjectOutput,
    promise_id: String,
    scene_id: String,
}

impl PayoffReviewFixture {
    async fn new(svc: &SqliteSpindleService) -> Self {
        let project = publication_project(svc, "The lost ledger").await;
        publication_plan(svc, &project.project_id, 1, 1, &[1, 2]).await;
        publication_draft(svc, &project.project_id, 1, 1, 1, PUBLICATION_PROSE).await;
        let scene_id = Self::save_ending(
            svc,
            &project,
            PUBLICATION_SECOND_PROSE,
            "The keeper returns the lost ledger.",
        )
        .await;
        let at = |scene_order| StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(scene_order),
            note: None,
        };
        let promise = svc
            .create_narrative_promise(CreateNarrativePromiseInput {
                project_id: project.project_id.clone(),
                promise_type: "mystery".into(),
                description: "Recover the lost ledger".into(),
                planted_at: at(1),
                planned_payoff: Some(at(2)),
                notes: vec![],
            })
            .await
            .unwrap();
        Self {
            project,
            promise_id: promise.narrative_promise_id,
            scene_id,
        }
    }

    async fn record(
        &self,
        svc: &SqliteSpindleService,
        chapter_number: i32,
        scene_order: Option<i32>,
        source_scene_id: Option<String>,
    ) {
        svc.update_promise_status(UpdatePromiseStatusInput {
            narrative_promise_id: self.promise_id.clone(),
            status: "paid_off".into(),
            at: Some(StoryPlacement {
                book_number: 1,
                chapter_number,
                scene_order,
                note: None,
            }),
            source_scene_id,
            ..Default::default()
        })
        .await
        .unwrap();
    }

    async fn save_ending(
        svc: &SqliteSpindleService,
        project: &CreateProjectOutput,
        prose: &str,
        summary: &str,
    ) -> String {
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: prose.into(),
            summary: summary.into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .scene_id
    }

    async fn review(&self, svc: &SqliteSpindleService) -> (Value, Value) {
        let review =
            serde_json::to_value(svc.prepare_book_review(input(&self.project)).await.unwrap())
                .unwrap();
        assert_eq!(item(&review, "scene", 1, Some(2))["state"], "readable");
        let promise = review["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["promise_id"] == self.promise_id)
            .unwrap()
            .clone();
        let event = promise["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|evidence| evidence["role"] == "status_event")
            .unwrap_or_else(|| panic!("missing recorded status event: {promise}"))
            .clone();
        assert_eq!(promise["recorded_status"], "paid_off");
        assert_eq!(event["book_number"], 1);
        (promise, event)
    }
}

async fn save_payoff_checkpoint(
    svc: &SqliteSpindleService,
    fixture: &PayoffReviewFixture,
) -> String {
    svc.create_save_point(CreateSavePointInput {
        project_id: fixture.project.project_id.clone(),
        name: "Recorded ledger payoff".into(),
        description: None,
    })
    .await
    .unwrap()
    .save_point_id
}

async fn restore_payoff_checkpoint(
    svc: &SqliteSpindleService,
    fixture: &PayoffReviewFixture,
    save_point_id: String,
) {
    use spindle_core::models::RestoreSavePointInput;

    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: fixture.project.project_id.clone(),
            save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
}

#[tokio::test]
async fn book_review_recovers_payoff_proof_after_restoring_the_saved_prose_revision() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    fixture
        .record(&svc, 1, Some(2), Some(fixture.scene_id.clone()))
        .await;
    let repo = svc.repository();
    let (original, original_draft) = repo
        .get_scene_draft_source(&fixture.scene_id)
        .await
        .unwrap();
    assert!(!original.prose_revision.is_empty());
    let before = fixture.review(&svc).await;
    assert_eq!(before.0["state"], "resolved");
    assert!(before.1["text_sha256"].is_string());
    let saved = save_payoff_checkpoint(&svc, &fixture).await;

    let rewritten = PayoffReviewFixture::save_ending(
        &svc,
        &fixture.project,
        PUBLICATION_PROSE,
        "The keeper searches for the ledger.",
    )
    .await;
    assert_eq!(rewritten, fixture.scene_id);
    let changed = repo.get_scene(&fixture.scene_id).await.unwrap();
    assert_ne!(changed.prose_revision, original.prose_revision);
    let (review, event) = fixture.review(&svc).await;
    assert_eq!(review["state"], "unknown");
    assert_eq!(event["record_id"], before.1["record_id"]);
    assert!(event["text_sha256"].is_null());

    restore_payoff_checkpoint(&svc, &fixture, saved).await;
    let (restored, restored_draft) = repo
        .get_scene_draft_source(&fixture.scene_id)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(&restored).unwrap(),
        serde_json::to_value(&original).unwrap()
    );
    assert_eq!(restored.prose_revision, original.prose_revision);
    assert_ne!(
        restored_draft, original_draft,
        "the draft write clock advances"
    );
    let (review, event) = fixture.review(&svc).await;
    assert_eq!(review["state"], "resolved");
    assert_eq!(event, before.1);
}

#[tokio::test]
async fn book_review_legacy_payoff_requires_its_original_draft_receipt() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    fixture
        .record(&svc, 1, Some(2), Some(fixture.scene_id.clone()))
        .await;
    let repo = svc.repository();
    let (original, legacy_receipt) = repo
        .get_scene_draft_source(&fixture.scene_id)
        .await
        .unwrap();
    let promise_id = fixture.promise_id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE narrative_promise
                 SET status_history = json_set(status_history, '$[0].source_scene_revision', ?1)
                 WHERE id = ?2",
                rusqlite::params![legacy_receipt, promise_id],
            )
        })
        .await
        .unwrap();
    let (before, evidence) = fixture.review(&svc).await;
    assert_eq!(before["state"], "resolved");
    assert!(evidence["text_sha256"].is_string());
    let saved = save_payoff_checkpoint(&svc, &fixture).await;

    PayoffReviewFixture::save_ending(&svc, &fixture.project, PUBLICATION_PROSE, "Changed.").await;
    restore_payoff_checkpoint(&svc, &fixture, saved).await;
    let scene = repo.get_scene(&fixture.scene_id).await.unwrap();
    assert_eq!(scene.prose_revision, original.prose_revision);
    let (after, event) = fixture.review(&svc).await;
    assert_eq!(after["state"], "unknown");
    assert_eq!(event["record_id"], evidence["record_id"]);
    assert!(event["text_sha256"].is_null());
}

#[tokio::test]
async fn book_review_new_payoff_can_bind_a_migrated_scene_without_an_old_prose_revision() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let repo = svc.repository();
    let scene_id = fixture.scene_id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE scene SET prose_revision = '' WHERE id = ?1",
                [&scene_id],
            )
        })
        .await
        .unwrap();
    let (before, draft_revision) = repo
        .get_scene_draft_source(&fixture.scene_id)
        .await
        .unwrap();
    assert!(before.prose_revision.is_empty());

    fixture
        .record(&svc, 1, Some(2), Some(fixture.scene_id.clone()))
        .await;
    let (after, current_draft) = repo
        .get_scene_draft_source(&fixture.scene_id)
        .await
        .unwrap();
    assert!(
        !after.prose_revision.is_empty(),
        "the new author decision can witness current prose"
    );
    assert_eq!(current_draft, draft_revision);
    let (review, event) = fixture.review(&svc).await;
    assert_eq!(review["state"], "resolved");
    assert!(event["text_sha256"].is_string());
}

#[tokio::test]
async fn book_review_does_not_credit_readable_replacement_as_recorded_payoff() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    fixture
        .record(&svc, 1, Some(2), Some(fixture.scene_id.clone()))
        .await;
    let (before, initial) = fixture.review(&svc).await;
    assert_eq!(before["state"], "resolved");
    assert_eq!(initial["scene_id"], fixture.scene_id);
    assert!(initial["text_sha256"].is_string());

    let replacement = concat!(
        "A tortoiseshell cat squeezed through the laundry window and perched on the folded towels. ",
        "The floorboards warmed in the afternoon sun while she watched dust float slowly through the room.",
    );
    let rewritten_scene = PayoffReviewFixture::save_ending(
        &svc,
        &fixture.project,
        replacement,
        "A cat naps in the laundry room.",
    )
    .await;
    assert_eq!(rewritten_scene, fixture.scene_id);
    let (after, historical) = fixture.review(&svc).await;
    assert_eq!(historical["record_id"], initial["record_id"]);
    assert_eq!(after["state"], "unknown", "{historical}");
    assert!(historical["text_sha256"].is_null());
    assert!(historical["excerpt"].is_null());

    // Even restoring the witnessed bytes does not restore the witnessed revision.
    PayoffReviewFixture::save_ending(
        &svc,
        &fixture.project,
        PUBLICATION_SECOND_PROSE,
        "The keeper returns the lost ledger.",
    )
    .await;
    let (restored, historical) = fixture.review(&svc).await;
    assert_eq!(restored["state"], "unknown");
    assert!(historical["text_sha256"].is_null());

    // Re-recording payment against the current scene is a new author action.
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "paid_off".into(),
        source_scene_id: Some(fixture.scene_id.clone()),
        replaces_event_id: Some(initial["record_id"].as_str().unwrap().to_owned()),
        ..Default::default()
    })
    .await
    .unwrap();
    let (corrected, new_event) = fixture.review(&svc).await;
    assert_eq!(corrected["state"], "resolved");
    assert_ne!(new_event["record_id"], initial["record_id"]);
    assert_eq!(new_event["text_sha256"], initial["text_sha256"]);
}

#[tokio::test]
async fn book_review_requires_the_recorded_payoff_revision_even_with_identical_text() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    fixture.record(&svc, 1, Some(2), None).await;
    let (before, initial) = fixture.review(&svc).await;
    assert_eq!(before["state"], "resolved");

    // The same prose bytes can belong to another saved revision.
    let revised_scene = PayoffReviewFixture::save_ending(
        &svc,
        &fixture.project,
        PUBLICATION_SECOND_PROSE,
        "The keeper thinks about keeping the ledger.",
    )
    .await;
    assert_eq!(revised_scene, fixture.scene_id);
    let (after, historical) = fixture.review(&svc).await;
    assert_eq!(historical["record_id"], initial["record_id"]);
    assert_eq!(after["state"], "unknown");
    assert!(historical["text_sha256"].is_null());
}

#[tokio::test]
async fn book_review_does_not_borrow_prose_for_a_chapter_level_payoff() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    fixture.record(&svc, 1, None, None).await;
    let (promise, event) = fixture.review(&svc).await;
    assert_eq!(promise["state"], "unknown");
    assert!(event["text_sha256"].is_null());
    assert!(event["scene_id"].is_null());
}

#[tokio::test]
async fn book_review_does_not_retroactively_bind_a_payoff_to_a_new_scene() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    publication_plan(&svc, &fixture.project.project_id, 1, 2, &[1]).await;
    fixture.record(&svc, 2, Some(1), None).await;
    publication_draft(
        &svc,
        &fixture.project.project_id,
        1,
        2,
        1,
        PUBLICATION_SECOND_PROSE,
    )
    .await;
    let (promise, event) = fixture.review(&svc).await;
    assert_eq!(event["chapter_number"], 2);
    assert_eq!(promise["state"], "unknown");
    assert!(event["text_sha256"].is_null());
    assert!(event["scene_id"].is_null());
}

#[tokio::test]
async fn book_review_preserves_legacy_payoff_status_without_retroactive_prose_evidence() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let promise_id = fixture.promise_id.clone();
    let scene_id = fixture.scene_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            let legacy = serde_json::json!([{
                "id": "promise_event:legacy",
                "previous_status": "planted",
                "status": "paid_off",
                "at": {"book_number": 1, "chapter_number": 1, "scene_order": 2, "note": null},
                "source_scene_id": scene_id,
                "note": null,
                "replaces_event_id": null,
                "recorded_at": "2026-01-01T00:00:00Z"
            }]);
            conn.execute(
                "UPDATE narrative_promise SET status = 'paid_off', status_history = ?1 WHERE id = ?2",
                rusqlite::params![legacy.to_string(), promise_id],
            )
        })
        .await
        .unwrap();
    let (promise, event) = fixture.review(&svc).await;
    assert_eq!(event["record_id"], "promise_event:legacy");
    assert_eq!(event["scene_id"], fixture.scene_id);
    assert_eq!(promise["state"], "unknown");
    assert!(event["text_sha256"].is_null());
}

#[tokio::test]
async fn book_review_keeps_payoff_history_after_its_scene_is_deleted() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    fixture
        .record(&svc, 1, Some(2), Some(fixture.scene_id.clone()))
        .await;
    let (before, initial) = fixture.review(&svc).await;
    assert_eq!(before["state"], "resolved");
    svc.delete_scene(spindle_core::models::DeleteSceneInput {
        project_id: fixture.project.project_id.clone(),
        scene_id: Some(fixture.scene_id.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let replacement = PayoffReviewFixture::save_ending(
        &svc,
        &fixture.project,
        PUBLICATION_SECOND_PROSE,
        "The keeper returns the lost ledger.",
    )
    .await;
    assert_ne!(replacement, fixture.scene_id);
    let (after, historical) = fixture.review(&svc).await;
    assert_eq!(historical["record_id"], initial["record_id"]);
    assert_eq!(historical["scene_id"], fixture.scene_id);
    assert_eq!(after["state"], "unknown");
    assert!(historical["text_sha256"].is_null());
}

#[tokio::test]
async fn book_review_only_credits_a_sequel_payoff_at_its_actual_book_position() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "A promise across books").await;
    let project_id = &project.project_id;
    let sequel = svc
        .create_book(CreateBookInput {
            project_id: project_id.clone(),
            title: None,
        })
        .await
        .unwrap();
    publication_plan(&svc, project_id, sequel.book_number, 1, &[1]).await;
    publication_draft(&svc, project_id, 1, 1, 1, PUBLICATION_PROSE).await;
    publication_draft(
        &svc,
        project_id,
        sequel.book_number,
        1,
        1,
        PUBLICATION_SECOND_PROSE,
    )
    .await;
    let at = |book_number| StoryPlacement {
        book_number,
        chapter_number: 1,
        scene_order: Some(1),
        note: None,
    };
    let promise = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: project_id.clone(),
            promise_type: "mystery".into(),
            description: "The captain's promise".into(),
            planted_at: at(1),
            planned_payoff: Some(at(sequel.book_number)),
            notes: vec![],
        })
        .await
        .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: promise.narrative_promise_id,
        status: "paid_off".into(),
        at: Some(at(sequel.book_number)),
        ..Default::default()
    })
    .await
    .unwrap();
    for (book_number, state) in [(1, "upcoming"), (sequel.book_number, "resolved")] {
        let review = serde_json::to_value(
            svc.prepare_book_review(PrepareBookReviewInput {
                book_number,
                ..input(&project)
            })
            .await
            .unwrap(),
        )
        .unwrap();
        let promise = review["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["kind"] == "promise")
            .unwrap();
        assert_eq!(promise["state"], state);
        let event = promise["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["role"] == "status_event");
        if book_number == 1 {
            assert!(event.is_none());
        } else {
            let event = event.unwrap();
            let scene = item(&review, "scene", 1, Some(1));
            assert_eq!(event["book_number"], book_number);
            assert_eq!(event["scene_id"], scene["scene_id"]);
            assert_eq!(event["text_sha256"], scene["text_sha256"]);
        }
    }
}

#[tokio::test]
async fn promise_scope_book_review_child_abandonment_without_scene_leaves_main_due() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project_id = &fixture.project.project_id;
    let status_for = |branch_id| async {
        let review = serde_json::to_value(
            svc.prepare_book_review(PrepareBookReviewInput {
                branch_id,
                ..input(&fixture.project)
            })
            .await
            .unwrap(),
        )
        .unwrap();
        review["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|r| r["promise_id"] == fixture.promise_id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        status_for(Some(fixture.project.branch_id.clone())).await["state"],
        "due"
    );
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project_id.clone(),
            parent_branch_id: Some(fixture.project.branch_id.clone()),
            name: "Abandon ledger in side draft".into(),
            branch_type: "alternative".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    publication_draft(&svc, project_id, 1, 1, 1, PUBLICATION_PROSE).await;
    publication_draft(&svc, project_id, 1, 1, 2, PUBLICATION_SECOND_PROSE).await;
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "abandoned".into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: None,
            note: None,
        }),
        note: Some("This draft intentionally leaves the question unanswered.".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    let side = status_for(Some(child.branch_id)).await;
    assert_eq!(side["recorded_status"], "abandoned", "{side}");
    assert_eq!(side["state"], "resolved");
    let main = status_for(Some(fixture.project.branch_id.clone())).await;
    assert_eq!(
        main["state"], "due",
        "the parent still has a due promise: {main}"
    );
    assert_eq!(main["recorded_status"], "planted", "{main}");
}

async fn promise_scope_branch(
    svc: &SqliteSpindleService,
    project_id: &str,
    parent_branch_id: &str,
    name: &str,
) -> String {
    svc.create_branch(CreateBranchInput {
        project_id: project_id.into(),
        parent_branch_id: Some(parent_branch_id.into()),
        name: name.into(),
        branch_type: "alternative".into(),
        description: None,
    })
    .await
    .unwrap()
    .branch_id
}

#[tokio::test]
async fn promise_scope_inherited_scene_records_child_status_without_lending_prose() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let id = &project.project_id;
    let child = promise_scope_branch(&svc, id, &project.branch_id, "Ledger alternative").await;
    let sibling = promise_scope_branch(&svc, id, &project.branch_id, "Ledger sibling").await;
    let grandchild = promise_scope_branch(&svc, id, &child, "Ledger descendant").await;
    svc.switch_branch(SwitchBranchInput {
        project_id: id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    fixture
        .record(&svc, 1, Some(2), Some(fixture.scene_id.clone()))
        .await;
    let journal = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap();
    assert_eq!(
        journal.status_history[0].source_branch_id.as_deref(),
        Some(child.as_str())
    );
    assert_eq!(
        journal.status_history[0].source_scene_id.as_deref(),
        Some(fixture.scene_id.as_str())
    );

    for (branch, recorded_status, state) in [
        (&child, "paid_off", "unknown"),
        (&grandchild, "paid_off", "unknown"),
        (&sibling, "planted", "due"),
        (&project.branch_id, "planted", "due"),
    ] {
        svc.switch_branch(SwitchBranchInput {
            project_id: id.clone(),
            branch_id: branch.clone(),
        })
        .await
        .unwrap();
        if branch != &project.branch_id {
            publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
            publication_draft(&svc, id, 1, 1, 2, PUBLICATION_SECOND_PROSE).await;
        }
        let result =
            serde_json::to_value(svc.prepare_book_review(input(project)).await.unwrap()).unwrap();
        let row = result["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["promise_id"] == fixture.promise_id)
            .unwrap();
        assert_eq!(row["recorded_status"], recorded_status, "{row}");
        assert_eq!(row["state"], state, "{row}");
        let status_event = row["evidence"]
            .as_array()
            .unwrap()
            .iter()
            .find(|entry| entry["role"] == "status_event");
        if recorded_status == "paid_off" {
            let event = status_event.unwrap();
            assert_eq!(event["record_id"], journal.status_history[0].id);
            assert!(event["text_sha256"].is_null());
        } else {
            assert!(status_event.is_none());
        }
    }
}

#[tokio::test]
async fn promise_scope_undated_sibling_event_preserves_recap_serial_and_memory() {
    use spindle_core::memory::{ThreadRetrievalPolicyV1, ThreadUrgencyV1};
    use spindle_core::models::ExportRecapInput;

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let id = &project.project_id;
    let child = promise_scope_branch(&svc, id, &project.branch_id, "Undated decision").await;
    svc.switch_branch(SwitchBranchInput {
        project_id: id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    let update = svc
        .update_promise_status(UpdatePromiseStatusInput {
            narrative_promise_id: fixture.promise_id.clone(),
            status: "abandoned".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(update.status, "abandoned");
    let journal = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap();
    assert!(journal.status_history[0].at.is_none());

    let placement = StoryPlacement {
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(2),
        note: None,
    };
    for (branch, open) in [(&project.branch_id, true), (&child, false)] {
        svc.switch_branch(SwitchBranchInput {
            project_id: id.clone(),
            branch_id: branch.clone(),
        })
        .await
        .unwrap();
        let recap = svc
            .export_recap(ExportRecapInput {
                project_id: id.clone(),
                book_number: 1,
                through_chapter: 1,
                write_to_workspace: false,
            })
            .await
            .unwrap();
        let (_, hanging) = recap
            .markdown
            .split_once("## Questions still hanging")
            .unwrap();
        assert_eq!(
            hanging.contains("Recover the lost ledger"),
            open,
            "{hanging}"
        );

        let serial = svc.story_so_far(id, branch, 1, 1, 2).await.unwrap();
        assert_eq!(
            serial.contains("promise: Recover the lost ledger"),
            open,
            "{serial}"
        );
        let memory = svc
            .retrieve_open_threads_layered(
                id,
                branch,
                &placement,
                &Default::default(),
                &ThreadRetrievalPolicyV1 {
                    max_total: 5,
                    page_offset: 0,
                    class_quotas: Default::default(),
                },
            )
            .await
            .unwrap();
        let thread = memory
            .selected
            .iter()
            .find(|thread| thread.thread_id == fixture.promise_id);
        if open {
            let thread = thread.expect("the ledger should remain in main's memory");
            assert_eq!(thread.urgency, ThreadUrgencyV1::DueSoon);
            assert!(thread.source_event_ids.is_empty());
        } else {
            assert!(thread.is_none());
        }
    }
    assert_eq!(
        journal.status_history[0].source_branch_id.as_deref(),
        Some(child.as_str())
    );
}

#[tokio::test]
async fn promise_scope_sibling_corrections_do_not_compete_for_the_parent_event() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let id = &project.project_id;
    let placement = StoryPlacement {
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(2),
        note: None,
    };
    let update = |status: &str, replaces_event_id| UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: status.into(),
        at: Some(placement.clone()),
        replaces_event_id,
        ..Default::default()
    };
    svc.update_promise_status(update("reinforced", None))
        .await
        .unwrap();
    let original = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap()
        .status_history[0]
        .id
        .clone();
    let child = promise_scope_branch(&svc, id, &project.branch_id, "Close ledger").await;
    let sibling = promise_scope_branch(&svc, id, &project.branch_id, "Defer ledger").await;
    let mut reset = None;
    for (branch, outcome) in [(&child, "abandoned"), (&sibling, "deferred")] {
        svc.switch_branch(SwitchBranchInput {
            project_id: id.clone(),
            branch_id: branch.clone(),
        })
        .await
        .unwrap();
        if let Some(foreign) = reset.take() {
            assert!(
                svc.update_promise_status(update(outcome, Some(foreign)))
                    .await
                    .is_err()
            );
        }
        let corrected = svc
            .update_promise_status(update(outcome, Some(original.clone())))
            .await
            .unwrap();
        assert_eq!(corrected.status, outcome);
        assert!(
            svc.update_promise_status(update(outcome, Some(original.clone())))
                .await
                .is_err()
        );
        reset = svc
            .repository()
            .get_narrative_promise(&fixture.promise_id)
            .await
            .unwrap()
            .status_history
            .last()
            .map(|event| event.id.clone());
    }

    for (branch, status) in [
        (&project.branch_id, "reinforced"),
        (&child, "abandoned"),
        (&sibling, "deferred"),
    ] {
        let scoped = svc
            .repository()
            .list_narrative_promises_by_project_and_branch(id, branch)
            .await
            .unwrap();
        assert_eq!(
            scoped[0].status_at(crate::format::story_index(1, 1, 2)),
            Some(status)
        );
    }
}

#[tokio::test]
async fn promise_scope_memory_uses_status_at_its_cursor() {
    use spindle_core::memory::{ThreadRetrievalPolicyV1, ThreadUrgencyV1};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let decision = |status: &str, replaces_event_id| UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: status.into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 3,
            scene_order: Some(1),
            note: None,
        }),
        replaces_event_id,
        ..Default::default()
    };
    svc.update_promise_status(decision("reinforced", None))
        .await
        .unwrap();
    let old = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap()
        .status_history[0]
        .id
        .clone();
    svc.update_promise_status(decision("paid_off", Some(old)))
        .await
        .unwrap();
    let current = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap()
        .status_history[1]
        .id
        .clone();
    let mut evidence = Vec::new();
    for (chapter_number, expected) in [
        (1, ThreadUrgencyV1::DueSoon),
        (3, ThreadUrgencyV1::Resolved),
    ] {
        let memory = svc
            .retrieve_open_threads_layered(
                &project.project_id,
                &project.branch_id,
                &StoryPlacement {
                    book_number: 1,
                    chapter_number,
                    scene_order: Some(2),
                    note: None,
                },
                &Default::default(),
                &ThreadRetrievalPolicyV1 {
                    max_total: 5,
                    page_offset: 0,
                    class_quotas: Default::default(),
                },
            )
            .await
            .unwrap();
        assert_eq!(memory.selected[0].urgency, expected);
        evidence.push(memory.selected[0].source_event_ids.clone());
    }
    // The correction is not known in the earlier chapter. Once it is
    // effective, the replaced decision no longer supports the thread.
    assert_eq!(evidence, [vec![], vec![current]]);
}

#[tokio::test]
async fn promise_scope_writer_cues_use_status_at_the_scene() {
    use spindle_core::models::{CreateLocationInput, GetSceneContextInput, GetWriterStateInput};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project_id = &fixture.project.project_id;
    publication_plan(&svc, project_id, 1, 3, &[1]).await;
    let future = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 3,
            scene_order: 1,
            full_text: PUBLICATION_SECOND_PROSE.into(),
            summary: "The ledger is returned.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    fixture
        .record(&svc, 3, Some(1), Some(future.scene_id.clone()))
        .await;
    let location = svc
        .create_location(CreateLocationInput {
            project_id: project_id.clone(),
            name: "The old quay".into(),
            kind: "harbor".into(),
            realm: None,
            summary: "A landing for ferries.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    for (chapter_number, scene_order, scene_id, due) in [
        (1, 2, fixture.scene_id, true),
        (3, 1, future.scene_id, false),
    ] {
        let state = svc
            .get_writer_state(GetWriterStateInput {
                project_id: project_id.clone(),
                branch_id: None,
                at_scene_id: Some(scene_id),
                format: None,
                budget_tokens: None,
                include_subjects: Some(false),
                include_recent_activity: Some(false),
                recent_activity_limit: None,
            })
            .await
            .unwrap();
        assert_eq!(
            state
                .open_promises_due_now
                .iter()
                .any(|p| p.narrative_promise_id == fixture.promise_id),
            due
        );

        let context = svc
            .get_scene_context(GetSceneContextInput {
                project_id: project_id.clone(),
                book_number: 1,
                chapter_number,
                chapter_id: None,
                scene_order,
                character_ids: Vec::new(),
                max_character_count: None,
                location_id: location.location_id.clone(),
                format: None,
                budget_tokens: None,
                token_budget: None,
                sections: Some(vec!["narrative_promises_due".into()]),
            })
            .await
            .unwrap();
        assert_eq!(
            context
                .novel
                .narrative_promises_due
                .iter()
                .any(|p| p.narrative_promise_id == fixture.promise_id),
            due
        );
    }
}

#[tokio::test]
async fn promise_scope_legacy_orphaned_scene_keeps_unresolved_history_unknown() {
    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let record = serde_json::json!({
        "id": "promise_event:legacy",
        "previous_status": "planted",
        "status": "paid_off",
        "at": {"book_number": 1, "chapter_number": 1, "scene_order": 2, "note": null},
        "source_scene_id": "scene:missing",
        "recorded_at": "2026-01-01T00:00:00Z"
    });
    for (status_history, state, recorded_status) in [
        (serde_json::json!([record]), "unknown", Value::Null),
        (
            serde_json::json!([{
                "id": "promise_event:legacy_deferral",
                "previous_status": "planted",
                "status": "deferred",
                "at": {"book_number": 1, "chapter_number": 1, "scene_order": 1, "note": null},
                "note": "Leave the ledger missing until the sequel.",
                "recorded_at": "2025-12-31T00:00:00Z"
            }, record]),
            "deferred",
            Value::String("deferred".into()),
        ),
    ] {
        let promise_id = fixture.promise_id.clone();
        svc.repository()
            .pool()
            .write(move |conn| {
                conn.execute(
                    "UPDATE narrative_promise SET status = 'paid_off', status_history = ?1 WHERE id = ?2",
                    rusqlite::params![status_history.to_string(), promise_id],
                )
            })
            .await
            .unwrap();
        let review = serde_json::to_value(
            svc.prepare_book_review(input(&fixture.project))
                .await
                .unwrap(),
        )
        .unwrap();
        let promise = review["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["promise_id"] == fixture.promise_id)
            .unwrap();
        assert_eq!(promise["state"], state, "{promise}");
        assert_eq!(promise["recorded_status"], recorded_status, "{promise}");
        assert!(
            !promise["evidence"]
                .as_array()
                .unwrap()
                .iter()
                .any(|evidence| evidence["scene_id"] == "scene:missing")
        );
    }
}

#[tokio::test]
async fn book_review_gaps_keep_payoff_evidence_unverified() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Ending gap probe").await;
    let id = &project.project_id;
    publication_plan(&svc, id, 1, 1, &[1]).await;
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
    publication_plan(&svc, id, 1, 2, &[1, 2]).await;
    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: id.clone(),
            book_number: 1,
            chapter_number: 2,
            scene_order: 1,
            full_text: PUBLICATION_SECOND_PROSE.into(),
            summary: "Keeper delivers the proof.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    publication_plan(&svc, id, 1, 3, &[1]).await;
    publication_draft(&svc, id, 1, 3, 1, PUBLICATION_PROSE).await;
    let placement = |chapter_number, scene_order| StoryPlacement {
        book_number: 1,
        chapter_number,
        scene_order,
        note: None,
    };
    let record = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: id.clone(),
            promise_type: "mystery".into(),
            description: "The keeper's proof".into(),
            planted_at: placement(1, Some(1)),
            planned_payoff: Some(placement(2, Some(1))),
            notes: vec![],
        })
        .await
        .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: record.narrative_promise_id.clone(),
        status: "paid_off".into(),
        source_scene_id: Some(saved.scene_id.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let deadline = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: id.clone(),
            promise_type: "mystery".into(),
            description: "The absent last page".into(),
            planted_at: placement(1, Some(1)),
            planned_payoff: Some(placement(2, None)),
            notes: vec![],
        })
        .await
        .unwrap();
    let read = || async {
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap()
    };
    let control = read().await;
    let promised = |out: &Value, id: &str| {
        out["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["promise_id"] == id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        promised(&control, &record.narrative_promise_id)["state"],
        "resolved"
    );
    assert_eq!(item(&control, "scene", 2, Some(2))["state"], "missing");
    assert_eq!(item(&control, "chapter", 2, None)["state"], "partial_prose");

    let scene_id = saved.scene_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE scene SET full_text = 'placeholder' WHERE id = ?1",
                [&scene_id],
            )
        })
        .await
        .unwrap();
    let out = read().await;
    let payoff = promised(&out, &record.narrative_promise_id);
    let deadline = promised(&out, &deadline.narrative_promise_id);
    assert_eq!(item(&out, "scene", 2, Some(1))["state"], "unreadable");
    assert_ne!(out["source_snapshot_hash"], control["source_snapshot_hash"]);
    assert_eq!(
        (payoff["state"].as_str(), deadline["state"].as_str()),
        (Some("unknown"), Some("unknown")),
        "unreadable payoff and chapter deadline with missing slots: {payoff} {deadline}"
    );
    assert_eq!(payoff["recorded_status"], "paid_off");
    let evidence = payoff["evidence"].as_array().unwrap();
    let event = evidence
        .iter()
        .find(|item| item["role"] == "status_event")
        .unwrap();
    assert_eq!(event["scene_id"], saved.scene_id);
    assert!(event["text_sha256"].is_null());
    assert!(
        !out["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(|item| item["advisory_kind"] == "unresolved_promise")
    );
    publication_draft(&svc, id, 1, 2, 1, PUBLICATION_SECOND_PROSE).await;
    publication_draft(&svc, id, 1, 2, 2, PUBLICATION_PROSE).await;
    let complete = read().await;
    assert!(
        complete["entries"]
            .as_array()
            .unwrap()
            .iter()
            .any(
                |item| item["advisory_kind"] == "unresolved_promise" && item["chapter_number"] == 2
            )
    );
}

#[tokio::test]
async fn book_review_recognizes_quoted_openings_with_distinct_followups() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Quoted opening probe").await;
    let refrain = "“Let the dead rest.”";
    let first = format!("{refrain} {PUBLICATION_PROSE}");
    let second = format!("{refrain} {PUBLICATION_SECOND_PROSE}");
    let near_miss = format!("Marva disagreed. {refrain} {PUBLICATION_PROSE}");
    for (chapter, text) in [(1, &first), (2, &second), (3, &near_miss)] {
        publication_plan(&svc, &project.project_id, 1, chapter, &[1]).await;
        publication_draft(&svc, &project.project_id, 1, chapter, 1, text).await;
    }
    let out =
        serde_json::to_value(svc.prepare_book_review(input(&project)).await.unwrap()).unwrap();
    let finding = out["entries"]
        .as_array()
        .unwrap()
        .iter()
        .find(|entry| {
            entry["advisory_kind"] == "repeated_device"
                && entry["evidence"][0]["role"] == "opening"
                && entry["evidence"][0]["excerpt"] == refrain
        })
        .expect("opening sentence in quotes should be a repeated opening");
    assert_eq!(finding["evidence_total"], 2);
    for (index, (reference, text)) in finding["evidence"]
        .as_array()
        .unwrap()
        .iter()
        .zip([first, second])
        .enumerate()
    {
        assert_eq!(reference["chapter_number"], index + 1);
        let start = reference["start_byte"].as_u64().unwrap() as usize;
        let end = reference["end_byte"].as_u64().unwrap() as usize;
        assert_eq!(start, 0);
        assert_eq!(&text[start..end], refrain);
    }
}

#[tokio::test]
async fn book_review_foreign_correction_preserves_local_deferral() {
    let (_tmp, svc) = fresh_service_local().await;
    let project = publication_project(&svc, "Independent endings").await;
    let id = &project.project_id;
    publication_plan(&svc, id, 1, 1, &[1, 2]).await;
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
    publication_draft(&svc, id, 1, 1, 2, PUBLICATION_SECOND_PROSE).await;
    let at = |scene_order| StoryPlacement {
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(scene_order),
        note: None,
    };
    let promise = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: id.clone(),
            promise_type: "mystery".into(),
            description: "The sealed chamber".into(),
            planted_at: at(1),
            planned_payoff: Some(at(2)),
            notes: vec![],
        })
        .await
        .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: promise.narrative_promise_id.clone(),
        status: "deferred".into(),
        at: Some(at(1)),
        note: Some("Main keeps the chamber closed until the sequel.".into()),
        ..Default::default()
    })
    .await
    .unwrap();

    let parent_event_id = svc
        .repository()
        .get_narrative_promise(&promise.narrative_promise_id)
        .await
        .unwrap()
        .status_history[0]
        .id
        .clone();
    let state = |branch_id| async {
        let out = serde_json::to_value(
            svc.prepare_book_review(PrepareBookReviewInput {
                branch_id,
                ..input(&project)
            })
            .await
            .unwrap(),
        )
        .unwrap();
        out["entries"]
            .as_array()
            .unwrap()
            .iter()
            .find(|row| row["promise_id"] == promise.narrative_promise_id)
            .unwrap()
            .clone()
    };
    assert_eq!(
        state(Some(project.branch_id.clone())).await["state"],
        "deferred"
    );

    let alternate = svc
        .create_branch(CreateBranchInput {
            project_id: id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "A resolved alternative".into(),
            branch_type: "alternative".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: id.clone(),
        branch_id: alternate.branch_id,
    })
    .await
    .unwrap();
    publication_draft(&svc, id, 1, 1, 1, PUBLICATION_PROSE).await;
    let ending = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: PUBLICATION_SECOND_PROSE.into(),
            summary: "The chamber opens.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: promise.narrative_promise_id.clone(),
        status: "paid_off".into(),
        source_scene_id: Some(ending.scene_id),
        replaces_event_id: Some(parent_event_id),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(state(None).await["state"], "resolved");
    let main = state(Some(project.branch_id.clone())).await;
    assert_eq!(
        main["state"], "deferred",
        "a visible deferral remains in force: {main}"
    );
    assert_eq!(main["recorded_status"], "deferred");
    assert_eq!(
        main["note"],
        "Main keeps the chamber closed until the sequel."
    );
}

#[tokio::test]
async fn t42_writer_and_memory_keep_only_established_legacy_promise_status() {
    use spindle_core::memory::{ThreadRetrievalPolicyV1, ThreadUrgencyV1};
    use spindle_core::models::{CreateLocationInput, GetSceneContextInput, GetWriterStateInput};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let location = svc
        .create_location(CreateLocationInput {
            project_id: project.project_id.clone(),
            name: "The old quay".into(),
            kind: "harbor".into(),
            realm: None,
            summary: "A landing for ferries.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();
    let orphan = serde_json::json!({
        "id": "promise_event:legacy_missing_source",
        "previous_status": "planted",
        "status": "paid_off",
        "at": {"book_number": 1, "chapter_number": 1, "scene_order": 2},
        "source_scene_id": "scene:missing",
        "recorded_at": "2025-12-31T00:00:00Z"
    });
    let prior = serde_json::json!({
        "id": "promise_event:legacy_known_reinforcement",
        "previous_status": "planted",
        "status": "reinforced",
        "at": {"book_number": 1, "chapter_number": 1, "scene_order": 1},
        "recorded_at": "2025-12-30T00:00:00Z"
    });
    let mut actual = Vec::new();
    for history in [
        serde_json::json!([prior, orphan]),
        serde_json::json!([orphan]),
    ] {
        let promise_id = fixture.promise_id.clone();
        svc.repository().pool().write(move |conn| {
            conn.execute(
                "UPDATE narrative_promise SET status = 'paid_off', status_history = ?1 WHERE id = ?2",
                rusqlite::params![history.to_string(), promise_id],
            )
        }).await.unwrap();

        let writer = svc
            .get_writer_state(GetWriterStateInput {
                project_id: project.project_id.clone(),
                branch_id: Some(project.branch_id.clone()),
                at_scene_id: Some(fixture.scene_id.clone()),
                format: None,
                budget_tokens: None,
                include_subjects: Some(false),
                include_recent_activity: Some(false),
                recent_activity_limit: None,
            })
            .await
            .unwrap();
        let writer_status = writer
            .open_promises_due_now
            .iter()
            .find(|row| row.narrative_promise_id == fixture.promise_id)
            .map(|row| row.status.clone());

        let context = svc
            .get_scene_context(GetSceneContextInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 2,
                character_ids: Vec::new(),
                max_character_count: None,
                location_id: location.location_id.clone(),
                format: None,
                budget_tokens: None,
                token_budget: None,
                sections: Some(vec!["narrative_promises_due".into()]),
            })
            .await
            .unwrap();
        let drafting_cue = context
            .novel
            .narrative_promises_due
            .iter()
            .find(|row| row.narrative_promise_id == fixture.promise_id)
            .map(|row| row.status.clone());

        let memory = svc
            .retrieve_open_threads_layered(
                &project.project_id,
                &project.branch_id,
                &StoryPlacement {
                    book_number: 1,
                    chapter_number: 1,
                    scene_order: Some(2),
                    note: None,
                },
                &Default::default(),
                &ThreadRetrievalPolicyV1 {
                    max_total: 5,
                    page_offset: 0,
                    class_quotas: Default::default(),
                },
            )
            .await
            .unwrap();
        let urgency = memory
            .selected
            .iter()
            .find(|row| row.thread_id == fixture.promise_id)
            .map(|row| row.urgency);
        svc.rebuild_layered_memory(&project.project_id, &project.branch_id)
            .await
            .unwrap();
        let scene_memory = svc
            .repository()
            .list_layered_memory(&project.project_id, &project.branch_id)
            .await
            .unwrap()
            .into_iter()
            .find(|summary| summary.scope_key == format!("scene:{}", fixture.scene_id))
            .unwrap();
        let open_memory_thread = scene_memory.thread_ids.contains(&fixture.promise_id);
        actual.push((writer_status, drafting_cue, urgency, open_memory_thread));
    }
    assert_eq!(
        actual,
        [
            (
                Some("reinforced".to_owned()),
                Some("reinforced".to_owned()),
                Some(ThreadUrgencyV1::DueSoon),
                true
            ),
            (None, None, None, false),
        ]
    );
}

#[tokio::test]
async fn promise_promotion_backfill_does_not_publish_child_abandonment_on_main_or_sibling() {
    use spindle_core::canon::{CanonCursorV1, CanonTier, PromiseThreadStatus};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project_id = &fixture.project.project_id;
    let main = &fixture.project.branch_id;
    let child = promise_scope_branch(&svc, project_id, main, "Canon abandoned branch").await;
    let sibling = promise_scope_branch(&svc, project_id, main, "Canon untouched sibling").await;
    let grandchild =
        promise_scope_branch(&svc, project_id, &child, "Canon abandoned descendant").await;
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "abandoned".into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: None,
            note: None,
        }),
        note: Some("The question is intentionally left open on this branch.".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    for (branch, expected) in [
        (main, "planted"),
        (&sibling, "planted"),
        (&child, "abandoned"),
        (&grandchild, "abandoned"),
    ] {
        let rows = svc
            .repository()
            .list_narrative_promises_by_project_and_branch(project_id, branch)
            .await
            .unwrap();
        let promise = rows
            .iter()
            .find(|row| row.id == fixture.promise_id)
            .unwrap();
        assert_eq!(promise.status, expected, "legacy status on {branch}");
    }

    svc.backfill_project_canon(project_id).await.unwrap();
    let mut actual = Vec::new();
    for branch in [main, &sibling, &child, &grandchild] {
        let view = svc
            .canon_state_at(
                project_id,
                branch,
                CanonCursorV1::unbounded(),
                CanonTier::Ratified,
                None,
            )
            .await
            .unwrap();
        actual.push(view.open_threads[&fixture.promise_id].status);
    }
    assert_eq!(
        actual,
        [
            PromiseThreadStatus::Planted,
            PromiseThreadStatus::Planted,
            PromiseThreadStatus::Abandoned,
            PromiseThreadStatus::Abandoned
        ],
        "ratified thread status on main, sibling, child, descendant",
    );
}

#[tokio::test]
async fn promise_promotion_select_alternative_preserves_child_local_and_inherited_abandonment() {
    use spindle_core::models::SelectAlternativeInput;

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project_id = &fixture.project.project_id;
    let main = &fixture.project.branch_id;
    let child = promise_scope_branch(&svc, project_id, main, "Promote planned closure").await;
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    let local = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: project_id.clone(),
            promise_type: "mystery".into(),
            description: "A seal on the alternate ledger's final page.".into(),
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
        .unwrap();

    let ids = [&fixture.promise_id, &local.narrative_promise_id];
    for id in ids {
        svc.update_promise_status(UpdatePromiseStatusInput {
            narrative_promise_id: id.clone(),
            status: "abandoned".into(),
            at: Some(StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: None,
                note: None,
            }),
            note: Some("Keep this question unanswered at the ending.".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    }

    async fn projected_statuses(
        svc: &SqliteSpindleService,
        project_id: &str,
        branch: &str,
        ids: [&String; 2],
    ) -> Vec<(String, usize)> {
        let rows = svc
            .repository()
            .list_narrative_promises_by_project_and_branch(project_id, branch)
            .await
            .unwrap();
        ids.iter()
            .map(|id| {
                let row = rows.iter().find(|row| row.id == id.as_str()).unwrap();
                (row.status.clone(), row.status_history.len())
            })
            .collect()
    }
    let expected = vec![("abandoned".into(), 1), ("abandoned".into(), 1)];
    assert_eq!(
        projected_statuses(&svc, project_id, &child, ids).await,
        expected
    );
    let promotion = svc
        .select_alternative(SelectAlternativeInput {
            project_id: project_id.clone(),
            branch_id: child,
        })
        .await
        .unwrap();
    assert_eq!(promotion.target_branch_id, *main);
    assert_eq!(
        projected_statuses(&svc, project_id, main, ids).await,
        expected
    );
}

#[tokio::test]
async fn promise_promotion_rebinds_payoff_evidence_to_the_accepted_scene() {
    use spindle_core::canon::CanonCutoverModeV1;

    for mode in [CanonCutoverModeV1::Legacy, CanonCutoverModeV1::DualWrite] {
        assert_payoff_promotion_after_restore(mode).await;
    }
}

async fn assert_payoff_promotion_after_restore(mode: spindle_core::canon::CanonCutoverModeV1) {
    use spindle_core::{canon::CanonCutoverModeV1, models::SelectAlternativeInput};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    if mode == CanonCutoverModeV1::DualWrite {
        svc.backfill_project_canon(&project.project_id)
            .await
            .unwrap();
        svc.set_canon_cutover_mode(&project.project_id, mode, "restored payoff test")
            .await
            .unwrap();
    }
    publication_plan(&svc, &project.project_id, 1, 1, &[1, 2, 3]).await;
    let child = promise_scope_branch(
        &svc,
        &project.project_id,
        &project.branch_id,
        "Ledger payoff",
    )
    .await;
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    let prose = "The keeper knelt in the lamp glow and lifted the runner from the cedar chest. Mira recognized her mother’s ledger by the red stitching, and she held it against her chest while the keeper told her where he had hidden it.";
    let child_scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 3,
            full_text: prose.into(),
            summary: "The ledger is recovered.".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .scene_id;
    fixture
        .record(&svc, 1, Some(3), Some(child_scene.clone()))
        .await;
    let saved = save_payoff_checkpoint(&svc, &fixture).await;
    let changed = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 3,
            full_text: PUBLICATION_PROSE.into(),
            summary: "The keeper looks elsewhere.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(changed.scene_id, child_scene);
    restore_payoff_checkpoint(&svc, &fixture, saved).await;

    for _ in 0..2 {
        svc.select_alternative(SelectAlternativeInput {
            project_id: project.project_id.clone(),
            branch_id: child.clone(),
        })
        .await
        .unwrap();
    }
    let target = svc
        .repository()
        .list_scenes_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap()
        .into_iter()
        .find(|scene| scene.scene_order == 3)
        .unwrap();
    assert_ne!(target.id, child_scene);
    let journal = svc
        .repository()
        .list_narrative_promises_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == fixture.promise_id)
        .unwrap()
        .status_history;
    assert_eq!(
        journal.len(),
        1,
        "repeating a successful selection is idempotent"
    );
    assert_eq!(
        journal[0].source_branch_id.as_deref(),
        Some(project.branch_id.as_str())
    );

    let (promise, event) = fixture.review(&svc).await;
    assert_eq!(promise["state"], "resolved");
    assert_eq!(event["scene_id"], target.id);
    assert_eq!(
        event["text_sha256"],
        spindle_core::canon::exact_text_sha256(prose)
    );

    if mode == CanonCutoverModeV1::DualWrite {
        for (branch, scene_id) in [(&project.branch_id, &target.id), (&child, &child_scene)] {
            let rows = svc
                .list_canon_events_for_lineage(&project.project_id, branch)
                .await
                .unwrap();
            let mut payoffs = rows.iter().filter(|event| {
                event.branch_id == *branch
                    && event.resolved_subject_id() == Some(fixture.promise_id.as_str())
                    && event.predicate == "promise"
                    && event.operation == "payoff"
            });
            assert_eq!(payoffs.next().unwrap().scene_id.as_ref(), Some(scene_id));
            assert!(payoffs.next().is_none(), "promotion publishes one payoff");
        }
        return;
    }

    for _ in 0..2 {
        svc.backfill_project_canon(&project.project_id)
            .await
            .unwrap();
        for (branch, scene_id) in [(&project.branch_id, &target.id), (&child, &child_scene)] {
            let thread = ratified_promise(&svc, &fixture, branch).await;
            assert_eq!(
                thread.status,
                spindle_core::canon::PromiseThreadStatus::PaidOff
            );
            assert_eq!(
                thread.transitions.len(),
                2,
                "planting plus a single payoff on {branch}"
            );
            let recorded = svc
                .list_canon_events_for_lineage(&project.project_id, branch)
                .await
                .unwrap();
            let closure = recorded
                .iter()
                .find(|event| event.event_id == *thread.source_event_ids.last().unwrap())
                .unwrap();
            assert_eq!(closure.scene_id.as_ref(), Some(scene_id));
        }
    }
}

async fn ratified_promise(
    svc: &SqliteSpindleService,
    fixture: &PayoffReviewFixture,
    branch: &str,
) -> spindle_core::canon::ProjectedThreadV1 {
    use spindle_core::canon::{CanonCursorV1, CanonTier};

    svc.canon_state_at(
        &fixture.project.project_id,
        branch,
        CanonCursorV1::unbounded(),
        CanonTier::Ratified,
        None,
    )
    .await
    .unwrap()
    .open_threads[&fixture.promise_id]
        .clone()
}

#[tokio::test]
async fn promise_promotion_backfill_reuses_an_already_mirrored_child_decision() {
    use spindle_core::canon::{CanonCutoverModeV1, PromiseThreadStatus};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let child = promise_scope_branch(
        &svc,
        &project.project_id,
        &project.branch_id,
        "Mirrored withdrawal",
    )
    .await;
    let sibling = promise_scope_branch(
        &svc,
        &project.project_id,
        &project.branch_id,
        "Sibling ledger",
    )
    .await;
    svc.backfill_project_canon(&project.project_id)
        .await
        .unwrap();
    svc.set_canon_cutover_mode(
        &project.project_id,
        CanonCutoverModeV1::DualWrite,
        "promise test",
    )
    .await
    .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "reinforced".into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(2),
            note: None,
        }),
        note: Some("The child finds a clue to the ledger.".into()),
        ..Default::default()
    })
    .await
    .unwrap();

    let initial = ratified_promise(&svc, &fixture, &child).await;
    assert_eq!(initial.status, PromiseThreadStatus::Reinforced);
    assert_eq!(initial.transitions.len(), 2);
    for _ in 0..2 {
        svc.backfill_project_canon(&project.project_id)
            .await
            .unwrap();
        let current = ratified_promise(&svc, &fixture, &child).await;
        assert_eq!(current.status, initial.status);
        assert_eq!(
            current.source_event_ids, initial.source_event_ids,
            "backfill must preserve mirrored event identity"
        );
        for branch in [&project.branch_id, &sibling] {
            assert_eq!(
                ratified_promise(&svc, &fixture, branch).await.status,
                PromiseThreadStatus::Planted
            );
        }
    }

    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "abandoned".into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: None,
            note: None,
        }),
        note: Some("Leave this ledger for a later story.".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    assert_eq!(
        ratified_promise(&svc, &fixture, &child).await.status,
        PromiseThreadStatus::Reinforced
    );
    svc.backfill_project_canon(&project.project_id)
        .await
        .unwrap();
    assert_eq!(
        ratified_promise(&svc, &fixture, &child)
            .await
            .source_event_ids,
        initial.source_event_ids,
        "backfill must preserve the policy tier of a staged closure"
    );
}

#[tokio::test]
async fn promise_promotion_holds_back_conflicted_and_unselected_evidence() {
    use spindle_core::models::{MergeBranchInput, SelectAlternativeInput};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let child = promise_scope_branch(
        &svc,
        &project.project_id,
        &project.branch_id,
        "Ledger conflict",
    )
    .await;
    let sibling = promise_scope_branch(
        &svc,
        &project.project_id,
        &project.branch_id,
        "Discarded ledger",
    )
    .await;
    let switch = |branch: &String| {
        svc.switch_branch(SwitchBranchInput {
            project_id: project.project_id.clone(),
            branch_id: branch.clone(),
        })
    };
    switch(&sibling).await.unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "abandoned".into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: None,
            note: None,
        }),
        note: Some("Discard this ending.".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    switch(&child).await.unwrap();
    let scene = PayoffReviewFixture::save_ending(
        &svc,
        project,
        "The child finds the ledger.",
        "Child payoff.",
    )
    .await;
    fixture.record(&svc, 1, Some(2), Some(scene)).await;
    switch(&project.branch_id).await.unwrap();
    PayoffReviewFixture::save_ending(
        &svc,
        project,
        "The keeper sees an empty chest.",
        "Main revision.",
    )
    .await;

    assert!(
        svc.select_alternative(SelectAlternativeInput {
            project_id: project.project_id.clone(),
            branch_id: child.clone(),
        })
        .await
        .is_err()
    );
    let output = svc
        .merge_branch(MergeBranchInput {
            project_id: project.project_id.clone(),
            source_branch_id: child,
            target_branch_id: Some(project.branch_id.clone()),
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(output.has_conflicts);
    let main = svc
        .repository()
        .list_narrative_promises_by_project_and_branch(&project.project_id, &project.branch_id)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.id == fixture.promise_id)
        .unwrap();
    assert_eq!(main.status, "planted");
    assert!(main.status_history.is_empty());
}

#[tokio::test]
async fn promise_promotion_backfill_keeps_a_child_correction_local_to_its_lineage() {
    use spindle_core::canon::PromiseThreadStatus;

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let child = promise_scope_branch(
        &svc,
        &project.project_id,
        &project.branch_id,
        "Ledger correction",
    )
    .await;
    let sibling = promise_scope_branch(
        &svc,
        &project.project_id,
        &project.branch_id,
        "Unchanged ledger",
    )
    .await;
    let at = |scene_order| StoryPlacement {
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(scene_order),
        note: None,
    };
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "reinforced".into(),
        at: Some(at(2)),
        ..Default::default()
    })
    .await
    .unwrap();
    let original = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap()
        .status_history[0]
        .id
        .clone();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "abandoned".into(),
        at: Some(at(1)),
        replaces_event_id: Some(original),
        note: Some("Record the abandonment at the earlier decision.".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    for _ in 0..2 {
        svc.backfill_project_canon(&project.project_id)
            .await
            .unwrap();
        for (branch, expected) in [
            (&project.branch_id, PromiseThreadStatus::Reinforced),
            (&sibling, PromiseThreadStatus::Reinforced),
            (&child, PromiseThreadStatus::Abandoned),
        ] {
            let thread = ratified_promise(&svc, &fixture, branch).await;
            assert_eq!(thread.status, expected);
            assert_eq!(
                thread.transitions.len(),
                2,
                "only planting and the branch's effective decision are visible"
            );
        }
    }
}

async fn dual_write_promise_alternative(
    svc: &SqliteSpindleService,
    fixture: &PayoffReviewFixture,
    status: &str,
) -> String {
    use spindle_core::canon::CanonCutoverModeV1;

    let project = &fixture.project;
    let child = promise_scope_branch(
        svc,
        &project.project_id,
        &project.branch_id,
        "Mirrored alternative",
    )
    .await;
    svc.backfill_project_canon(&project.project_id)
        .await
        .unwrap();
    svc.set_canon_cutover_mode(
        &project.project_id,
        CanonCutoverModeV1::DualWrite,
        "test mirrored promotion",
    )
    .await
    .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: status.into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(2),
            note: None,
        }),
        note: Some("The ledger decision is accepted in this version.".into()),
        ..Default::default()
    })
    .await
    .unwrap();
    child
}

#[tokio::test]
async fn promise_promotion_immediately_mirrors_ratified_updates_and_rolls_back_on_failed_selection()
{
    use spindle_core::{canon::PromiseThreadStatus, models::SelectAlternativeInput};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let child = dual_write_promise_alternative(&svc, &fixture, "reinforced").await;
    let input = SelectAlternativeInput {
        project_id: project.project_id.clone(),
        branch_id: child.clone(),
    };
    svc.repository().pool().write(|conn| conn.execute_batch(
        "CREATE TRIGGER refuse_promise_promotion BEFORE UPDATE OF active_branch_id ON project BEGIN SELECT RAISE(IGNORE); END",
    )).await.unwrap();
    assert!(svc.select_alternative(input.clone()).await.is_err());
    assert_eq!(
        ratified_promise(&svc, &fixture, &project.branch_id)
            .await
            .status,
        PromiseThreadStatus::Planted
    );
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER refuse_promise_promotion"))
        .await
        .unwrap();

    svc.select_alternative(input.clone()).await.unwrap();
    let target = ratified_promise(&svc, &fixture, &project.branch_id).await;
    assert_eq!(target.status, PromiseThreadStatus::Reinforced);
    assert_eq!(target.transitions.len(), 2);
    assert_eq!(
        ratified_promise(&svc, &fixture, &child)
            .await
            .transitions
            .len(),
        2
    );
    svc.select_alternative(input).await.unwrap();
    svc.backfill_project_canon(&project.project_id)
        .await
        .unwrap();
    assert_eq!(
        ratified_promise(&svc, &fixture, &project.branch_id).await,
        target
    );
}

#[tokio::test]
async fn promise_promotion_mirrors_a_staged_closure_without_ratifying_it() {
    use spindle_core::{
        canon::{CanonCursorV1, CanonTier, PromiseThreadStatus},
        models::MergeBranchInput,
    };

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let child = dual_write_promise_alternative(&svc, &fixture, "abandoned").await;
    let merged = svc
        .merge_branch(MergeBranchInput {
            project_id: project.project_id.clone(),
            source_branch_id: child,
            target_branch_id: Some(project.branch_id.clone()),
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(!merged.has_conflicts);
    let provisional = async || {
        svc.canon_state_at(
            &project.project_id,
            &project.branch_id,
            CanonCursorV1::unbounded(),
            CanonTier::Provisional,
            None,
        )
        .await
        .unwrap()
        .open_threads[&fixture.promise_id]
            .clone()
    };
    let before = provisional().await;
    assert_eq!(before.status, PromiseThreadStatus::Abandoned);
    assert_eq!(before.transitions.len(), 2);
    assert_eq!(
        ratified_promise(&svc, &fixture, &project.branch_id)
            .await
            .status,
        PromiseThreadStatus::Planted
    );
    svc.backfill_project_canon(&project.project_id)
        .await
        .unwrap();
    assert_eq!(provisional().await, before);
    assert_eq!(
        ratified_promise(&svc, &fixture, &project.branch_id)
            .await
            .status,
        PromiseThreadStatus::Planted
    );
}

#[tokio::test]
async fn promise_canon_chapter_only_decision_keeps_its_cursor_after_promotion() {
    use spindle_core::canon::{
        CanonCursorV1, CanonCutoverModeV1, CanonPositionV1, CanonTier, PromiseOperation,
        PromiseThreadStatus,
    };
    use spindle_core::models::SelectAlternativeInput;

    let mut observed = Vec::new();
    for dual_write in [false, true] {
        let (_tmp, svc) = fresh_service_local().await;
        let fixture = PayoffReviewFixture::new(&svc).await;
        let project = &fixture.project;
        let child = promise_scope_branch(
            &svc,
            &project.project_id,
            &project.branch_id,
            "Chapter-level decision",
        )
        .await;
        if dual_write {
            svc.backfill_project_canon(&project.project_id)
                .await
                .unwrap();
            svc.set_canon_cutover_mode(
                &project.project_id,
                CanonCutoverModeV1::DualWrite,
                "test chapter position",
            )
            .await
            .unwrap();
        }
        svc.switch_branch(SwitchBranchInput {
            project_id: project.project_id.clone(),
            branch_id: child.clone(),
        })
        .await
        .unwrap();
        svc.update_promise_status(UpdatePromiseStatusInput {
            narrative_promise_id: fixture.promise_id.clone(),
            status: "reinforced".into(),
            at: Some(StoryPlacement {
                book_number: 1,
                chapter_number: 2,
                scene_order: None,
                note: None,
            }),
            ..Default::default()
        })
        .await
        .unwrap();
        svc.select_alternative(SelectAlternativeInput {
            project_id: project.project_id.clone(),
            branch_id: child.clone(),
        })
        .await
        .unwrap();
        let legacy = svc
            .repository()
            .list_narrative_promises_by_project_and_branch(&project.project_id, &project.branch_id)
            .await
            .unwrap()
            .into_iter()
            .find(|row| row.id == fixture.promise_id)
            .unwrap();
        assert_eq!(legacy.status, "reinforced");
        assert_eq!(
            legacy.status_history[0].at.as_ref().unwrap().scene_order,
            None
        );

        for backfill in if dual_write {
            vec![false, true]
        } else {
            vec![true]
        } {
            if backfill {
                svc.backfill_project_canon(&project.project_id)
                    .await
                    .unwrap();
            }
            for branch in [&project.branch_id, &child] {
                let early = svc
                    .canon_state_at(
                        &project.project_id,
                        branch,
                        CanonCursorV1::at_scene(CanonPositionV1::new(1, 2, 1).unwrap()),
                        CanonTier::Ratified,
                        None,
                    )
                    .await
                    .unwrap();
                let later = svc
                    .canon_state_at(
                        &project.project_id,
                        branch,
                        CanonCursorV1::at_scene(CanonPositionV1::new(1, 3, 1).unwrap()),
                        CanonTier::Ratified,
                        None,
                    )
                    .await
                    .unwrap();
                let early = &early.open_threads[&fixture.promise_id];
                let later = &later.open_threads[&fixture.promise_id];
                let position = later
                    .transitions
                    .iter()
                    .find(|step| step.operation == PromiseOperation::Reinforce)
                    .and_then(|step| step.position);
                let outcome = (
                    early.status,
                    early.transitions.len(),
                    later.status,
                    later.transitions.len(),
                    position,
                );
                eprintln!(
                    "dual_write={dual_write} backfill={backfill} target={} {outcome:?}",
                    branch == &project.branch_id
                );
                observed.push(outcome);
            }
        }
    }
    assert_eq!(
        observed,
        vec![
            (
                PromiseThreadStatus::Planted,
                1,
                PromiseThreadStatus::Reinforced,
                2,
                Some(CanonPositionV1::new(1, 2, 999).unwrap()),
            );
            6
        ]
    );
}

#[tokio::test]
async fn promise_canon_backfill_keeps_payoff_proof_on_the_recorded_prose() {
    use spindle_core::canon::PromiseThreadStatus;

    let mut observed = Vec::new();
    for (rewrite, restore) in [(false, false), (true, false), (true, true)] {
        let (_tmp, svc) = fresh_service_local().await;
        let fixture = PayoffReviewFixture::new(&svc).await;
        fixture
            .record(&svc, 1, Some(2), Some(fixture.scene_id.clone()))
            .await;
        let saved = save_payoff_checkpoint(&svc, &fixture).await;
        let before = svc
            .repository()
            .get_narrative_promise(&fixture.promise_id)
            .await
            .unwrap()
            .status_history;
        if rewrite {
            let rewritten = PayoffReviewFixture::save_ending(
                &svc, &fixture.project,
                "A tortoiseshell cat squeezed through the laundry window and perched on the folded towels. The floorboards warmed in the afternoon sun while she watched dust float slowly through the room.",
                "A cat naps in the laundry room.",
            ).await;
            assert_eq!(rewritten, fixture.scene_id);
        }
        if restore {
            restore_payoff_checkpoint(&svc, &fixture, saved).await;
        }
        svc.backfill_project_canon(&fixture.project.project_id)
            .await
            .unwrap();
        let thread = ratified_promise(&svc, &fixture, &fixture.project.branch_id).await;
        assert_eq!(thread.status, PromiseThreadStatus::PaidOff);
        let events = svc
            .list_canon_events_for_lineage(&fixture.project.project_id, &fixture.project.branch_id)
            .await
            .unwrap();
        let closure = events
            .iter()
            .find(|e| &e.event_id == thread.source_event_ids.last().unwrap())
            .unwrap();
        assert!(closure.source_revision_id.starts_with(&format!(
            "backfill:{}:journal-event:{}",
            fixture.promise_id, before[0].id
        )));
        let after = svc
            .repository()
            .get_narrative_promise(&fixture.promise_id)
            .await
            .unwrap()
            .status_history;
        assert_eq!(
            serde_json::to_value(after).unwrap(),
            serde_json::to_value(before).unwrap()
        );
        observed.push(closure.scene_id.as_ref() == Some(&fixture.scene_id));
    }
    assert_eq!(observed, [true, false, true]);
}

#[tokio::test]
async fn promise_canon_replays_a_stored_chapter_only_mirror_at_its_recorded_position() {
    use spindle_core::canon::{CanonCursorV1, CanonPositionV1, CanonTier, PromiseThreadStatus};

    let (_tmp, svc) = fresh_service_local().await;
    let fixture = PayoffReviewFixture::new(&svc).await;
    let project = &fixture.project;
    let child = dual_write_promise_alternative(&svc, &fixture, "reinforced").await;
    let journal = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap();
    let previous = &journal.status_history[0];
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: fixture.promise_id.clone(),
        status: "abandoned".into(),
        at: Some(StoryPlacement {
            book_number: 1,
            chapter_number: 2,
            scene_order: None,
            note: None,
        }),
        replaces_event_id: Some(previous.id.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let journal = svc
        .repository()
        .get_narrative_promise(&fixture.promise_id)
        .await
        .unwrap();
    let revision = format!("legacy:{}", journal.status_history[1].id);
    let read_events = || svc.list_canon_events_for_lineage(&project.project_id, &child);

    // Recreate how older builds represented both the assertion and snapshot.
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE canon_event
             SET book_number = NULL, chapter_number = NULL, scene_order = NULL,
                 data = json_set(data, '$.effective_position', NULL)
             WHERE source_revision_id = ?1 OR instr(source_revision_id, ?1 || '#supersedes:') = 1",
                [&revision],
            )
        })
        .await
        .unwrap();

    let stored_events = read_events().await.unwrap();
    let staged = stored_events
        .iter()
        .find(|event| {
            event.resolved_subject_id() == Some(fixture.promise_id.as_str())
                && event.predicate == "promise"
                && event.operation == "abandon"
        })
        .unwrap();
    assert!(staged.effective_position.is_none());
    assert_eq!(staged.tier, CanonTier::Provisional);
    assert!(staged.supersedes_event_id.is_some());

    svc.backfill_project_canon(&project.project_id)
        .await
        .unwrap();
    let state = |slot, tier| {
        svc.canon_state_at(
            &project.project_id,
            &child,
            CanonCursorV1::at_scene(CanonPositionV1::new(1, 2, slot).unwrap()),
            tier,
            None,
        )
    };
    let early = state(998, CanonTier::Provisional).await.unwrap();
    assert_eq!(early.open_threads[&fixture.promise_id].transitions.len(), 1);
    let on_time = state(999, CanonTier::Provisional).await.unwrap();
    let thread = &on_time.open_threads[&fixture.promise_id];
    assert_eq!(thread.status, PromiseThreadStatus::Abandoned);
    assert_eq!(thread.source_event_ids.last(), Some(&staged.event_id));
    assert_eq!(
        state(999, CanonTier::Ratified).await.unwrap().open_threads[&fixture.promise_id].status,
        PromiseThreadStatus::Reinforced
    );
    assert_eq!(
        ratified_promise(&svc, &fixture, &project.branch_id)
            .await
            .status,
        PromiseThreadStatus::Planted
    );
    assert_eq!(
        read_events()
            .await
            .unwrap()
            .iter()
            .find(|event| event.event_id == staged.event_id),
        Some(staged),
        "replay must preserve the original event, decision, tier and correction link",
    );
}
