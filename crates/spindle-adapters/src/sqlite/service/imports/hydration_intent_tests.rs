use super::*;
use spindle_core::models::{ImportHydrateBibleInput, ImportHydrationReport};

const MANUSCRIPT: &str = "Chapter 1\n\nthe fight ended at the gate.\n";
const REOPEN_MANUSCRIPT: &str = "Chapter 1\n\nMara opened the gate. Mara held the lantern.\n\nChapter 2\n\nKade saw the lighthouse. Kade counted the waves.\n";

async fn destination_scenes(
    svc: &SqliteSpindleService,
    report: &ImportHydrationReport,
) -> Vec<crate::sqlite::records::Scene> {
    svc.repository()
        .list_scenes_by_project_and_branch(&report.project_id, &report.branch_id)
        .await
        .unwrap()
}

async fn assert_fixture_section_counts(
    svc: &SqliteSpindleService,
    report: &ImportHydrationReport,
    scenes: usize,
) {
    let sections = [
        ("book", "book", 1),
        ("chapter", "chapter", 1),
        ("character", "character", 0),
        ("character_state", "character_state", 0),
        ("location", "location", 0),
        ("world_rule", "world_rule", 0),
        ("faction", "faction", 0),
        ("religion", "religion", 0),
        ("economy", "economy", 0),
        ("term", "term", 0),
        ("theme", "theme", 0),
        ("plot_line", "plot_line", 0),
        ("conflict", "conflict", 0),
        ("narrative_promise", "narrative_promise", 0),
        ("motif", "motif", 0),
        ("character_arc", "character_arc", 0),
        ("pacing_config", "pacing_config", 0),
        ("pacing_curve", "pacing_curve", 0),
        ("chapter_summary", "chapter_summary", 0),
        ("scene", "scene", 0),
        ("relationship", "relates_to", 0),
        ("knowledge_fact", "knowledge_fact", 0),
        ("future_knowledge", "future_knowledge", 0),
        ("timeline_event", "timeline_event", 0),
        ("temporal_intervention", "temporal_intervention", 0),
        ("system_overlay", "system_overlay", 0),
    ];
    assert_eq!(report.record_counts.len(), sections.len());
    let stored = svc
        .repository()
        .pool()
        .read(move |conn| {
            sections
                .map(|(_, table, _)| {
                    conn.query_row(&format!("SELECT count(*) FROM {table}"), [], |row| {
                        row.get::<_, usize>(0)
                    })
                })
                .into_iter()
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
        .unwrap();
    for ((entity_type, _, existing), rows) in sections.into_iter().zip(stored) {
        let count = report
            .record_counts
            .iter()
            .find(|entry| entry.entity_type == entity_type)
            .unwrap();
        let (created, skipped) = match entity_type {
            "book" => (0, 1),
            "chapter" => (1, 1),
            "location" => (1, 0),
            "scene" => (scenes, if scenes == 0 { 2 } else { 0 }),
            _ => (0, 0),
        };
        assert_eq!(
            (count.created, count.updated, count.skipped, rows),
            (created, 0, skipped, created + existing),
            "{entity_type}"
        );
    }
}

fn scene_count(report: &ImportHydrationReport) -> (usize, usize, usize) {
    let entry = report
        .record_counts
        .iter()
        .find(|entry| entry.entity_type == "scene")
        .unwrap();
    (entry.created, entry.updated, entry.skipped)
}

async fn authored_scene(
    svc: &SqliteSpindleService,
    request: &ImportHydrateBibleInput,
    branch: &str,
) -> String {
    svc.save_draft_on_branch(
        branch,
        SaveSceneDraftInput {
            project_id: request.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "The author put this manuscript here.".into(),
            summary: "The author's independently authored scene.".into(),
            ..Default::default()
        },
    )
    .await
    .unwrap()
    .scene_id
}

#[tokio::test]
async fn hydration_intent_extends_only_scenes_and_survives_failed_write_and_reopen() {
    let (tmp, svc, input, _) = extraction_fixture(REOPEN_MANUSCRIPT).await;
    svc.repository()
        .upsert_import_world_dossier(crate::sqlite::repository::UpsertImportWorldDossierParams {
            session_id: input.session_id.clone(),
            world_rules: serde_json::json!([]),
            entities: serde_json::json!([]),
            system_signals: serde_json::json!([]),
            locations: serde_json::json!([{
                "name":"Lantern Gate", "kind":"gate", "summary":"Imported gate.",
                "confidence":0.95, "confidence_level":"high"
            }]),
        })
        .await
        .unwrap();
    let mut request = fallback_hydration_input(&input);
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert!(
        first
            .skipped_sections
            .iter()
            .any(|section| section == "scenes")
    );
    assert_eq!(scene_count(&first), (0, 0, 2));
    assert!(destination_scenes(&svc, &first).await.is_empty());
    let imported = svc
        .repository()
        .list_locations_by_project_and_branch(&first.project_id, &first.branch_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    svc.update_entity(spindle_core::models::UpdateEntityInput {
        entity_type: "location".into(),
        entity_id: imported.id.clone(),
        changes: serde_json::json!({"summary": "An author rewrote the gate description."}),
        allow_rename: None,
    })
    .await
    .unwrap();
    assert_fixture_section_counts(&svc, &first, 0).await;
    let snapshot = hydration_storage_snapshot(&svc, &input).await;
    svc.repository()
        .pool()
        .write(|connection| {
            connection.execute_batch(
                "CREATE TRIGGER abort_scene_extension BEFORE INSERT ON scene
             WHEN NEW.chapter_number=2 AND EXISTS (
                 SELECT 1 FROM scene WHERE project_id=NEW.project_id AND chapter_number=1
             )
             BEGIN SELECT RAISE(ABORT, 'reject second scene after first extension write'); END;",
            )
        })
        .await
        .unwrap();
    request.include_scenes = true;
    let error = svc.import_hydrate_bible(request.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("reject second scene after first extension write"));

    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    assert_eq!(
        hydration_storage_snapshot(&reopened, &input).await,
        snapshot
    );
    reopened
        .repository()
        .pool()
        .write(|connection| connection.execute_batch("DROP TRIGGER abort_scene_extension"))
        .await
        .unwrap();
    let report = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert!(
        !report
            .skipped_sections
            .iter()
            .any(|section| section == "scenes")
    );
    assert_eq!(scene_count(&report), (2, 0, 0));
    assert_eq!(
        serde_json::to_value(
            report
                .record_counts
                .iter()
                .filter(|count| count.entity_type != "scene")
                .collect::<Vec<_>>()
        )
        .unwrap(),
        serde_json::to_value(
            first
                .record_counts
                .iter()
                .filter(|count| count.entity_type != "scene")
                .collect::<Vec<_>>()
        )
        .unwrap(),
    );
    drop(reopened);
    let restarted = reopen_extraction(&tmp).await;
    assert_fixture_section_counts(&restarted, &report, 2).await;
    assert_eq!(
        restarted
            .repository()
            .get_location(&imported.id)
            .await
            .unwrap()
            .summary,
        "An author rewrote the gate description."
    );
    let scenes = destination_scenes(&restarted, &report).await;
    assert_eq!(scenes.len(), 2);
    assert_eq!(
        scenes
            .iter()
            .map(|scene| scene.chapter_number)
            .collect::<Vec<_>>(),
        [1, 2]
    );
    assert!(scenes[0].full_text.contains("Mara opened the gate."));
    assert!(scenes[1].full_text.contains("Kade saw the lighthouse."));
    let stored = hydration_storage_snapshot(&restarted, &input).await;
    let replay = restarted
        .import_hydrate_bible(request)
        .await
        .unwrap()
        .report;
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(report).unwrap()
    );
    assert_eq!(hydration_storage_snapshot(&restarted, &input).await, stored);
}

#[tokio::test]
async fn hydration_intent_replays_the_right_branch_after_another_destination() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let main = svc
        .repository()
        .get_active_branch(&input.project_id)
        .await
        .unwrap()
        .id;
    let a = hydration_test_branch(&svc, &input.project_id, &main, "Hydration A").await;
    let b = hydration_test_branch(&svc, &input.project_id, &main, "Hydration B").await;
    let mut request = fallback_hydration_input(&input);
    request.include_scenes = true;
    request.target_branch_id = Some(a.clone());
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&first), (1, 0, 0));
    assert_eq!(destination_scenes(&svc, &first).await.len(), 1);
    let authored = authored_scene(&svc, &request, &a).await;
    let mut second_request = request.clone();
    second_request.target_branch_id = Some(b.clone());
    let second = svc
        .import_hydrate_bible(second_request)
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&second), (1, 0, 0));
    let second_rows = destination_scenes(&svc, &second).await;
    assert_eq!(second_rows.len(), 1);
    assert!(
        second_rows[0]
            .full_text
            .contains("the fight ended at the gate")
    );
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let before = hydration_storage_snapshot(&reopened, &input).await;
    let retry = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(retry.branch_id, a);
    assert_eq!(second.branch_id, b);
    assert_eq!(
        serde_json::to_value(retry).unwrap(),
        serde_json::to_value(first).unwrap()
    );
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    assert_eq!(
        reopened
            .repository()
            .get_scene(&authored)
            .await
            .unwrap()
            .full_text,
        "The author put this manuscript here."
    );
}

