use super::*;
use spindle_core::models::{
    ImportApplyReviewDecisionsInput, ImportChapterSlice, ImportCorrectionPayload,
    ImportReviewDecisionInput, ImportReviewStatus,
};

#[tokio::test]
async fn applied_structural_correction_reaches_hydrated_chapter() {
    use crate::sqlite::import::slicer::IngestSourcesOptions;
    use crate::sqlite::import::{analyze_structure, ingest_sources};
    use crate::sqlite::import_service::{
        import_hydration_mode_name, import_pass_name, import_progress, import_session_status_name,
    };
    use crate::sqlite::repository::CreateImportSessionParams;
    use spindle_core::models::{
        ImportApplyReviewDecisionsInput, ImportCorrectionPayload, ImportHydrateBibleInput,
        ImportHydrationMode, ImportPassName, ImportReviewDecisionInput, ImportReviewStatus,
        ImportSessionStatus, ImportStatusInput,
    };

    let (tmp, svc) = fresh_service_local().await;
    let source_project = svc
        .create_project(CreateProjectInput {
            name: "Hydration source".into(),
            project_type: "novel".into(),
            genre: "fiction".into(),
            reader_contract: ReaderContract {
                promise: "A story can be continued".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let source_branch = svc
        .repository()
        .get_active_branch(&source_project.project_id)
        .await
        .unwrap();
    let path = tmp.path().join("manuscript.txt");
    std::fs::write(
        &path,
        "Chapter 1\n\nMara opened the gate. Kade waited beyond. They welcomed each other.",
    )
    .unwrap();
    let documents = ingest_sources(&[path], IngestSourcesOptions::new(tmp.path())).unwrap();
    let analysis = analyze_structure(documents);
    let session = svc
        .repository()
        .create_import_session(CreateImportSessionParams {
            project_id: Some(source_project.project_id.clone()),
            target_branch_id: Some(source_branch.id.clone()),
            source_format: None,
            active_pass: import_pass_name(&ImportPassName::StructuralAnalysis),
            progress: serde_json::to_value(import_progress(
                1,
                1,
                analysis.total_segments(),
                analysis.total_segments(),
                0,
                0,
            ))
            .unwrap(),
            session_status: import_session_status_name(&ImportSessionStatus::ReadyToHydrate),
            hydrate_mode: import_hydration_mode_name(&ImportHydrationMode::ExistingProject),
            source_count: 1,
        })
        .await
        .unwrap();
    svc.persist_structural_analysis(&session.id, &source_project.project_id, &analysis)
        .await
        .unwrap();

    let pid = source_project.project_id;
    let structure = svc
        .import_status(ImportStatusInput {
            project_id: pid.clone(),
            session_id: session.id.clone(),
        })
        .await
        .unwrap()
        .structure
        .unwrap();
    let chapter = &structure.chapters[0];
    assert_eq!(chapter.chapter_number, 1);
    let segments = vec![chapter.segment_id.clone()];
    let item = svc
        .repository()
        .create_import_review_item(crate::sqlite::repository::CreateImportReviewItemParams {
            session_id: session.id.clone(),
            pass_name: import_pass_name(&ImportPassName::StructuralAnalysis),
            item_kind: "structure".into(),
            severity: "warning".into(),
            status: "open".into(),
            title: "Chapter number".into(),
            description: "This is the second chapter, not the first.".into(),
            related_segment_ids: segments.clone(),
            related_entity_ids: vec![],
            confidence: None,
            proposed_correction: None,
            resolver_notes: None,
        })
        .await
        .unwrap();
    let decision = svc
        .import_apply_review_decisions(ImportApplyReviewDecisionsInput {
            placement_target: None,
            project_id: pid.clone(),
            session_id: session.id.clone(),
            decisions: vec![ImportReviewDecisionInput {
                review_item_id: item.id,
                resolution: ImportReviewStatus::Applied,
                correction: Some(ImportCorrectionPayload::Structural {
                    chapter_number: Some(2),
                    scene_order: None,
                    pov_character_name: None,
                    segment_ids: segments,
                }),
                resolver_notes: None,
            }],
        })
        .await
        .unwrap();
    assert!(matches!(
        decision.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    let hydrated = svc
        .import_hydrate_bible(ImportHydrateBibleInput {
            operation_key: None,
            project_id: pid.clone(),
            session_id: session.id,
            target_project_id: Some(pid.clone()),
            target_branch_id: Some(source_branch.id.clone()),
            create_project_name: None,
            hydrate_mode: Some(ImportHydrationMode::ExistingProject),
            include_scenes: true,
        })
        .await
        .unwrap();
    assert_eq!(hydrated.report.target_branch_id, source_branch.id);
    let scenes = svc
        .repository()
        .list_scenes_by_project_and_branch(&pid, &source_branch.id)
        .await
        .unwrap();
    assert_eq!(
        scenes.iter().map(|s| s.chapter_number).collect::<Vec<_>>(),
        vec![2],
        "The applied chapter correction must affect imported prose"
    );
}

async fn structural_preview(
    svc: &SqliteSpindleService,
    input: &ImportExtractEntitiesInput,
) -> Vec<ImportChapterSlice> {
    svc.import_status(extraction_status(input))
        .await
        .unwrap()
        .structure
        .unwrap()
        .chapters
}

async fn structural_decision(
    svc: &SqliteSpindleService,
    input: &ImportExtractEntitiesInput,
    segment_ids: Vec<String>,
    chapter_number: Option<i32>,
    scene_order: Option<i32>,
) -> ImportReviewDecisionInput {
    use crate::sqlite::repository::CreateImportReviewItemParams;

    let proposed = ImportCorrectionPayload::Structural {
        chapter_number,
        scene_order,
        pov_character_name: None,
        segment_ids: segment_ids.clone(),
    };
    let review = svc
        .repository()
        .create_import_review_item(CreateImportReviewItemParams {
            session_id: input.session_id.clone(),
            pass_name: "structural_analysis".into(),
            item_kind: "structure".into(),
            severity: "warning".into(),
            status: "open".into(),
            title: "Check manuscript placement".into(),
            description: "Review this source segment's destination.".into(),
            related_segment_ids: segment_ids,
            related_entity_ids: vec![],
            confidence: None,
            proposed_correction: Some(serde_json::to_value(proposed).unwrap()),
            resolver_notes: None,
        })
        .await
        .unwrap();
    ImportReviewDecisionInput {
        review_item_id: review.id,
        resolution: ImportReviewStatus::Applied,
        correction: None,
        resolver_notes: None,
    }
}

fn structural_batch(
    input: &ImportExtractEntitiesInput,
    decisions: Vec<ImportReviewDecisionInput>,
) -> ImportApplyReviewDecisionsInput {
    ImportApplyReviewDecisionsInput {
        placement_target: None,
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
        decisions,
    }
}

#[tokio::test]
async fn structural_preview_projects_an_accepted_proposal_without_relabeling_source() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara opened the gate before the storm.
",
    )
    .await;
    let chapters = structural_preview(&svc, &input).await;
    let source_id = chapters[0].segment_id.clone();
    let decision = structural_decision(&svc, &input, vec![source_id.clone()], Some(2), None).await;
    assert_eq!(structural_preview(&svc, &input).await[0].chapter_number, 1);
    let applied = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap();
    assert!(matches!(
        applied.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let chapters = structural_preview(&reopened, &input).await;
    assert_eq!(
        (&chapters[0].segment_id, chapters[0].chapter_number),
        (&source_id, 2)
    );
    let source = reopened
        .repository()
        .get_import_segment(&source_id)
        .await
        .unwrap();
    assert_eq!(source.chapter_number, Some(1));
}

#[tokio::test]
async fn structural_hydration_reorders_scenes_and_maps_repeated_source_labels() {
    use spindle_core::models::ImportComputeFinalStateInput;
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 1\n\nKade crossed the bridge. Kade heard the wind.\n\n* * *\n\nMara reached the orchard. Mara picked an apple.\n",
    )
    .await;
    let chapters = structural_preview(&svc, &input).await;
    assert_eq!(
        chapters
            .iter()
            .map(|c| c.chapter_number)
            .collect::<Vec<_>>(),
        [1, 1]
    );
    assert_eq!((chapters[0].scenes.len(), chapters[1].scenes.len()), (1, 2));
    let computed = svc
        .import_compute_final_state(ImportComputeFinalStateInput {
            project_id: input.project_id.clone(),
            session_id: input.session_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        (
            computed.resume_snapshot.chapter_number,
            computed.resume_snapshot.scene_order
        ),
        (1, Some(3))
    );

    let chapter_id = &chapters[1].segment_id;
    let first_id = &chapters[1].scenes[0].segment_id;
    let last_id = &chapters[1].scenes[1].segment_id;
    let chapter = structural_decision(&svc, &input, vec![chapter_id.clone()], Some(2), None).await;
    let first = structural_decision(
        &svc,
        &input,
        vec![chapter_id.clone(), first_id.clone()],
        None,
        Some(2),
    )
    .await;
    let last = structural_decision(&svc, &input, vec![last_id.clone()], None, Some(1)).await;
    svc.import_apply_review_decisions(structural_batch(&input, vec![chapter, first, last]))
        .await
        .unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let result = svc.import_hydrate_bible(hydrate.clone()).await.unwrap();
    let branch = &result.report.target_branch_id;
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&input.project_id, branch)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|s| (s.chapter_number, s.scene_order))
            .collect::<Vec<_>>(),
        [(1, 1), (2, 1), (2, 2)]
    );
    for (scene, text) in scenes.iter().zip(["brass lantern", "orchard", "bridge"]) {
        assert!(
            scene.full_text.contains(text),
            "unexpected scene text: {}",
            scene.full_text
        );
    }
    let persisted = reopened
        .repository()
        .list_chapters_by_book_number(&input.project_id, 1)
        .await
        .unwrap();
    assert_eq!(
        persisted
            .iter()
            .map(|c| c.chapter_number)
            .collect::<Vec<_>>(),
        [1, 2]
    );

    let preview = structural_preview(&reopened, &input).await;
    let corrected = &preview[1];
    assert_eq!(
        (&corrected.segment_id, corrected.chapter_number),
        (chapter_id, 2)
    );
    assert_eq!(
        corrected
            .scenes
            .iter()
            .map(|scene| (&scene.segment_id, scene.scene_index))
            .collect::<Vec<_>>(),
        [(last_id, 1), (first_id, 2)],
    );
    let events = reopened
        .repository()
        .list_timeline_events_by_project_and_branch(&input.project_id, branch)
        .await
        .unwrap();
    let continuation = events
        .iter()
        .find(|event| event.event_type == "continuation_point")
        .unwrap();
    assert_eq!(
        (
            continuation.placement.chapter_number,
            continuation.placement.scene_order
        ),
        (2, Some(2))
    );
    assert!(
        continuation
            .summary
            .starts_with("Resume after book 1, chapter 2, scene 2.")
    );
    let before = hydration_storage_snapshot(&reopened, &input).await;
    let retried = reopened.import_hydrate_bible(hydrate).await.unwrap();
    assert_eq!(
        serde_json::to_value(retried).unwrap(),
        serde_json::to_value(&result).unwrap()
    );
    drop(reopened);
    let after_retry = reopen_extraction(&tmp).await;
    assert_eq!(
        hydration_storage_snapshot(&after_retry, &input).await,
        before
    );
    let events_after_retry = after_retry
        .repository()
        .list_timeline_events_by_project_and_branch(&input.project_id, branch)
        .await
        .unwrap();
    assert_eq!(events_after_retry.len(), 1);
    assert_eq!(events_after_retry[0].id, continuation.id);
}

#[tokio::test]
async fn structural_review_rejects_a_bad_batch_without_applied_items() {
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara watched the wind.\n").await;
    let chapters = structural_preview(&svc, &input).await;
    let id = chapters[0].segment_id.clone();
    let scene = chapters[0].scenes[0].segment_id.clone();
    let first = structural_decision(&svc, &input, vec![id.clone()], Some(2), None).await;
    let second = structural_decision(&svc, &input, vec![scene.clone()], None, Some(2)).await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    for correction in [
        ImportCorrectionPayload::Structural {
            chapter_number: None,
            scene_order: Some(2),
            pov_character_name: None,
            segment_ids: vec![],
        },
        ImportCorrectionPayload::Structural {
            chapter_number: None,
            scene_order: Some(2),
            pov_character_name: None,
            segment_ids: vec![scene.clone(), scene.clone()],
        },
        ImportCorrectionPayload::Structural {
            chapter_number: None,
            scene_order: Some(2),
            pov_character_name: None,
            segment_ids: vec![id.clone()],
        },
        ImportCorrectionPayload::Structural {
            chapter_number: None,
            scene_order: Some(2),
            pov_character_name: None,
            segment_ids: vec!["import_segment:gone".into()],
        },
        ImportCorrectionPayload::Structural {
            chapter_number: None,
            scene_order: Some(0),
            pov_character_name: None,
            segment_ids: vec![scene.clone()],
        },
        ImportCorrectionPayload::Structural {
            chapter_number: None,
            scene_order: None,
            pov_character_name: Some("New POV".into()),
            segment_ids: vec![scene.clone()],
        },
        ImportCorrectionPayload::FinalState {
            target_record_id: None,
            corrected_summary: "Wrong review kind.".into(),
        },
    ] {
        let mut invalid = second.clone();
        invalid.correction = Some(correction.clone());
        let failed = svc
            .import_apply_review_decisions(structural_batch(&input, vec![first.clone(), invalid]))
            .await;
        assert!(
            failed.is_err(),
            "invalid correction was accepted: {correction:?}"
        );
        assert_eq!(hydration_storage_snapshot(&svc, &input).await, before);
    }
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_review_rolls_back_decisions_if_a_write_fails() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara opened the gate.\n\nChapter 2\n\nKade crossed the bridge.\n",
    )
    .await;
    let chapters = structural_preview(&svc, &input).await;
    let first = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(3),
        None,
    )
    .await;
    let second = structural_decision(
        &svc,
        &input,
        vec![chapters[1].segment_id.clone()],
        Some(4),
        None,
    )
    .await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    let second_id = second.review_item_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute_batch(&format!(
                "CREATE TRIGGER abort_second_structure_decision BEFORE UPDATE ON import_review_item
             WHEN NEW.id = '{second_id}' AND NEW.status='applied'
             BEGIN SELECT RAISE(ABORT, 'reject second structural decision'); END;"
            ))
        })
        .await
        .unwrap();
    let failed = svc
        .import_apply_review_decisions(structural_batch(&input, vec![first, second]))
        .await
        .unwrap_err();
    assert!(format!("{failed:#}").contains("reject second structural decision"));
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_hydration_detects_occupied_corrected_destinations() {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara held the lantern.\n").await;
    let chapters = structural_preview(&svc, &input).await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let status = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap();
    assert!(matches!(
        status.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: input.project_id.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: input.project_id.clone(),
        book_number: 1,
        chapter_number: 2,
        scene_order: 3,
        full_text: "The author saved this independent chapter.".into(),
        summary: "Author's preexisting manuscript.".into(),
        content_rating: ContentRating::General,
        ..Default::default()
    })
    .await
    .unwrap();
    let before = hydration_storage_snapshot(&svc, &input).await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let error = svc.import_hydrate_bible(hydrate).await.unwrap_err();
    assert!(format!("{error:#}").contains("collision"));
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_skips_and_resolutions_keep_original_ordinal_placement() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 4\n\nMara opened the gate. Mara held the lantern.\n\nChapter 8\n\nKade crossed the bridge. Kade heard the wind.\n",
    ).await;
    let chapters = structural_preview(&svc, &input).await;
    let mut skipped = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    skipped.resolution = ImportReviewStatus::Skipped;
    let mut resolved = structural_decision(
        &svc,
        &input,
        vec![chapters[1].segment_id.clone()],
        Some(1),
        None,
    )
    .await;
    resolved.resolution = ImportReviewStatus::Resolved;
    let decisions = svc
        .import_apply_review_decisions(structural_batch(&input, vec![skipped, resolved]))
        .await
        .unwrap();
    assert!(matches!(
        decisions.updated_review_items[0].status,
        ImportReviewStatus::Skipped
    ));
    assert!(matches!(
        decisions.updated_review_items[1].status,
        ImportReviewStatus::Resolved
    ));
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let hydrated = svc.import_hydrate_bible(hydrate).await.unwrap();
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let chapters = structural_preview(&reopened, &input).await;
    assert_eq!(
        chapters
            .iter()
            .map(|c| c.chapter_number)
            .collect::<Vec<_>>(),
        [4, 8]
    );
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&input.project_id, &hydrated.report.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes.iter().map(|s| s.chapter_number).collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(scenes[0].full_text.contains("gate"));
    assert!(scenes[1].full_text.contains("bridge"));
}

