use super::*;
use spindle_core::models::{ImportHydrateBibleInput, ImportHydrationReport, ImportHydrationStatus};
use std::collections::BTreeSet;

const MANUSCRIPT: &str =
    "Chapter 1\n\nMara opened the gate. Kade waited beyond. They welcomed each other.";

fn new_project_request(
    input: &ImportExtractEntitiesInput,
    key: Option<&str>,
) -> ImportHydrateBibleInput {
    let mut wire = serde_json::json!({
        "project_id": input.project_id,
        "session_id": input.session_id,
        "create_project_name": "Hydration target",
        "hydrate_mode": "new_project",
        "include_scenes": false
    });
    if let Some(key) = key {
        wire["operation_key"] = serde_json::json!(key);
    }
    serde_json::from_value(wire).expect("valid hydration request")
}

async fn project_ids(svc: &SqliteSpindleService) -> BTreeSet<String> {
    svc.list_projects()
        .await
        .unwrap()
        .projects
        .into_iter()
        .map(|project| project.project_id)
        .collect()
}

fn assert_same_destination(first: &ImportHydrationReport, retry: &ImportHydrationReport) {
    assert_eq!(
        first.project_id, retry.project_id,
        "an identical keyed request must return the same hydrated project",
    );
    assert_eq!(first.branch_id, retry.branch_id);
    assert_eq!(first.target_branch_id, retry.target_branch_id);
    assert_eq!(retry.branch_id, retry.target_branch_id);
}

#[tokio::test]
async fn new_project_hydration_retry_after_partial_result_reuses_target() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("original"));
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert!(first.created_project);
    assert!(matches!(first.status, ImportHydrationStatus::Partial));
    assert!(
        first
            .skipped_sections
            .iter()
            .any(|section| section == "scenes")
    );
    let projects = BTreeSet::from([source.project_id, first.project_id.clone()]);
    assert_eq!(project_ids(&svc).await, projects);

    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let retry = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_same_destination(&first, &retry);
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        serde_json::to_value(retry).unwrap()
    );
    assert_eq!(project_ids(&reopened).await, projects);
}

#[tokio::test]
async fn new_project_hydration_without_a_key_preserves_clone_semantics() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, None);
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert!(first.created_project);
    assert!(matches!(first.status, ImportHydrationStatus::Partial));
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let second = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert!(second.created_project);
    assert_ne!(first.project_id, second.project_id);
    assert_ne!(first.branch_id, second.branch_id);
    assert_eq!(first.branch_id, first.target_branch_id);
    assert_eq!(second.branch_id, second.target_branch_id);
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, first.project_id, second.project_id]),
    );
}

#[tokio::test]
async fn hydration_operation_rejects_changed_intent_after_reopen() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("retry-key"));
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    let before = hydration_storage_snapshot(&svc, &source).await;
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let mut renamed = request.clone();
    renamed.create_project_name = Some("Some other target".into());
    let mut with_scenes = request.clone();
    with_scenes.include_scenes = true;
    let mut existing = request.clone();
    existing.target_project_id = Some(first.project_id.clone());
    existing.target_branch_id = Some(first.branch_id.clone());
    existing.create_project_name = None;
    existing.hydrate_mode = Some(spindle_core::models::ImportHydrationMode::ExistingProject);
    for changed in [renamed, with_scenes, existing] {
        let refusal = reopened.import_hydrate_bible(changed).await;
        assert!(
            refusal.is_err(),
            "a changed request reused its old key: {refusal:?}"
        );
        assert_eq!(hydration_storage_snapshot(&reopened, &source).await, before);
        assert_eq!(
            project_ids(&reopened).await,
            BTreeSet::from([source.project_id.clone(), first.project_id.clone()]),
        );
    }
    let retry = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_same_destination(&first, &retry);
}

async fn install_hydration_abort(svc: &SqliteSpindleService, status: &'static str) {
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute_batch(&format!(
                "CREATE TRIGGER interrupt_operation BEFORE UPDATE OF progress ON import_session
             WHEN NEW.active_pass='hydration' AND NEW.session_status='{status}'
             BEGIN SELECT RAISE(ABORT, 'interrupt hydration operation'); END;"
            ))
        })
        .await
        .unwrap();
}

async fn remove_hydration_abort(svc: &SqliteSpindleService) {
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER interrupt_operation"))
        .await
        .unwrap();
}