#[tokio::test]
async fn hydration_intent_rejects_changed_source_bytes_and_same_target_replays() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut request = fallback_hydration_input(&input);
    request.include_scenes = true;
    let report = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&report), (1, 0, 0));
    let documents = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap();
    let source = &documents[0].normalized_text_ref;
    let original = std::fs::read_to_string(source).unwrap();
    let altered = original.replace("gate", "road");
    assert_ne!(altered, original);
    assert_eq!(altered.len(), original.len());
    std::fs::write(source, altered).unwrap();
    let before = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("normalized source digest changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    std::fs::write(source, original).unwrap();
    let replay = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(report).unwrap()
    );
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
}

#[tokio::test]
async fn hydration_intent_rejects_superseding_prose_while_scenes_are_omitted() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut request = fallback_hydration_input(&input);
    let report = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&report), (0, 0, 1));
    let authored = authored_scene(&svc, &request, &report.branch_id).await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    request.include_scenes = true;
    let error = reopened.import_hydrate_bible(request).await.unwrap_err();
    assert!(format!("{error:#}").contains("destination scenes changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    assert_eq!(
        reopened
            .repository()
            .get_scene(&authored)
            .await
            .unwrap()
            .full_text,
        "The author put this manuscript here."
    );
}

#[tokio::test]
async fn hydration_intent_tracks_applied_placement_and_refuses_later_decision_changes() {
    use crate::sqlite::repository::ResolveImportReviewItemParams;
    use spindle_core::models::{
        ImportApplyReviewDecisionsInput, ImportCorrectionPayload, ImportReviewDecisionInput,
        ImportReviewStatus,
    };

    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let chapters = svc
        .import_status(extraction_status(&input))
        .await
        .unwrap()
        .structure
        .unwrap()
        .chapters;
    let chapter_segment = chapters[0].segment_id.clone();
    let corrected = |number| ImportCorrectionPayload::Structural {
        chapter_number: Some(number),
        scene_order: None,
        pov_character_name: None,
        segment_ids: vec![chapter_segment.clone()],
    };
    svc.persist_structural_review_item(
        &input.session_id,
        "This chapter belongs at a different slot",
        "Correct chapter placement".into(),
        None,
        vec![chapter_segment.clone()],
        Some(corrected(4)),
    )
    .await
    .unwrap();
    let review = svc
        .repository()
        .list_import_review_items(&input.session_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let decision = svc
        .import_apply_review_decisions(ImportApplyReviewDecisionsInput {
            project_id: input.project_id.clone(),
            session_id: input.session_id.clone(),
            decisions: vec![ImportReviewDecisionInput {
                review_item_id: review.id.clone(),
                resolution: ImportReviewStatus::Applied,
                correction: Some(corrected(4)),
                resolver_notes: None,
            }],
            placement_target: None,
        })
        .await
        .unwrap();
    assert!(matches!(
        decision.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    let mut request = fallback_hydration_input(&input);
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&first), (0, 0, 1));
    assert_eq!(
        svc.repository()
            .get_chapter_by_number(&input.project_id, 1, 4)
            .await
            .unwrap()
            .chapter_number,
        4
    );
    let write_decision = |number| ResolveImportReviewItemParams {
        status: "applied".into(),
        proposed_correction: Some(serde_json::to_value(corrected(number)).unwrap()),
        resolver_notes: None,
    };
    // Repository-level repair can alter a decision. Hydration must revalidate
    // authorization even when the public review tool already guards this path.
    svc.repository()
        .pool()
        .application_transaction(true, || {
            svc.repository().resolve_import_review_item_with_placement(
                &review.id,
                write_decision(5),
                true,
            )
        })
        .await
        .unwrap();
    let before = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    request.include_scenes = true;
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("applied decisions changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    reopened
        .repository()
        .pool()
        .application_transaction(true, || {
            reopened
                .repository()
                .resolve_import_review_item_with_placement(&review.id, write_decision(4), true)
        })
        .await
        .unwrap();
    let report = reopened.import_hydrate_bible(request).await.unwrap().report;
    let scenes = destination_scenes(&reopened, &report).await;
    assert_eq!(scene_count(&report), (1, 0, 0));
    assert_eq!(scenes.len(), 1);
    assert_eq!(scenes[0].chapter_number, 4);
    assert!(scenes[0].full_text.contains("the fight ended at the gate"));
}

fn snapshot_before_hydration_intent(svc: &SqliteSpindleService) -> TempDir {
    let legacy = TempDir::new().unwrap();
    let mut connection = rusqlite::Connection::open(legacy.path().join("svc.db")).unwrap();
    crate::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(69))
        .run(&mut connection)
        .unwrap();
    connection
        .execute(
            "ATTACH DATABASE ?1 AS fixture",
            [svc.repository().pool().db_path().to_str().unwrap()],
        )
        .unwrap();
    connection
        .execute_batch(
            "INSERT INTO main.project SELECT * FROM fixture.project;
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
         INSERT INTO main.scene_version SELECT * FROM fixture.scene_version;
         INSERT INTO main.import_session SELECT * FROM fixture.import_session;
         INSERT INTO main.import_source_document SELECT * FROM fixture.import_source_document;
         INSERT INTO main.import_segment SELECT * FROM fixture.import_segment;
         INSERT INTO main.import_review_item SELECT * FROM fixture.import_review_item;
         UPDATE main.import_session
         SET hydration_report=json_remove(hydration_report, '$.pending_publication.revisioned')
         WHERE json_type(hydration_report, '$.pending_publication')='object';",
        )
        .unwrap();
    assert_eq!(
        connection
            .query_row(
                "SELECT max(version) FROM refinery_schema_history",
                [],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        69
    );
    drop(connection);
    legacy
}

#[tokio::test]
async fn hydration_intent_keeps_a_pre_migration_report_without_certifying_omitted_scenes() {
    let (_tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut request = fallback_hydration_input(&input);
    let historical = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    let other = hydration_test_branch(
        &svc,
        &input.project_id,
        &historical.branch_id,
        "Other hydration destination",
    )
    .await;
    assert_eq!(scene_count(&historical), (0, 0, 1));

    let legacy = snapshot_before_hydration_intent(&svc);
    let reopened = reopen_extraction(&legacy).await;
    request.target_branch_id = Some(historical.branch_id.clone());
    let historical_json = serde_json::to_value(&historical).unwrap();
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(status.hydration_report.unwrap()).unwrap(),
        historical_json
    );
    let replay = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(serde_json::to_value(replay).unwrap(), historical_json);
    request.include_scenes = true;
    let refusal = reopened.import_hydrate_bible(request.clone()).await;
    assert!(
        refusal
            .as_ref()
            .is_err_and(|error| format!("{error:#}").contains("start a new import")),
        "legacy receipt claimed scene coverage: {refusal:?}"
    );
    assert!(destination_scenes(&reopened, &historical).await.is_empty());
    let mut other_request = request.clone();
    other_request.target_branch_id = Some(other.clone());
    let current = reopened
        .import_hydrate_bible(other_request)
        .await
        .unwrap()
        .report;
    assert_eq!(current.branch_id, other);
    assert_eq!(scene_count(&current), (1, 0, 0));
    drop(reopened);

    let reopened = reopen_extraction(&legacy).await;
    let before = hydration_storage_snapshot(&reopened, &input).await;
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("start a new import"));
    request.include_scenes = false;
    let replay = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(serde_json::to_value(replay).unwrap(), historical_json);
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    assert!(destination_scenes(&reopened, &historical).await.is_empty());
    assert_eq!(destination_scenes(&reopened, &current).await.len(), 1);
}

#[tokio::test]
async fn hydration_intent_rejects_a_changed_persisted_source_revision() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut request = fallback_hydration_input(&input);
    let report = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&report), (0, 0, 1));
    let session = input.session_id.clone();
    svc.repository().pool().write(move |connection| {
        connection.execute(
            "UPDATE import_segment SET label = 'Replacement analysis' WHERE session_id = ?1 AND segment_type = 'chapter'",
            [session]
        )
    }).await.unwrap();
    let before = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    request.include_scenes = true;
    let error = reopened.import_hydrate_bible(request).await.unwrap_err();
    assert!(format!("{error:#}").contains("import source or analysis changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    assert!(destination_scenes(&reopened, &report).await.is_empty());
}

#[tokio::test]
async fn hydration_intent_checks_input_before_publishing_a_pending_receipt() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut request = fallback_hydration_input(&input);
    request.include_scenes = true;
    svc.repository().pool().write(|connection| {
        connection.execute_batch(
            "CREATE TRIGGER abort_intent_publication BEFORE UPDATE OF progress ON import_session
             WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'hold the receipt'); END;",
        )
    }).await.unwrap();
    let err = svc.import_hydrate_bible(request.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("hold the receipt"));
    svc.repository()
        .pool()
        .write(|connection| connection.execute_batch("DROP TRIGGER abort_intent_publication"))
        .await
        .unwrap();
    let document = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let original = std::fs::read_to_string(&document.normalized_text_ref).unwrap();
    let changed = original.replace("gate", "road");
    assert_ne!(original, changed);
    std::fs::write(&document.normalized_text_ref, changed).unwrap();
    let before = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("normalized source digest changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    std::fs::write(&document.normalized_text_ref, original).unwrap();
    let report = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(scene_count(&report), (1, 0, 0));
    assert_eq!(destination_scenes(&reopened, &report).await.len(), 1);
}