#[tokio::test]
async fn structural_decision_replay_does_not_change_a_hydrated_import() {
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara held the lantern.\n").await;
    let chapters = structural_preview(&svc, &input).await;
    let id = chapters[0].segment_id.clone();
    let decision = structural_decision(&svc, &input, vec![id.clone()], Some(2), None).await;
    let batch = structural_batch(&input, vec![decision.clone()]);
    let applied = svc
        .import_apply_review_decisions(batch.clone())
        .await
        .unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    svc.import_hydrate_bible(hydrate).await.unwrap();
    let before = hydration_storage_snapshot(&svc, &input).await;
    let replay = svc.import_apply_review_decisions(batch).await.unwrap();
    assert_eq!(
        replay.updated_review_items[0].review_item_id,
        applied.updated_review_items[0].review_item_id
    );
    assert!(matches!(
        replay.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    assert_eq!(hydration_storage_snapshot(&svc, &input).await, before);

    let mut stale = decision;
    stale.correction = Some(ImportCorrectionPayload::Structural {
        chapter_number: Some(3),
        scene_order: None,
        pov_character_name: None,
        segment_ids: vec![id],
    });
    assert!(
        svc.import_apply_review_decisions(structural_batch(&input, vec![stale]))
            .await
            .is_err()
    );
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_review_rejects_duplicate_destination_and_scene_orders() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade heard the wind.\n\n* * *\n\nMara reached the orchard. Mara picked an apple.\n",
    ).await;
    let chapters = structural_preview(&svc, &input).await;
    assert_eq!(
        chapters[1]
            .scenes
            .iter()
            .map(|scene| scene.scene_index)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    let first = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(3),
        None,
    )
    .await;
    let second = structural_decision(
        &svc,
        &input,
        vec![chapters[1].segment_id.clone()],
        Some(3),
        None,
    )
    .await;
    let scene = structural_decision(
        &svc,
        &input,
        vec![chapters[1].scenes[0].segment_id.clone()],
        None,
        Some(2),
    )
    .await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    for (decisions, message) in [
        (vec![first, second], "claim chapter"),
        (vec![scene], "multiple scenes"),
    ] {
        let error = svc
            .import_apply_review_decisions(structural_batch(&input, decisions))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains(message));
        assert_eq!(hydration_storage_snapshot(&svc, &input).await, before);
    }
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_note_update_keeps_the_published_hydration_status() {
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara held the lantern.\n").await;
    let chapters = structural_preview(&svc, &input).await;
    let mut decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    svc.import_apply_review_decisions(structural_batch(&input, vec![decision.clone()]))
        .await
        .unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let report = svc.import_hydrate_bible(hydrate).await.unwrap().report;
    decision.resolver_notes = Some("Checked against the printed manuscript.".into());
    let response = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap();
    assert_eq!(
        response.updated_review_items[0].resolver_notes.as_deref(),
        Some("Checked against the printed manuscript.")
    );
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert!(matches!(
        status.session.status,
        spindle_core::models::ImportSessionStatus::Hydrated
    ));
    assert_eq!(
        serde_json::to_value(status.hydration_report.unwrap()).unwrap(),
        serde_json::to_value(report).unwrap()
    );
    assert!(
        status
            .review_items
            .iter()
            .any(|item| item.resolver_notes.as_deref()
                == Some("Checked against the printed manuscript."))
    );
}

#[tokio::test]
async fn structural_hydration_does_not_overwrite_an_inherited_scene_at_an_explicit_order() {
    use spindle_core::models::{ContentRating, CreateBranchInput, SaveSceneDraftInput};
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara held the lantern.\n").await;
    let chapters = structural_preview(&svc, &input).await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].scenes[0].segment_id.clone()],
        None,
        Some(2),
    )
    .await;
    svc.import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: input.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 2,
        full_text: "The author saved the inherited prose.".into(),
        summary: "Inherited prose.".into(),
        content_rating: ContentRating::General,
        ..Default::default()
    })
    .await
    .unwrap();
    let target = svc
        .create_branch(CreateBranchInput {
            project_id: input.project_id.clone(),
            name: "Hydration check".into(),
            branch_type: "alternate".into(),
            parent_branch_id: None,
            description: None,
        })
        .await
        .unwrap();
    let before = hydration_storage_snapshot(&svc, &input).await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    hydrate.target_branch_id = Some(target.branch_id);
    let error = svc.import_hydrate_bible(hydrate).await.unwrap_err();
    assert!(format!("{error:#}").contains("scene collision"));
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_review_rejects_a_bound_segment_missing_from_the_session() {
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara held the lantern.\n").await;
    let decision = structural_decision(
        &svc,
        &input,
        vec!["import_segment:unavailable".into()],
        Some(2),
        None,
    )
    .await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    let error = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("absent from this import"));
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_hydration_preserves_the_uncorrected_chapters_original_ordinal() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 4\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 8\n\nKade crossed the bridge. Kade heard the wind.\n",
    ).await;
    let chapters = structural_preview(&svc, &input).await;
    let move_first = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(3),
        None,
    )
    .await;
    svc.import_apply_review_decisions(structural_batch(&input, vec![move_first]))
        .await
        .unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let result = svc.import_hydrate_bible(hydrate).await.unwrap();
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&input.project_id, &result.report.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [2, 3]
    );
    assert!(scenes[0].full_text.contains("bridge"));
    assert!(scenes[1].full_text.contains("lantern"));
}