#[tokio::test]
async fn hydration_operation_recovers_allocation_and_pending_publication_after_reopen() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("interrupted"));
    install_hydration_abort(&svc, "running").await;
    let error = svc.import_hydrate_bible(request.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("interrupt hydration operation"));
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id.clone()])
    );
    assert!(
        reopened
            .import_status(extraction_status(&source))
            .await
            .unwrap()
            .hydration_report
            .is_none()
    );
    remove_hydration_abort(&reopened).await;

    install_hydration_abort(&reopened, "hydrated").await;
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("interrupt hydration operation"));
    let mut allocated = project_ids(&reopened).await;
    assert_eq!(allocated.len(), 2);
    assert!(allocated.remove(&source.project_id));
    let project = allocated.pop_first().unwrap();
    let branch = reopened
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    drop(reopened);

    let reopened = reopen_extraction(&tmp).await;
    assert!(
        reopened
            .import_status(extraction_status(&source))
            .await
            .unwrap()
            .hydration_report
            .is_none()
    );
    remove_hydration_abort(&reopened).await;
    // A create name implies the same destination mode when the mode is omitted.
    let mut equivalent = request.clone();
    equivalent.hydrate_mode = None;
    let published = reopened
        .import_hydrate_bible(equivalent)
        .await
        .unwrap()
        .report;
    assert_eq!(published.project_id, project);
    assert_eq!(published.branch_id, branch);
    assert_eq!(published.target_branch_id, branch);
    assert!(published.created_project);
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id.clone(), project])
    );
    let report = reopened
        .import_status(extraction_status(&source))
        .await
        .unwrap()
        .hydration_report;
    assert_eq!(
        serde_json::to_value(report).unwrap(),
        serde_json::to_value(&published).unwrap()
    );
    let retry = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_same_destination(&published, &retry);
}

#[tokio::test]
async fn concurrent_hydration_operation_reuses_a_committed_destination() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("simultaneous"));
    let peer = reopen_extraction(&tmp).await;
    let gate = pause_hydration(&request, HydrationTestStage::Apply);
    let attempt = request.clone();
    let slow = tokio::spawn(async move { svc.import_hydrate_bible(attempt).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), gate.0.wait())
        .await
        .expect("concurrent request observed the session");
    let fast = peer.import_hydrate_bible(request).await;
    gate.1.wait().await;
    let slow = slow.await.unwrap().unwrap().report;
    let fast = fast.unwrap().report;
    assert_same_destination(&fast, &slow);
    let done = reopen_extraction(&tmp).await;
    assert_eq!(
        project_ids(&done).await,
        BTreeSet::from([source.project_id, fast.project_id])
    );
}

#[tokio::test]
async fn hydration_operation_replays_after_another_key_supersedes_its_publication() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("initial-operation"));
    let peer = reopen_extraction(&tmp).await;
    let gate = pause_hydration(&request, HydrationTestStage::Publish);
    let attempt = request.clone();
    let slow = tokio::spawn(async move { svc.import_hydrate_bible(attempt).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), gate.0.wait())
        .await
        .expect("initial operation staged its receipt");

    let first = peer.import_hydrate_bible(request).await.unwrap().report;
    let newest = peer
        .import_hydrate_bible(new_project_request(&source, Some("new-operation")))
        .await
        .unwrap()
        .report;
    assert_ne!(newest.project_id, first.project_id);
    assert_ne!(newest.branch_id, first.branch_id);
    gate.1.wait().await;
    let late = slow.await.unwrap().unwrap().report;
    assert_same_destination(&first, &late);
    assert_eq!(
        serde_json::to_value(first.clone()).unwrap(),
        serde_json::to_value(late).unwrap()
    );

    drop(peer);
    let reopened = reopen_extraction(&tmp).await;
    let published = reopened
        .import_status(extraction_status(&source))
        .await
        .unwrap()
        .hydration_report;
    assert_eq!(
        serde_json::to_value(published).unwrap(),
        serde_json::to_value(&newest).unwrap()
    );
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, first.project_id, newest.project_id]),
    );
}