#[tokio::test]
async fn hydration_intent_preserves_original_ordinals_after_a_chapter_is_added() {
    use spindle_core::models::CreateChapterInput;

    let (tmp, svc, input, _) = extraction_fixture(REOPEN_MANUSCRIPT).await;
    let create_chapter = |chapter_number| CreateChapterInput {
        project_id: input.project_id.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(chapter_number),
        title: Some("An existing author chapter".into()),
    };
    let original = svc.create_chapter(create_chapter(5)).await.unwrap();
    let mut request = fallback_hydration_input(&input);
    let initial = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&initial), (0, 0, 2));
    let inserted = svc.create_chapter(create_chapter(2)).await.unwrap();
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    request.include_scenes = true;
    let completed = reopened.import_hydrate_bible(request).await.unwrap().report;
    let scenes = destination_scenes(&reopened, &completed).await;
    assert_eq!(scene_count(&completed), (2, 0, 0));
    assert_eq!(scenes.len(), 2);
    assert_eq!(scenes[1].chapter_number, 5);
    assert_eq!(scenes[1].chapter_id, original.chapter_id);
    assert!(scenes[1].full_text.contains("Kade saw the lighthouse."));
    assert!(
        !scenes
            .iter()
            .any(|scene| scene.chapter_id == inserted.chapter_id)
    );
}