#[tokio::test]
async fn structural_keeps_published_legacy_structural_review_readable() {
    use crate::sqlite::repository::ResolveImportReviewItemParams;
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara held the lantern.\n").await;
    let chapters = structural_preview(&svc, &input).await;
    let scene_id = chapters[0].scenes[0].segment_id.clone();
    let mut review = structural_decision(&svc, &input, vec![scene_id.clone()], None, Some(1)).await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    svc.import_hydrate_bible(hydrate).await.unwrap();
    let legacy_correction = ImportCorrectionPayload::Structural {
        chapter_number: None,
        scene_order: Some(1),
        pov_character_name: Some("A different POV".into()),
        segment_ids: vec![scene_id],
    };
    svc.repository()
        .resolve_import_review_item(
            &review.review_item_id,
            ResolveImportReviewItemParams {
                status: "applied".into(),
                proposed_correction: Some(serde_json::to_value(legacy_correction).unwrap()),
                resolver_notes: None,
            },
        )
        .await
        .unwrap();
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let status = reopened.import_status(extraction_status(&input)).await;
    review.resolution = ImportReviewStatus::Skipped;
    let close = reopened
        .import_apply_review_decisions(structural_batch(&input, vec![review]))
        .await;
    assert!(
        status.is_ok(),
        "published legacy status is unreadable: {}; close result: {}",
        status
            .err()
            .map_or_else(|| "ok".into(), |error| format!("{error:#}")),
        close
            .as_ref()
            .err()
            .map_or_else(|| "ok".into(), |error| format!("{error:#}"))
    );
    let closed = close.unwrap();
    assert!(matches!(
        closed.updated_review_items[0].status,
        ImportReviewStatus::Skipped
    ));
}