async fn seed_complete_analysis(svc: &SqliteSpindleService, source: &ImportExtractEntitiesInput) {
    use crate::sqlite::repository::{
        UpsertImportNarrativeDossierParams, UpsertImportResumeSnapshotParams,
        UpsertImportWorldDossierParams,
    };
    use serde_json::json;

    let repo = svc.repository();
    repo.upsert_import_world_dossier(UpsertImportWorldDossierParams {
        session_id: source.session_id.clone(),
        world_rules: json!([]),
        locations: json!([]),
        entities: json!([]),
        system_signals: json!([{
            "signal_type": "magic", "summary": "A lit lantern opens the gate.",
            "confidence": 0.95, "confidence_level": "high"
        }]),
    })
    .await
    .unwrap();
    repo.upsert_import_narrative_dossier(UpsertImportNarrativeDossierParams {
        session_id: source.session_id.clone(),
        plot_lines: json!([]),
        conflicts: json!([]),
        narrative_promises: json!([]),
        arcs: json!([]),
        motifs: json!([]),
        themes: json!([]),
        reader_contract: json!({
            "reader_contract": {"promise": "A story at the gate"},
            "confidence": 0.95, "confidence_level": "high"
        }),
        pacing_hints: json!([{
            "book_number": 1, "summary": "An unhurried introduction",
            "confidence": 0.95, "confidence_level": "high"
        }]),
    })
    .await
    .unwrap();
    repo.upsert_import_resume_snapshot(UpsertImportResumeSnapshotParams {
        session_id: source.session_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(1),
        summary: "Mara and Kade reach the gate.".into(),
        characters: json!([]),
        relationships: json!([]),
        locations: json!([]),
        plot_threads: json!([]),
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn hydration_operation_replays_complete_results_and_checks_source_bytes() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    seed_complete_analysis(&svc, &source).await;
    let mut request = new_project_request(&source, Some("finished"));
    request.include_scenes = true;
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert!(matches!(first.status, ImportHydrationStatus::Completed));
    assert!(first.skipped_sections.is_empty());
    let files = svc
        .repository()
        .list_import_source_documents(&source.session_id)
        .await
        .unwrap();
    let path = &files[0].normalized_text_ref;
    let original = std::fs::read_to_string(path).unwrap();
    let changed = original.replace("gate", "road");
    assert_ne!(original, changed);
    assert_eq!(original.len(), changed.len());
    std::fs::write(path, changed).unwrap();
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("normalized source digest changed"),
        "{error:#}"
    );
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, first.project_id.clone()])
    );
    std::fs::write(path, original).unwrap();
    let replay = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_same_destination(&first, &replay);
    assert_eq!(
        serde_json::to_value(first).unwrap(),
        serde_json::to_value(replay).unwrap()
    );
}

#[tokio::test]
async fn hydration_operation_allows_an_explicit_scene_extension_and_a_deliberate_clone() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    seed_complete_analysis(&svc, &source).await;
    let first = new_project_request(&source, Some("original"));
    let original = svc
        .import_hydrate_bible(first.clone())
        .await
        .unwrap()
        .report;
    assert!(matches!(original.status, ImportHydrationStatus::Partial));
    let mut extension = fallback_hydration_input(&source);
    extension.target_project_id = Some(original.project_id.clone());
    extension.target_branch_id = Some(original.branch_id.clone());
    extension.include_scenes = true;
    let extended = svc.import_hydrate_bible(extension).await.unwrap().report;
    assert_same_destination(&original, &extended);
    assert!(matches!(extended.status, ImportHydrationStatus::Completed));

    let deliberately_distinct = new_project_request(&source, Some("second-copy"));
    let clone = svc
        .import_hydrate_bible(deliberately_distinct.clone())
        .await
        .unwrap()
        .report;
    assert!(matches!(clone.status, ImportHydrationStatus::Partial));
    assert_ne!(original.project_id, clone.project_id);
    assert_ne!(original.branch_id, clone.branch_id);
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let previous = reopened.import_hydrate_bible(first).await.unwrap().report;
    assert_same_destination(&extended, &previous);
    assert_eq!(
        serde_json::to_value(extended).unwrap(),
        serde_json::to_value(previous).unwrap()
    );
    let second = reopened
        .import_hydrate_bible(deliberately_distinct)
        .await
        .unwrap()
        .report;
    assert_same_destination(&clone, &second);
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([
            source.project_id,
            original.project_id.clone(),
            clone.project_id.clone()
        ]),
    );
    for (report, count) in [(&original, 1), (&clone, 0)] {
        let scenes = reopened
            .repository()
            .list_scenes_by_project_and_branch(&report.project_id, &report.branch_id)
            .await
            .unwrap();
        assert_eq!(scenes.len(), count);
        if let Some(scene) = scenes.first() {
            assert!(scene.full_text.contains("Mara opened the gate."));
        }
    }
}