#[tokio::test]
async fn hydration_intent_preserves_authored_prose_after_checkpoint_restore() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let request = fallback_hydration_input(&input);
    let partial = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    let checkpoint = svc
        .create_save_point(CreateSavePointInput {
            project_id: input.project_id.clone(),
            name: "Before an authored scene".into(),
            description: None,
        })
        .await
        .unwrap();
    authored_scene(&svc, &request, &partial.branch_id).await;
    svc.restore_save_point(RestoreSavePointInput {
        project_id: input.project_id.clone(),
        save_point_id: checkpoint.save_point_id,
    })
    .await
    .unwrap();
    assert!(destination_scenes(&svc, &partial).await.is_empty());
    let author = authored_scene(&svc, &request, &partial.branch_id).await;
    let before = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let mut extension = request;
    extension.include_scenes = true;
    let error = reopened.import_hydrate_bible(extension).await.unwrap_err();
    assert!(format!("{error:#}").contains("destination scenes changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    let scenes = destination_scenes(&reopened, &partial).await;
    assert_eq!(scenes.len(), 1);
    assert_eq!(scenes[0].id, author);
    assert_eq!(scenes[0].full_text, "The author put this manuscript here.");
}

#[tokio::test]
async fn hydration_intent_json_export_preserves_the_visible_report_without_runtime_receipts() {
    use spindle_core::models::ExportBibleInput;

    let (_tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let request = fallback_hydration_input(&input);
    let partial = svc.import_hydrate_bible(request).await.unwrap().report;
    let export = svc
        .export_bible(ExportBibleInput {
            project_id: input.project_id,
        })
        .await
        .unwrap();
    let artifact: serde_json::Value =
        serde_json::from_slice(&std::fs::read(export.file_path).unwrap()).unwrap();

    assert_eq!(artifact["format"], "spindle-bible-export-v1");
    assert_eq!(
        artifact["tables"]["import_session"][0]["hydration_report"],
        serde_json::to_value(partial).unwrap()
    );
    assert!(artifact["tables"].get("import_hydration_intent").is_none());
}

#[tokio::test]
async fn hydration_intent_defers_prose_file_read_for_an_omitted_section() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let document = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let original = std::fs::read(&document.normalized_text_ref).unwrap();
    std::fs::remove_file(&document.normalized_text_ref).unwrap();

    let mut request = fallback_hydration_input(&input);
    let partial = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&partial), (0, 0, 1));
    let stable = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    request.include_scenes = true;
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("failed to read normalized text"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, stable);
    std::fs::write(&document.normalized_text_ref, original).unwrap();
    let complete = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(scene_count(&complete), (1, 0, 0));
    assert_eq!(destination_scenes(&reopened, &complete).await.len(), 1);
}