#[tokio::test]
async fn structural_rejects_an_ordinary_slot_collision_and_accepts_a_joint_swap() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade heard the wind.\n",
    ).await;
    let source = structural_preview(&svc, &input).await;
    assert_eq!(
        source
            .iter()
            .map(|chapter| chapter.chapter_number)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    let first = structural_decision(
        &svc,
        &input,
        vec![source[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let second = structural_decision(
        &svc,
        &input,
        vec![source[1].segment_id.clone()],
        Some(1),
        None,
    )
    .await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    let error = svc
        .import_apply_review_decisions(structural_batch(&input, vec![first.clone()]))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("chapter 2: multiple source chapters claim this slot"));
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    let result = reopened
        .import_apply_review_decisions(structural_batch(&input, vec![first, second]))
        .await
        .unwrap();
    assert_eq!(result.updated_review_items.len(), 2);
    assert!(
        result
            .updated_review_items
            .iter()
            .all(|item| matches!(item.status, ImportReviewStatus::Applied))
    );
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let receipt = reopened.import_hydrate_bible(hydrate).await.unwrap().report;
    drop(reopened);
    let restarted = reopen_extraction(&tmp).await;
    let scenes = restarted
        .repository()
        .list_scenes_by_project_and_branch(&input.project_id, &receipt.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(scenes[0].full_text.contains("bridge"));
    assert!(scenes[1].full_text.contains("lantern"));
}

async fn record_legacy_placement_approval(
    svc: &SqliteSpindleService,
    decision: &ImportReviewDecisionInput,
) {
    use crate::sqlite::repository::ResolveImportReviewItemParams;
    let repository = svc.repository();
    let row = repository
        .get_import_review_item(&decision.review_item_id)
        .await
        .unwrap();
    repository
        .resolve_import_review_item(
            &row.id,
            ResolveImportReviewItemParams {
                status: "applied".into(),
                proposed_correction: decision
                    .correction
                    .as_ref()
                    .map(|correction| serde_json::to_value(correction).unwrap())
                    .or(row.proposed_correction),
                resolver_notes: Some("Legacy approval".into()),
            },
        )
        .await
        .unwrap();
}

fn legacy_structural_snapshot(svc: &SqliteSpindleService) -> TempDir {
    let legacy = TempDir::new().unwrap();
    let mut connection = rusqlite::Connection::open(legacy.path().join("svc.db")).unwrap();
    crate::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(66))
        .run(&mut connection)
        .unwrap();
    connection
        .execute(
            "ATTACH DATABASE ?1 AS fixture",
            [svc.repository().pool().db_path().to_str().unwrap()],
        )
        .unwrap();
    connection
        .execute_batch(&format!(
            "PRAGMA foreign_keys=ON;
         INSERT INTO main.project SELECT * FROM fixture.project;
         INSERT INTO main.bible_branch SELECT * FROM fixture.bible_branch;
         INSERT INTO main.book SELECT * FROM fixture.book;
         INSERT INTO main.chapter SELECT * FROM fixture.chapter;
         INSERT INTO main.scene (
             id, project_id, branch_id, book_id, chapter_id, book_number, chapter_number,
             scene_order, full_text, summary, content_rating, tone, draft_origin,
             created_at, updated_at, location_id
         ) SELECT
             id, project_id, branch_id, book_id, chapter_id, book_number, chapter_number,
             scene_order, full_text, summary, content_rating, tone, draft_origin,
             created_at, updated_at, location_id
         FROM fixture.scene;
         INSERT INTO main.import_session SELECT * FROM fixture.import_session;
         INSERT INTO main.import_source_document SELECT * FROM fixture.import_source_document;
         INSERT INTO main.import_segment SELECT * FROM fixture.import_segment;
         INSERT INTO main.import_review_item ({LEGACY_IMPORT_REVIEW_COLUMNS})
         SELECT {LEGACY_IMPORT_REVIEW_COLUMNS} FROM fixture.import_review_item;"
        ))
        .unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT max(version) FROM refinery_schema_history",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        66
    );
    legacy
}

#[tokio::test]
async fn structural_migrates_published_legacy_valid_and_invalid_approvals_without_moving_prose() {
    for changed_pov in [false, true] {
        let (_tmp, svc, input, _) = extraction_fixture(
            "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n",
        )
        .await;
        let chapters = structural_preview(&svc, &input).await;
        let mut hydrate = fallback_hydration_input(&input);
        hydrate.include_scenes = true;
        let receipt = svc
            .import_hydrate_bible(hydrate.clone())
            .await
            .unwrap()
            .report;
        let branch = &receipt.target_branch_id;
        let scene = svc
            .repository()
            .find_scene_by_natural_key(&input.project_id, branch, 1, 1, 1)
            .await
            .unwrap()
            .unwrap();
        let mut decision = if changed_pov {
            let scene_id = chapters[0].scenes[0].segment_id.clone();
            let mut decision =
                structural_decision(&svc, &input, vec![scene_id.clone()], None, Some(1)).await;
            decision.correction = Some(ImportCorrectionPayload::Structural {
                chapter_number: None,
                scene_order: Some(1),
                pov_character_name: Some("A new POV".into()),
                segment_ids: vec![scene_id],
            });
            decision
        } else {
            structural_decision(
                &svc,
                &input,
                vec![chapters[0].segment_id.clone()],
                Some(2),
                None,
            )
            .await
        };
        record_legacy_placement_approval(&svc, &decision).await;
        let legacy = legacy_structural_snapshot(&svc);
        let reopened = reopen_extraction(&legacy).await;
        let status = reopened
            .import_status(extraction_status(&input))
            .await
            .unwrap();
        assert!(matches!(
            status.session.status,
            spindle_core::models::ImportSessionStatus::Hydrated
        ));
        assert_eq!(
            status.structure.unwrap().chapters[0].chapter_number,
            1,
            "legacy approval never selected a placement"
        );
        assert_eq!(
            serde_json::to_value(status.hydration_report.unwrap()).unwrap(),
            serde_json::to_value(&receipt).unwrap()
        );
        let legacy_review = status
            .review_items
            .iter()
            .find(|item| item.review_item_id == decision.review_item_id)
            .unwrap();
        assert!(matches!(legacy_review.status, ImportReviewStatus::Applied));
        assert_eq!(
            legacy_review.resolver_notes.as_deref(),
            Some("Legacy approval")
        );
        decision.resolution = ImportReviewStatus::Skipped;
        reopened
            .import_apply_review_decisions(structural_batch(&input, vec![decision]))
            .await
            .unwrap();
        let replay = reopened.import_hydrate_bible(hydrate).await.unwrap();
        assert_eq!(
            serde_json::to_value(replay.report).unwrap(),
            serde_json::to_value(&receipt).unwrap()
        );
        drop(reopened);
        let restarted = reopen_extraction(&legacy).await;
        let persisted = restarted
            .repository()
            .list_scenes_by_project_and_branch(&input.project_id, branch)
            .await
            .unwrap();
        assert_eq!(persisted.len(), 1);
        assert_eq!(
            (
                &persisted[0].id,
                persisted[0].chapter_number,
                &persisted[0].full_text
            ),
            (&scene.id, 1, &scene.full_text)
        );
    }
}

#[tokio::test]
async fn structural_unpublished_legacy_approval_needs_new_public_acceptance() {
    let (_tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n")
            .await;
    let chapters = structural_preview(&svc, &input).await;
    let mut decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    decision.resolver_notes = Some("Legacy approval".into());
    record_legacy_placement_approval(&svc, &decision).await;
    let legacy = legacy_structural_snapshot(&svc);
    let reopened = reopen_extraction(&legacy).await;
    assert_eq!(
        structural_preview(&reopened, &input).await[0].chapter_number,
        1
    );
    let accepted = reopened
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap();
    assert!(matches!(
        accepted.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    drop(reopened);
    let restarted = reopen_extraction(&legacy).await;
    assert_eq!(
        structural_preview(&restarted, &input).await[0].chapter_number,
        2
    );
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let receipt = restarted
        .import_hydrate_bible(hydrate)
        .await
        .unwrap()
        .report;
    let scenes = restarted
        .repository()
        .list_scenes_by_project_and_branch(&input.project_id, &receipt.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [2]
    );
}

#[tokio::test]
async fn structural_acceptance_uses_the_existing_sparse_chapter_slots() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade heard the wind.\n",
    ).await;
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: input.project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(4),
        title: None,
    })
    .await
    .unwrap();
    let chapters = structural_preview(&svc, &input).await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let applied = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap();
    assert!(matches!(
        applied.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let receipt = svc.import_hydrate_bible(hydrate).await.unwrap().report;
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&input.project_id, &receipt.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [2, 4]
    );
    assert!(scenes[0].full_text.contains("lantern"));
    assert!(scenes[1].full_text.contains("bridge"));
}

#[tokio::test]
async fn structural_acceptance_rejects_an_uncreatable_ordinary_chapter() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade heard the wind.\n\nChapter 3\n\nMara reached the orchard. Mara picked an apple.\n",
    ).await;
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: input.project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(999),
        title: None,
    })
    .await
    .unwrap();
    let chapters = structural_preview(&svc, &input).await;
    assert_eq!(chapters.len(), 3);
    let move_chapter = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let move_scene = structural_decision(
        &svc,
        &input,
        vec![chapters[0].scenes[0].segment_id.clone()],
        None,
        Some(2),
    )
    .await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    for decision in [move_chapter, move_scene] {
        let error = svc
            .import_apply_review_decisions(structural_batch(&input, vec![decision]))
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("chapter 1000 is out of range"));
        assert_eq!(hydration_storage_snapshot(&svc, &input).await, before);
    }
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