#[tokio::test]
async fn hydration_operation_pins_an_implicit_existing_branch_across_restart() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = fallback_hydration_input(&source);
    let mut wire = serde_json::to_value(request).unwrap();
    wire["operation_key"] = serde_json::json!("existing-target");
    let request: ImportHydrateBibleInput = serde_json::from_value(wire).unwrap();
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_eq!(first.project_id, source.project_id);
    assert!(!first.created_project);
    let other =
        hydration_test_branch(&svc, &first.project_id, &first.branch_id, "Other branch").await;
    svc.repository()
        .switch_active_branch(&first.project_id, &other)
        .await
        .unwrap();
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let retry = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_same_destination(&first, &retry);
    assert_eq!(
        reopened
            .repository()
            .get_active_branch(&first.project_id)
            .await
            .unwrap()
            .id,
        other
    );
    let mut explicit_original = request.clone();
    explicit_original.target_branch_id = Some(first.branch_id.clone());
    let retry = reopened
        .import_hydrate_bible(explicit_original)
        .await
        .unwrap()
        .report;
    assert_same_destination(&first, &retry);
    let mut explicit_other = request;
    explicit_other.target_branch_id = Some(other);
    assert!(reopened.import_hydrate_bible(explicit_other).await.is_err());
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id])
    );
}

#[tokio::test]
async fn hydration_operation_refuses_to_replace_a_deleted_destination() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("lost-destination"));
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    let lost_project = first.project_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| conn.execute("DELETE FROM project WHERE id=?1", [lost_project]))
        .await
        .unwrap();
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    assert!(
        reopened
            .repository()
            .get_branch(&first.branch_id)
            .await
            .is_err()
    );
    assert!(reopened.import_hydrate_bible(request).await.is_err());
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id.clone()])
    );
    let fresh = reopened
        .import_hydrate_bible(new_project_request(&source, Some("replacement")))
        .await
        .unwrap()
        .report;
    assert_ne!(first.project_id, fresh.project_id);
    assert_ne!(first.branch_id, fresh.branch_id);
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, fresh.project_id])
    );
}

#[tokio::test]
async fn hydration_operation_migrates_a_v71_workspace_with_an_unkeyed_receipt() {
    let (_tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let legacy = svc
        .import_hydrate_bible(new_project_request(&source, None))
        .await
        .unwrap()
        .report;
    let fixture = TempDir::new().unwrap();
    let mut connection = rusqlite::Connection::open(fixture.path().join("svc.db")).unwrap();
    crate::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(71))
        .run(&mut connection)
        .unwrap();
    connection
        .execute(
            "ATTACH DATABASE ?1 AS before_upgrade",
            [svc.repository().pool().db_path().to_str().unwrap()],
        )
        .unwrap();
    connection
        .execute_batch(
            "INSERT INTO project SELECT * FROM before_upgrade.project;
         INSERT INTO bible_branch SELECT * FROM before_upgrade.bible_branch;
         INSERT INTO book SELECT * FROM before_upgrade.book;
         INSERT INTO chapter SELECT * FROM before_upgrade.chapter;
         INSERT INTO import_session SELECT * FROM before_upgrade.import_session;
         INSERT INTO import_source_document SELECT * FROM before_upgrade.import_source_document;
         INSERT INTO import_segment SELECT * FROM before_upgrade.import_segment;
         INSERT INTO import_review_item SELECT * FROM before_upgrade.import_review_item;
         INSERT INTO import_hydration_intent SELECT * FROM before_upgrade.import_hydration_intent;",
        )
        .unwrap();
    drop(connection);

    let upgraded = reopen_extraction(&fixture).await;
    let status = upgraded
        .import_status(extraction_status(&source))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(status.hydration_report).unwrap(),
        serde_json::to_value(&legacy).unwrap(),
    );
    let request = new_project_request(&source, Some("post-upgrade"));
    let first = upgraded
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_ne!(first.project_id, legacy.project_id);
    assert_ne!(first.branch_id, legacy.branch_id);
    drop(upgraded);

    let reopened = reopen_extraction(&fixture).await;
    let retry = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_same_destination(&first, &retry);
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, legacy.project_id, first.project_id]),
    );
}
#[tokio::test]
async fn hydration_operation_review_replays_while_newer_receipt_is_pending() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("initial-operation"));
    let peer = reopen_extraction(&tmp).await;
    let third = reopen_extraction(&tmp).await;
    let gate = pause_hydration(&request, HydrationTestStage::Publish);
    let attempt = request.clone();
    let slow = tokio::spawn(async move { svc.import_hydrate_bible(attempt).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), gate.0.wait())
        .await
        .expect("initial operation staged its receipt");
    let first = peer.import_hydrate_bible(request).await.unwrap().report;

    let next = new_project_request(&source, Some("new-operation"));
    let next_gate = pause_hydration(&next, HydrationTestStage::Publish);
    let newest = tokio::spawn(async move { third.import_hydrate_bible(next).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), next_gate.0.wait())
        .await
        .expect("new operation staged its receipt");
    let staged = peer
        .repository()
        .get_import_session(&source.session_id)
        .await
        .unwrap();
    let receipt = staged.hydration_report.unwrap();
    assert_eq!(
        receipt["pending_publication"]["request"]["operation_key"],
        "new-operation"
    );

    gate.1.wait().await;
    let late = slow.await.unwrap();
    let after = peer
        .repository()
        .get_import_session(&source.session_id)
        .await
        .unwrap();
    assert_eq!(after.hydration_report.as_ref(), Some(&receipt));
    next_gate.1.wait().await;
    let newest = newest.await.unwrap().unwrap().report;
    assert_ne!(newest.project_id, first.project_id);
    assert_ne!(newest.branch_id, first.branch_id);

    let late = late
        .expect("the earlier keyed operation already published")
        .report;
    assert_same_destination(&first, &late);
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(&late).unwrap()
    );
    drop(peer);
    let reopened = reopen_extraction(&tmp).await;
    let public = reopened
        .import_status(extraction_status(&source))
        .await
        .unwrap()
        .hydration_report;
    assert_eq!(
        serde_json::to_value(public).unwrap(),
        serde_json::to_value(&newest).unwrap()
    );
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, first.project_id, newest.project_id])
    );
}