#[tokio::test]
async fn hydration_intent_rejects_a_changed_resume_source_position() {
    use crate::sqlite::repository::UpsertImportResumeSnapshotParams;
    use serde_json::json;

    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    svc.repository()
        .upsert_import_resume_snapshot(UpsertImportResumeSnapshotParams {
            session_id: input.session_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(2),
            summary: "Resume after book 1, chapter 1, scene 2.".into(),
            characters: json!([]),
            relationships: json!([]),
            locations: json!([]),
            plot_threads: json!([]),
        })
        .await
        .unwrap();
    let mut request = fallback_hydration_input(&input);
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&first), (0, 0, 1));
    let session = input.session_id.clone();
    let changed = svc.repository().pool().write(move |connection| {
        connection.execute(
            "UPDATE import_segment SET chapter_number = 2 WHERE session_id = ?1 AND segment_type = 'scene'",
            [session],
        )
    }).await.unwrap();
    assert_eq!(changed, 1);
    let before = hydration_storage_snapshot(&svc, &input).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    request.include_scenes = true;
    let error = reopened.import_hydrate_bible(request).await.unwrap_err();
    assert!(format!("{error:#}").contains("import source or analysis changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    assert!(destination_scenes(&reopened, &first).await.is_empty());
}

#[tokio::test]
async fn hydration_intent_rechecks_implicit_branch_when_recovering_a_scene_extension() {
    use spindle_core::models::SwitchBranchInput;

    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut create = fallback_hydration_input(&input);
    create.target_project_id = None;
    create.create_project_name = Some("Staged import destination".into());
    let partial = svc.import_hydrate_bible(create).await.unwrap().report;
    assert!(partial.created_project);
    assert_eq!(scene_count(&partial), (0, 0, 1));
    let other = hydration_test_branch(
        &svc,
        &partial.project_id,
        &partial.branch_id,
        "Other destination branch",
    )
    .await;

    let mut request = fallback_hydration_input(&input);
    request.target_project_id = Some(partial.project_id.clone());
    request.include_scenes = true;
    svc.repository().pool().write(|connection| {
        connection.execute_batch(
            "CREATE TRIGGER abort_implicit_hydration_publication BEFORE UPDATE OF progress ON import_session
             WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'hold original branch receipt'); END;",
        )
    }).await.unwrap();
    let error = svc.import_hydrate_bible(request.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("hold original branch receipt"));
    let original_scene = destination_scenes(&svc, &partial).await.pop().unwrap();
    svc.repository()
        .pool()
        .write(|connection| {
            connection.execute_batch("DROP TRIGGER abort_implicit_hydration_publication")
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: partial.project_id.clone(),
        branch_id: other.clone(),
    })
    .await
    .unwrap();
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let completed = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(completed.branch_id, other);
    assert_eq!(scene_count(&completed), (1, 0, 0));
    let new_scenes = destination_scenes(&reopened, &completed).await;
    assert_eq!(new_scenes.len(), 1);
    assert_eq!(new_scenes[0].branch_id, other);
    assert!(
        new_scenes[0]
            .full_text
            .contains("the fight ended at the gate")
    );
    let old_scenes = destination_scenes(&reopened, &partial).await;
    assert_eq!(old_scenes.len(), 1);
    assert_eq!(old_scenes[0].id, original_scene.id);
    assert_eq!(old_scenes[0].full_text, original_scene.full_text);
}