async fn new_project_structural_fixture() -> (
    TempDir,
    SqliteSpindleService,
    ImportExtractEntitiesInput,
    Vec<ImportChapterSlice>,
) {
    use spindle_core::models::{ImportHydrationMode, ImportManuscriptInput};

    let (tmp, svc) = fresh_service_local().await;
    let path = tmp.path().join("new-target-source.txt");
    std::fs::write(
        &path,
        "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade heard the wind.\n",
    )
    .unwrap();
    let imported = svc
        .import_manuscript(ImportManuscriptInput {
            source_paths: vec![path.to_str().unwrap().into()],
            target_project_id: None,
            target_branch_id: None,
            create_project_name: Some("New destination source".into()),
            source_format_hint: None,
            duplicate_strategy: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        imported.session.hydrate_mode,
        ImportHydrationMode::NewProject
    ));
    assert_eq!(imported.structure.chapters.len(), 2);
    let input = ImportExtractEntitiesInput {
        project_id: imported.session.project_id.unwrap(),
        session_id: imported.session.session_id,
        segment_ids: vec![],
        limit: None,
    };
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: input.project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(4),
        title: None,
    })
    .await
    .unwrap();
    (tmp, svc, input, imported.structure.chapters)
}

#[tokio::test]
async fn structural_acceptance_uses_a_fresh_session_default_destination() {
    let (tmp, svc, input, source) = new_project_structural_fixture().await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![source[0].segment_id.clone()],
        Some(4),
        None,
    )
    .await;
    let projects_before = svc.repository().list_projects().await.unwrap().len();
    let result = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .expect("ordinary chapter 2 will use slot 2 in the session's default fresh destination");
    assert!(matches!(
        result.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    assert_eq!(
        svc.repository().list_projects().await.unwrap().len(),
        projects_before
    );
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let before_override = hydration_storage_snapshot(&svc, &input).await;
    let error = svc.import_hydrate_bible(hydrate.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("chapter 4: multiple source chapters claim this slot"));
    assert_eq!(
        hydration_storage_snapshot(&svc, &input).await,
        before_override
    );

    hydrate.target_project_id = None;
    let receipt = svc.import_hydrate_bible(hydrate).await.unwrap().report;
    assert_ne!(receipt.project_id, input.project_id);
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&receipt.project_id, &receipt.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [2, 4]
    );
    assert!(scenes[0].full_text.contains("bridge"));
    assert!(scenes[1].full_text.contains("lantern"));
}