#[tokio::test]
async fn hydration_operation_review_scopes_keys_and_source_ownership_to_sessions() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let second_path = tmp.path().join("second.txt");
    std::fs::write(&second_path, "Chapter 1\n\nThe fox passed under the fence.").unwrap();
    let second_project = svc
        .create_project(CreateProjectInput {
            name: "Second source".into(),
            project_type: "novel".into(),
            genre: "fiction".into(),
            reader_contract: ReaderContract {
                promise: "Second adventure".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap()
        .project_id;
    let second = svc
        .import_manuscript(spindle_core::models::ImportManuscriptInput {
            source_paths: vec![second_path.display().to_string()],
            target_project_id: Some(second_project.clone()),
            target_branch_id: None,
            create_project_name: None,
            source_format_hint: None,
            duplicate_strategy: None,
        })
        .await
        .unwrap();
    let second_source = ImportExtractEntitiesInput {
        project_id: second_project.clone(),
        session_id: second.session.session_id,
        segment_ids: vec![],
        limit: None,
    };
    let first_request = new_project_request(&source, Some("same-key"));
    let second_request = new_project_request(&second_source, Some("same-key"));
    let first = svc
        .import_hydrate_bible(first_request.clone())
        .await
        .unwrap()
        .report;
    let mut wrong = first_request.clone();
    wrong.project_id = second_project.clone();
    let error = svc.import_hydrate_bible(wrong).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("import session does not belong to the requested project")
    );
    assert_eq!(
        project_ids(&svc).await,
        BTreeSet::from([
            source.project_id.clone(),
            second_project.clone(),
            first.project_id.clone()
        ])
    );
    let second = svc
        .import_hydrate_bible(second_request.clone())
        .await
        .unwrap()
        .report;
    assert_ne!(first.project_id, second.project_id);
    assert_ne!(first.branch_id, second.branch_id);
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let first_retry = reopened
        .import_hydrate_bible(first_request)
        .await
        .unwrap()
        .report;
    assert_same_destination(&first, &first_retry);
    let second_retry = reopened
        .import_hydrate_bible(second_request)
        .await
        .unwrap()
        .report;
    assert_same_destination(&second, &second_retry);
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([
            source.project_id,
            second_project,
            first.project_id,
            second.project_id
        ])
    );
}