#[tokio::test]
async fn hydration_intent_other_target_does_not_publish_a_stale_pending_scene_extension() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut a = fallback_hydration_input(&input);
    let partial = svc.import_hydrate_bible(a.clone()).await.unwrap().report;
    let b = hydration_test_branch(&svc, &input.project_id, &partial.branch_id, "Review B").await;
    let c = hydration_test_branch(&svc, &input.project_id, &partial.branch_id, "Review C").await;
    let mut without_scenes = a.clone();
    without_scenes.target_branch_id = Some(c.clone());
    let mut other = a.clone();
    other.target_branch_id = Some(b.clone());
    other.include_scenes = true;
    a.target_branch_id = Some(partial.branch_id.clone());
    a.include_scenes = true;
    svc.repository().pool().write(|connection| connection.execute_batch(
        "CREATE TRIGGER hold_review_publication BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'hold review publication'); END;"
    )).await.unwrap();
    let err = svc.import_hydrate_bible(a.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("hold review publication"));
    assert_eq!(destination_scenes(&svc, &partial).await.len(), 1);
    svc.repository()
        .pool()
        .write(|connection| connection.execute_batch("DROP TRIGGER hold_review_publication"))
        .await
        .unwrap();
    let document = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let original = std::fs::read_to_string(&document.normalized_text_ref).unwrap();
    let changed = original.replace("gate", "road");
    assert_ne!(original, changed);
    std::fs::write(&document.normalized_text_ref, changed).unwrap();
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let before = hydration_storage_snapshot(&reopened, &input).await;
    let public_before = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap()
        .hydration_report
        .unwrap();
    assert_eq!(scene_count(&public_before), (0, 0, 1));
    let err = reopened.import_hydrate_bible(a.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("normalized source digest changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    let err = reopened
        .import_hydrate_bible(other.clone())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("normalized source digest changed"));
    let public_after = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap()
        .hydration_report
        .unwrap();
    assert_eq!(
        scene_count(&public_after),
        (0, 0, 1),
        "failed request for B changed A's public completion"
    );
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    assert!(
        reopened
            .repository()
            .list_scenes_by_project_and_branch(&input.project_id, &b)
            .await
            .unwrap()
            .is_empty()
    );
    let err = reopened
        .import_hydrate_bible(without_scenes.clone())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("normalized source digest changed"));
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    std::fs::write(&document.normalized_text_ref, original).unwrap();

    let b_report = reopened.import_hydrate_bible(other).await.unwrap().report;
    let c_report = reopened
        .import_hydrate_bible(without_scenes)
        .await
        .unwrap()
        .report;
    let a_report = reopened.import_hydrate_bible(a).await.unwrap().report;
    assert_eq!(
        (
            a_report.branch_id.as_str(),
            b_report.branch_id.as_str(),
            c_report.branch_id.as_str()
        ),
        (partial.branch_id.as_str(), b.as_str(), c.as_str())
    );
    assert_eq!(scene_count(&a_report), (1, 0, 0));
    assert_eq!(scene_count(&b_report), (1, 0, 0));
    assert_eq!(scene_count(&c_report), (0, 0, 1));
    assert_eq!(destination_scenes(&reopened, &a_report).await.len(), 1);
    assert_eq!(destination_scenes(&reopened, &b_report).await.len(), 1);
    assert!(destination_scenes(&reopened, &c_report).await.is_empty());
}