#[tokio::test]
async fn structural_acceptance_rejects_a_collision_in_the_default_new_project() {
    let (tmp, svc, input, source) = new_project_structural_fixture().await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![source[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    let accepted = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await;
    if accepted.is_ok() {
        let mut hydrate = fallback_hydration_input(&input);
        hydrate.target_project_id = None;
        hydrate.include_scenes = true;
        let actual = svc.import_hydrate_bible(hydrate).await.unwrap_err();
        panic!("review reported Applied before a known default destination collision: {actual:#}");
    }
    assert!(
        format!("{:#}", accepted.unwrap_err())
            .contains("chapter 2: multiple source chapters claim this slot")
    );
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn structural_review_replays_an_unchanged_published_historical_approval() {
    let (_tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n")
            .await;
    let chapters = structural_preview(&svc, &input).await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let receipt = svc
        .import_hydrate_bible(hydrate.clone())
        .await
        .unwrap()
        .report;
    let original_scene = svc
        .repository()
        .find_scene_by_natural_key(&input.project_id, &receipt.target_branch_id, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    let mut decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    decision.resolver_notes = Some("Legacy approval".into());
    record_legacy_placement_approval(&svc, &decision).await;
    let legacy = legacy_structural_snapshot(&svc);
    let reopened = reopen_extraction(&legacy).await;
    let before = hydration_storage_snapshot(&reopened, &input).await;
    let segment_id = chapters[0].segment_id.clone();
    let mut explicit = decision.clone();
    explicit.correction = Some(ImportCorrectionPayload::Structural {
        chapter_number: Some(2),
        scene_order: None,
        pov_character_name: None,
        segment_ids: vec![segment_id.clone()],
    });
    for same in [decision, explicit.clone()] {
        let replay = reopened
            .import_apply_review_decisions(structural_batch(&input, vec![same]))
            .await
            .expect("an identical historical approval replay must still succeed");
        assert!(matches!(
            replay.updated_review_items[0].status,
            ImportReviewStatus::Applied
        ));
        assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    }

    explicit.correction = Some(ImportCorrectionPayload::Structural {
        chapter_number: Some(3),
        scene_order: None,
        pov_character_name: None,
        segment_ids: vec![segment_id],
    });
    let error = reopened
        .import_apply_review_decisions(structural_batch(&input, vec![explicit]))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("stale after hydration"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    assert_eq!(
        serde_json::to_value(reopened.import_hydrate_bible(hydrate).await.unwrap().report).unwrap(),
        serde_json::to_value(&receipt).unwrap()
    );
    drop(reopened);
    let restarted = reopen_extraction(&legacy).await;
    assert_eq!(
        structural_preview(&restarted, &input).await[0].chapter_number,
        1
    );
    let scenes = restarted
        .repository()
        .list_scenes_by_project_and_branch(&input.project_id, &receipt.target_branch_id)
        .await
        .unwrap();
    assert_eq!(scenes.len(), 1);
    assert_eq!(
        (
            &scenes[0].id,
            scenes[0].chapter_number,
            &scenes[0].full_text
        ),
        (&original_scene.id, 1, &original_scene.full_text)
    );
}

#[tokio::test]
async fn import_placement_target_accepts_the_existing_owner_in_a_new_project_session() {
    let (tmp, svc, input, source) = new_project_structural_fixture().await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![source[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let selected = serde_json::json!({
        "hydrate_mode": "existing_project",
        "target_project_id": input.project_id,
    });
    let accepted = svc
        .import_apply_review_decisions(review_with_wire_target(
            &input,
            vec![decision.clone()],
            selected,
        ))
        .await
        .expect("explicit existing owner destination has ordinary slots [1,4] and permits [2,4]");
    assert!(matches!(
        accepted.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    let before_retarget = hydration_storage_snapshot(&svc, &input).await;
    let error = svc
        .import_apply_review_decisions(review_with_wire_target(
            &input,
            vec![decision],
            serde_json::json!({"hydrate_mode":"new_project"}),
        ))
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("chapter 2: multiple source chapters claim this slot"));
    assert_eq!(
        hydration_storage_snapshot(&svc, &input).await,
        before_retarget
    );
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let report = svc.import_hydrate_bible(hydrate).await.unwrap().report;
    assert_eq!(report.project_id, input.project_id);
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&report.project_id, &report.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [2, 4]
    );
    assert!(scenes[0].full_text.contains("lantern"));
    assert!(scenes[1].full_text.contains("bridge"));
}

fn review_with_wire_target(
    input: &ImportExtractEntitiesInput,
    decisions: Vec<ImportReviewDecisionInput>,
    target: serde_json::Value,
) -> ImportApplyReviewDecisionsInput {
    let mut request = serde_json::to_value(structural_batch(input, decisions)).unwrap();
    request["placement_target"] = target;
    serde_json::from_value(request).unwrap()
}

#[tokio::test]
async fn import_placement_target_rejects_an_unknown_project_and_a_foreign_branch() {
    let (tmp, svc, input, _) =
        extraction_fixture(
            "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade heard the wind.\n",
        ).await;
    let target = svc
        .create_project(CreateProjectInput {
            name: "Separate placement project".into(),
            project_type: "novel".into(),
            genre: "fiction".into(),
            reader_contract: ReaderContract {
                promise: "A story".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: target.project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(4),
        title: None,
    })
    .await
    .unwrap();
    let chapters = structural_preview(&svc, &input).await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    for (selected, expected) in [
        (
            serde_json::json!({"hydrate_mode":"existing_project","target_project_id":"project:unknown"}),
            "project not found",
        ),
        (
            serde_json::json!({
                "hydrate_mode":"existing_project",
                "target_project_id":input.project_id,
                "target_branch_id":target.branch_id,
            }),
            "target branch does not belong",
        ),
        (
            serde_json::json!({
                "hydrate_mode":"existing_project",
                "target_project_id":input.project_id,
                "target_branch_id":"bible_branch:unknown",
            }),
            "bible_branch not found",
        ),
    ] {
        let review = review_with_wire_target(&input, vec![decision.clone()], selected);
        let error = svc.import_apply_review_decisions(review).await.unwrap_err();
        assert!(format!("{error:#}").contains(expected));
        assert_eq!(hydration_storage_snapshot(&svc, &input).await, before);
    }
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    let response = reopened
        .import_apply_review_decisions(review_with_wire_target(
            &input,
            vec![decision],
            serde_json::json!({
                "hydrate_mode":"existing_project",
                "target_project_id":target.project_id,
                "target_branch_id":target.branch_id,
            }),
        ))
        .await
        .unwrap();
    assert!(matches!(
        response.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_project_id = Some(target.project_id.clone());
    hydrate.target_branch_id = Some(target.branch_id.clone());
    hydrate.include_scenes = true;
    let report = reopened.import_hydrate_bible(hydrate).await.unwrap().report;
    assert_eq!(
        (report.project_id, report.target_branch_id),
        (target.project_id.clone(), target.branch_id.clone())
    );
    drop(reopened);
    let restarted = reopen_extraction(&tmp).await;
    let scenes = restarted
        .repository()
        .list_scenes_by_project_and_branch(&target.project_id, &target.branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [2, 4]
    );
    assert!(scenes[0].full_text.contains("lantern"));
    assert!(scenes[1].full_text.contains("bridge"));
}

#[tokio::test]
async fn import_placement_target_can_select_a_fresh_layout_for_an_existing_session() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara carried the brass lantern. Mara lit the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade heard the wind.\n",
    ).await;
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: input.project_id.clone(),
        book_id: None,
        book_number: Some(1),
        chapter_number: Some(4),
        title: None,
    })
    .await
    .unwrap();
    let chapters = structural_preview(&svc, &input).await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(4),
        None,
    )
    .await;
    let project_count = svc.repository().list_projects().await.unwrap().len();
    let accepted = svc
        .import_apply_review_decisions(review_with_wire_target(
            &input,
            vec![decision],
            serde_json::json!({"hydrate_mode":"new_project"}),
        ))
        .await
        .unwrap();
    assert!(matches!(
        accepted.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    assert_eq!(
        svc.repository().list_projects().await.unwrap().len(),
        project_count
    );
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_project_id = None;
    hydrate.hydrate_mode = Some(spindle_core::models::ImportHydrationMode::NewProject);
    hydrate.include_scenes = true;
    let report = svc.import_hydrate_bible(hydrate).await.unwrap().report;
    assert_ne!(report.project_id, input.project_id);
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&report.project_id, &report.target_branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [2, 4]
    );
    assert!(scenes[0].full_text.contains("bridge"));
    assert!(scenes[1].full_text.contains("lantern"));
}

#[tokio::test]
async fn structural_review_rejects_an_occupied_chapter_on_the_selected_branch() {
    use spindle_core::models::{
        ContentRating, CreateBranchInput, SaveSceneDraftInput, SwitchBranchInput,
    };

    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Mara held the lantern.\n").await;
    let target = svc
        .create_project(CreateProjectInput {
            name: "Separate review target with prose".into(),
            project_type: "novel".into(),
            genre: "fiction".into(),
            reader_contract: ReaderContract {
                promise: "A story".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: target.project_id.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();
    let draft_branch = svc
        .create_branch(CreateBranchInput {
            project_id: target.project_id.clone(),
            name: "Independent manuscript".into(),
            branch_type: "alternate".into(),
            parent_branch_id: Some(target.branch_id.clone()),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: target.project_id.clone(),
        branch_id: draft_branch.branch_id.clone(),
    })
    .await
    .unwrap();
    let author_prose = "The author saved this independent chapter.";
    let author = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: target.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            scene_order: 3,
            full_text: author_prose.into(),
            summary: "Author's preexisting manuscript.".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();

    let branch = svc
        .create_branch(CreateBranchInput {
            project_id: target.project_id.clone(),
            name: "Inherits the occupied chapter".into(),
            branch_type: "alternate".into(),
            parent_branch_id: Some(draft_branch.branch_id),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: target.project_id.clone(),
        branch_id: target.branch_id.clone(),
    })
    .await
    .unwrap();
    assert!(
        svc.repository()
            .list_scenes_resolved_for_branch(&target.project_id, &target.branch_id)
            .await
            .unwrap()
            .is_empty()
    );
    let inherited = svc
        .repository()
        .list_scenes_resolved_for_branch(&target.project_id, &branch.branch_id)
        .await
        .unwrap();
    assert_eq!(inherited.len(), 1);
    assert_eq!(inherited[0].id, author.scene_id);
    let chapters = structural_preview(&svc, &input).await;
    let decision = structural_decision(
        &svc,
        &input,
        vec![chapters[0].segment_id.clone()],
        Some(2),
        None,
    )
    .await;
    let before_review = hydration_storage_snapshot(&svc, &input).await;
    let select_branch = |branch_id: &str| {
        review_with_wire_target(
            &input,
            vec![decision.clone()],
            serde_json::json!({
                "hydrate_mode": "existing_project",
                "target_project_id": target.project_id,
                "target_branch_id": branch_id,
            }),
        )
    };
    let error = svc
        .import_apply_review_decisions(select_branch(&branch.branch_id))
        .await
        .expect_err("the selected branch inherits prose at the corrected chapter");
    assert!(
        format!("{error:#}")
            .contains("book 1, chapter 2: the target branch already contains prose")
    );
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    assert_eq!(
        hydration_storage_snapshot(&reopened, &input).await,
        before_review
    );
    let after = reopened
        .repository()
        .list_scenes_resolved_for_branch(&target.project_id, &branch.branch_id)
        .await
        .unwrap();
    assert_eq!(after.len(), 1);
    assert_eq!(after[0].id, author.scene_id);
    assert_eq!(after[0].full_text, author_prose);

    let accepted = reopened
        .import_apply_review_decisions(select_branch(&target.branch_id))
        .await
        .unwrap();
    assert!(matches!(
        accepted.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
}

#[tokio::test]
async fn structural_review_rejects_an_occupied_scene_at_the_default_destination() {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};

    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara opened the gate. Mara held the lantern.\n\nChapter 2\n\nKade crossed the bridge. Kade waited for the rain.\n",
    ).await;
    svc.create_chapter(spindle_core::models::CreateChapterInput {
        project_id: input.project_id.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(4),
        title: None,
    })
    .await
    .unwrap();
    let author = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: input.project_id.clone(),
            book_number: 1,
            chapter_number: 4,
            scene_order: 3,
            full_text: "The author saved another scene in this chapter.".into(),
            summary: "Author's scene.".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let chapters = structural_preview(&svc, &input).await;
    assert_eq!(chapters[1].chapter_number, 2);
    let scene_id = chapters[1].scenes[0].segment_id.clone();
    let mut decision =
        structural_decision(&svc, &input, vec![scene_id.clone()], None, Some(3)).await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    let error = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision.clone()]))
        .await
        .expect_err("a scene-order correction must check the default branch");
    assert!(format!("{error:#}").contains("scene collision at book 1, chapter 4, scene 3"));
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    assert_eq!(hydration_storage_snapshot(&svc, &input).await, before);

    decision.correction = Some(ImportCorrectionPayload::Structural {
        chapter_number: None,
        scene_order: Some(2),
        pov_character_name: None,
        segment_ids: vec![scene_id],
    });
    let response = svc
        .import_apply_review_decisions(structural_batch(&input, vec![decision]))
        .await
        .unwrap();
    assert!(matches!(
        response.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    let report = svc.import_hydrate_bible(hydrate).await.unwrap().report;
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&report.project_id, &report.branch_id)
        .await
        .unwrap();
    assert_eq!(
        scenes
            .iter()
            .map(|scene| (scene.chapter_number, scene.scene_order))
            .collect::<Vec<_>>(),
        [(1, 1), (4, 2), (4, 3)]
    );
    assert!(scenes[0].full_text.contains("Mara held the lantern."));
    assert!(scenes[1].full_text.contains("Kade crossed the bridge."));
    assert_eq!(scenes[2].id, author.scene_id);
    assert_eq!(
        scenes[2].full_text,
        "The author saved another scene in this chapter."
    );
}

#[tokio::test]
async fn structural_import_with_a_relative_workspace_reopens_from_another_cwd() {
    use spindle_core::models::ImportManuscriptInput;
    use std::path::PathBuf;

    const INPUT_VAR: &str = "SPINDLE_TEST_RELATIVE_IMPORT_HYDRATION_INPUT";
    const ROOT_VAR: &str = "SPINDLE_TEST_RELATIVE_IMPORT_WORKSPACE";
    async fn open_workspace(data_dir: PathBuf) -> SqliteSpindleService {
        let cwd = std::env::current_dir().unwrap();
        let workspace = crate::workspace::resolve_workspace(&cwd, Some(data_dir), None);
        let pool = SqlitePool::open(&workspace.db_path).await.unwrap();
        SqliteSpindleService::new(Repository::with_model_router(
            pool,
            workspace.data_dir,
            crate::ai::ModelRouter::local_only(),
        ))
    }
    if let Some(root) = std::env::var_os(ROOT_VAR) {
        let svc = open_workspace(PathBuf::from(root)).await;
        let input: spindle_core::models::ImportHydrateBibleInput =
            serde_json::from_str(&std::env::var(INPUT_VAR).unwrap()).unwrap();
        let report = svc
            .import_hydrate_bible(input.clone())
            .await
            .unwrap()
            .report;
        let scenes = svc
            .repository()
            .list_scenes_by_project_and_branch(&report.project_id, &report.branch_id)
            .await
            .unwrap();
        assert_eq!(scenes.len(), 1);
        assert_eq!((scenes[0].chapter_number, scenes[0].scene_order), (1, 1));
        assert!(scenes[0].full_text.contains("Mara held the lantern."));
        let replay = svc.import_hydrate_bible(input).await.unwrap().report;
        assert_eq!(
            serde_json::to_value(replay).unwrap(),
            serde_json::to_value(report).unwrap()
        );
        return;
    }

    let cwd = std::env::current_dir().unwrap();
    let dir = tempfile::tempdir_in(&cwd).unwrap();
    let relative_root = dir.path().strip_prefix(&cwd).unwrap();
    let svc = open_workspace(relative_root.to_path_buf()).await;
    let source = dir.path().join("manuscript.txt");
    std::fs::write(
        &source,
        "Chapter 1\n\nMara opened the gate. Mara held the lantern.\n",
    )
    .unwrap();
    let imported = svc
        .import_manuscript(ImportManuscriptInput {
            source_paths: vec![source.display().to_string()],
            create_project_name: Some("Relative path review".into()),
            target_project_id: None,
            target_branch_id: None,
            source_format_hint: None,
            duplicate_strategy: None,
        })
        .await
        .unwrap();
    let copied_path = PathBuf::from(&imported.structure.source_documents[0].copied_path);
    assert_eq!(
        std::fs::read(&copied_path).unwrap(),
        std::fs::read(source).unwrap()
    );

    let project_id = imported.session.project_id.unwrap();
    let input = spindle_core::models::ImportHydrateBibleInput {
        operation_key: None,
        project_id: project_id.clone(),
        session_id: imported.session.session_id,
        target_project_id: Some(project_id),
        target_branch_id: None,
        create_project_name: None,
        hydrate_mode: None,
        include_scenes: true,
    };
    drop(svc);

    let other_cwd = dir.path().join("other-cwd");
    std::fs::create_dir(&other_cwd).unwrap();
    let output = std::process::Command::new(std::env::current_exe().unwrap())
        .args([
            "--exact",
            "sqlite::service::tests::imports::structural_review_tests::structural_import_with_a_relative_workspace_reopens_from_another_cwd",
            "--nocapture",
        ])
        .env(INPUT_VAR, serde_json::to_string(&input).unwrap())
        .env(ROOT_VAR, dir.path())
        .current_dir(&other_cwd)
        .output()
        .unwrap();
    assert!(
        output.status.success(),
        "child test failed:\n{}\n{}",
        String::from_utf8_lossy(&output.stdout),
        String::from_utf8_lossy(&output.stderr)
    );
    assert!(String::from_utf8_lossy(&output.stdout).contains("1 passed"));
    assert!(
        copied_path.starts_with(dir.path().join("imports/sources")),
        "{copied_path:?}"
    );
}