#[tokio::test]
async fn hydration_operation_replays_without_publishing_another_keys_failed_receipt() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let mut request = new_project_request(&source, Some("published-operation"));
    request.include_scenes = true;
    let first = svc
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    let next = new_project_request(&source, Some("pending-operation"));
    install_hydration_abort(&svc, "hydrated").await;
    let error = svc.import_hydrate_bible(next.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("interrupt hydration operation"));
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let repo = reopened.repository();
    let receipt = repo
        .get_import_session(&source.session_id)
        .await
        .unwrap()
        .hydration_report
        .unwrap();
    assert_eq!(
        receipt["pending_publication"]["request"]["operation_key"],
        "pending-operation",
    );
    let second_project = receipt["project_id"].as_str().unwrap().to_owned();
    let second_branch = receipt["branch_id"].as_str().unwrap().to_owned();
    assert_ne!(&second_project, &first.project_id);
    assert_ne!(&second_branch, &first.branch_id);

    let retry = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap()
        .report;
    assert_same_destination(&first, &retry);
    assert_eq!(
        serde_json::to_value(&first).unwrap(),
        serde_json::to_value(retry).unwrap()
    );
    assert_eq!(
        repo.get_import_session(&source.session_id)
            .await
            .unwrap()
            .hydration_report
            .as_ref(),
        Some(&receipt)
    );

    let documents = repo
        .list_import_source_documents(&source.session_id)
        .await
        .unwrap();
    let path = &documents[0].normalized_text_ref;
    let original = std::fs::read_to_string(path).unwrap();
    let changed = original.replace("gate", "road");
    assert_ne!(original, changed);
    std::fs::write(path, changed).unwrap();
    let error = reopened.import_hydrate_bible(request).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("normalized source digest changed"),
        "{error:#}"
    );
    std::fs::write(path, original).unwrap();
    assert_eq!(
        repo.get_import_session(&source.session_id)
            .await
            .unwrap()
            .hydration_report
            .as_ref(),
        Some(&receipt)
    );
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, first.project_id, second_project.clone()]),
    );

    remove_hydration_abort(&reopened).await;
    let second = reopened.import_hydrate_bible(next).await.unwrap().report;
    assert_eq!(
        (second.project_id, second.branch_id),
        (second_project, second_branch)
    );
}

#[tokio::test]
async fn hydration_operation_keeps_publication_guard_for_another_key_on_the_same_destination() {
    let (tmp, svc, source, _) = extraction_fixture(MANUSCRIPT).await;
    let request = new_project_request(&source, Some("original-key"));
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

    let mut extension = fallback_hydration_input(&source);
    extension.operation_key = Some("extension-key".into());
    extension.target_project_id = Some(first.project_id.clone());
    extension.target_branch_id = Some(first.branch_id.clone());
    extension.include_scenes = true;
    install_hydration_abort(&svc, "hydrated").await;
    let error = svc
        .import_hydrate_bible(extension.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("interrupt hydration operation"));
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let repo = reopened.repository();
    let receipt = repo
        .get_import_session(&source.session_id)
        .await
        .unwrap()
        .hydration_report
        .unwrap();
    assert_eq!(
        receipt["pending_publication"]["request"]["operation_key"],
        "extension-key",
    );
    let error = reopened
        .import_hydrate_bible(request.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("interrupt hydration operation"));
    assert_eq!(
        repo.get_import_session(&source.session_id)
            .await
            .unwrap()
            .hydration_report
            .as_ref(),
        Some(&receipt)
    );
    let visible = reopened
        .import_status(extraction_status(&source))
        .await
        .unwrap()
        .hydration_report;
    assert_eq!(
        serde_json::to_value(visible).unwrap(),
        serde_json::to_value(&first).unwrap()
    );

    remove_hydration_abort(&reopened).await;
    let extended = reopened
        .import_hydrate_bible(extension)
        .await
        .unwrap()
        .report;
    assert_same_destination(&first, &extended);
    assert!(
        extended
            .skipped_sections
            .iter()
            .all(|section| section != "scenes")
    );
    let retry = reopened.import_hydrate_bible(request).await.unwrap().report;
    assert_eq!(
        serde_json::to_value(retry).unwrap(),
        serde_json::to_value(extended).unwrap()
    );
    assert_eq!(
        project_ids(&reopened).await,
        BTreeSet::from([source.project_id, first.project_id])
    );
}