async fn seed_hydration_pacing(svc: &SqliteSpindleService, input: &ImportExtractEntitiesInput) {
    use crate::sqlite::repository::UpsertImportNarrativeDossierParams;
    use serde_json::json;

    svc.repository().upsert_import_narrative_dossier(UpsertImportNarrativeDossierParams {
        session_id: input.session_id.clone(), plot_lines: json!([]), conflicts: json!([]),
        narrative_promises: json!([]), arcs: json!([]), motifs: json!([]), themes: json!([]),
        reader_contract: json!({
            "reader_contract":{"promise":"A journey through the marsh"}, "confidence":0.95, "confidence_level":"high"
        }),
        pacing_hints: json!([{
            "book_number":1, "summary":"A measured opening", "confidence":0.95, "confidence_level":"high"
        }]),
    }).await.unwrap();
}

#[tokio::test]
async fn hydration_intent_no_scenes_replay_rechecks_source_used_for_chapter_summary() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    seed_hydration_pacing(&svc, &input).await;
    let request = fallback_hydration_input(&input);
    assert!(!request.include_scenes);
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&first), (0, 0, 1));
    let summary_count = first
        .record_counts
        .iter()
        .find(|count| count.entity_type == "chapter_summary")
        .unwrap();
    assert_eq!(summary_count.created, 1);
    let summaries = svc
        .repository()
        .list_chapter_summaries_by_project_and_branch(&first.project_id, &first.branch_id)
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0].summary.contains("the fight ended at the gate"));
    let document = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let original = std::fs::read_to_string(&document.normalized_text_ref).unwrap();
    let changed = original.replace("gate", "road");
    assert_ne!(original, changed);
    std::fs::write(&document.normalized_text_ref, changed).unwrap();
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let before = hydration_storage_snapshot(&reopened, &input).await;
    let outcome = reopened.import_hydrate_bible(request.clone()).await;
    assert!(
        outcome
            .as_ref()
            .is_err_and(|error| format!("{error:#}").contains("normalized source digest changed")),
        "a no-scenes replay certified a chapter summary from different source bytes: {outcome:?}"
    );
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    std::fs::write(&document.normalized_text_ref, original).unwrap();
    let replay = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(first).unwrap()
    );
}

#[tokio::test]
async fn hydration_intent_pending_summary_validates_bytes_for_same_and_other_targets() {
    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    seed_hydration_pacing(&svc, &input).await;
    let mut request = fallback_hydration_input(&input);
    let main = svc
        .repository()
        .get_active_branch(&input.project_id)
        .await
        .unwrap()
        .id;
    let a = hydration_test_branch(&svc, &input.project_id, &main, "Summary destination A").await;
    request.target_branch_id = Some(a.clone());
    let b = hydration_test_branch(&svc, &input.project_id, &main, "Summary destination B").await;
    let mut other = request.clone();
    other.target_branch_id = Some(b.clone());
    svc.repository().pool().write(|connection| connection.execute_batch(
        "CREATE TRIGGER hold_summary_publication BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'hold summary publication'); END;"
    )).await.unwrap();
    let err = svc.import_hydrate_bible(request.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("hold summary publication"));
    let summaries = svc
        .repository()
        .list_chapter_summaries_by_project_and_branch(&input.project_id, &a)
        .await
        .unwrap();
    assert_eq!(summaries.len(), 1);
    assert!(summaries[0].summary.contains("the fight ended at the gate"));
    svc.repository()
        .pool()
        .write(|connection| connection.execute_batch("DROP TRIGGER hold_summary_publication"))
        .await
        .unwrap();
    let document = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    let original = std::fs::read_to_string(&document.normalized_text_ref).unwrap();
    let changed = original.replace("gate", "road");
    assert_ne!(original, changed);
    std::fs::write(&document.normalized_text_ref, changed).unwrap();
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let before = hydration_storage_snapshot(&reopened, &input).await;
    for attempt in [request.clone(), other.clone()] {
        let error = reopened.import_hydrate_bible(attempt).await.unwrap_err();
        assert!(format!("{error:#}").contains("normalized source digest changed"));
        let status = reopened
            .import_status(extraction_status(&input))
            .await
            .unwrap();
        assert!(status.hydration_report.is_none());
        assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    }
    assert!(
        reopened
            .repository()
            .list_chapter_summaries_by_project_and_branch(&input.project_id, &b)
            .await
            .unwrap()
            .is_empty()
    );

    std::fs::write(&document.normalized_text_ref, original).unwrap();
    let b_report = reopened.import_hydrate_bible(other).await.unwrap().report;
    let a_report = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(scene_count(&a_report), (0, 0, 1));
    assert_eq!(scene_count(&b_report), (0, 0, 1));
    for report in [a_report, b_report] {
        let summaries = reopened
            .repository()
            .list_chapter_summaries_by_project_and_branch(&report.project_id, &report.branch_id)
            .await
            .unwrap();
        assert_eq!(summaries.len(), 1);
        assert!(summaries[0].summary.contains("the fight ended at the gate"));
    }
}

#[tokio::test]
async fn hydration_intent_does_not_read_documents_without_consumed_slices() {
    use crate::sqlite::import::sha256_hex;
    use crate::sqlite::repository::UpsertImportSourceDocumentParams;

    let (tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let absent = tmp.path().join("unused.txt");
    let hash = sha256_hex(b"An unused source document.");
    svc.repository()
        .upsert_import_source_document(UpsertImportSourceDocumentParams {
            session_id: input.session_id.clone(),
            project_id: Some(input.project_id.clone()),
            display_name: "Unused".into(),
            source_path: absent.display().to_string(),
            copied_path: absent.display().to_string(),
            source_format: "plain_text".into(),
            original_sha256: hash.clone(),
            normalized_sha256: hash,
            normalized_text_ref: absent.display().to_string(),
            word_count: 4,
            chapter_hint: None,
            source_order: 1,
        })
        .await
        .unwrap();
    let mut request = fallback_hydration_input(&input);
    request.include_scenes = true;
    let applied = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(scene_count(&applied), (1, 0, 0));
    assert_eq!(destination_scenes(&svc, &applied).await.len(), 1);
    assert!(!absent.exists());
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let replay = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(&applied).unwrap()
    );
    assert_eq!(destination_scenes(&reopened, &applied).await.len(), 1);
    assert!(!absent.exists());
}

#[tokio::test]
async fn hydration_intent_recovers_a_pre_migration_pending_receipt_as_historical_work() {
    let (_tmp, svc, input, _) = extraction_fixture(MANUSCRIPT).await;
    let mut a = fallback_hydration_input(&input);
    let first = svc.import_hydrate_bible(a.clone()).await.unwrap().report;
    a.target_branch_id = Some(first.branch_id.clone());
    let b = hydration_test_branch(
        &svc,
        &input.project_id,
        &first.branch_id,
        "Legacy pending scene",
    )
    .await;
    let mut pending_request = a.clone();
    pending_request.target_branch_id = Some(b.clone());
    pending_request.include_scenes = true;
    svc.repository()
        .pool()
        .write(|connection| {
            connection.execute_batch(
                "CREATE TRIGGER hold_legacy_publication BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'hold old receipt'); END;",
            )
        })
        .await
        .unwrap();
    let error = svc
        .import_hydrate_bible(pending_request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("hold old receipt"));
    let session = svc
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    let expected: ImportHydrationReport =
        serde_json::from_value(session.hydration_report.unwrap()).unwrap();
    assert_eq!(scene_count(&expected), (1, 0, 0));
    let original = destination_scenes(&svc, &expected).await.pop().unwrap();
    let legacy = snapshot_before_hydration_intent(&svc);
    let document = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap()
        .pop()
        .unwrap();
    std::fs::remove_file(&document.normalized_text_ref).unwrap();

    let reopened = reopen_extraction(&legacy).await;
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(status.hydration_report.unwrap()).unwrap(),
        serde_json::to_value(&first).unwrap()
    );
    let published = reopened
        .import_hydrate_bible(pending_request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(
        serde_json::to_value(&published).unwrap(),
        serde_json::to_value(&expected).unwrap()
    );
    drop(reopened);

    let reopened = reopen_extraction(&legacy).await;
    let b_replay = reopened
        .import_hydrate_bible(pending_request)
        .await
        .unwrap()
        .report;
    let a_replay = reopened.import_hydrate_bible(a).await.unwrap().report;
    assert_eq!(
        serde_json::to_value(b_replay).unwrap(),
        serde_json::to_value(&expected).unwrap()
    );
    assert_eq!(
        serde_json::to_value(a_replay).unwrap(),
        serde_json::to_value(&first).unwrap()
    );
    let scenes = destination_scenes(&reopened, &expected).await;
    assert_eq!(scenes.len(), 1);
    assert_eq!(scenes[0].id, original.id);
    assert_eq!(scenes[0].full_text, original.full_text);
}
