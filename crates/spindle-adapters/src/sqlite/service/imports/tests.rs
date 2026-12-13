use super::*;
use spindle_core::models::{ImportExtractEntitiesInput, ImportStatusInput};

#[path = "hydration_intent_tests.rs"]
mod hydration_intent_tests;

#[path = "hydration_operation_tests.rs"]
mod hydration_operation_tests;

#[path = "structural_review_tests.rs"]
mod structural_review_tests;

#[tokio::test]
async fn import_manuscript_persists_session_and_status_round_trips() {
    use spindle_core::models::{ImportManuscriptInput, ImportSessionStatus};

    let (tmp, svc) = fresh_service().await;

    // Create the target project up front so we don't need to create one
    // on-the-fly inside the import call.
    let project = svc
        .create_project(CreateProjectInput {
            name: "ImportTarget".to_string(),
            project_type: "novel".to_string(),
            genre: "fiction".to_string(),
            reader_contract: ReaderContract {
                promise: "p".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    // Stage a minimal manuscript file the slicer can chew on.
    let source_path = tmp.path().join("manuscript.txt");
    std::fs::write(
        &source_path,
        "Chapter 1\n\nMara opened the gate. Kade waited beyond.\n\n* * *\n\nKade nodded once.\n",
    )
    .unwrap();

    let import_output = svc
        .import_manuscript(ImportManuscriptInput {
            source_paths: vec![source_path.display().to_string()],
            target_project_id: Some(project.project_id.clone()),
            target_branch_id: None,
            create_project_name: None,
            source_format_hint: None,
            duplicate_strategy: None,
        })
        .await
        .unwrap();

    assert_eq!(import_output.structure.chapters.len(), 1);
    assert!(matches!(
        import_output.session.status,
        ImportSessionStatus::ReadyToHydrate | ImportSessionStatus::ReviewNeeded
    ));

    let data_dir = svc.repository().data_dir();
    assert_ne!(
        data_dir,
        crate::sqlite::import_service::default_import_data_dir()
    );
    let source = &import_output.structure.source_documents[0];
    let copied_path = std::path::Path::new(&source.copied_path);
    assert!(
        copied_path.starts_with(data_dir),
        "import copied the source outside the workspace: {copied_path:?}"
    );
    assert_eq!(
        std::fs::read(copied_path).unwrap(),
        std::fs::read(&source_path).unwrap()
    );

    let status = svc
        .import_status(ImportStatusInput {
            project_id: project.project_id.clone(),
            session_id: import_output.session.session_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(
        status.session.session_id, import_output.session.session_id,
        "import_status round-trips the same session id"
    );
    assert!(
        status.structure.is_some(),
        "structural summary is persisted"
    );
}

#[tokio::test]
async fn import_extraction_resumes_after_zero_mention_segment() {
    let (_tmp, svc, mut extract, scenes) = extraction_fixture(
        "Chapter 1\n\nthe rain fell across the field. it softened the road.\n\n* * *\n\nMara crossed the lane. Mara opened the gate. Mara went home.\n",
    ).await;
    assert_eq!(scenes.len(), 2);
    extract.limit = Some(1);
    let status = extraction_status(&extract);
    let log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let first = svc.import_extract_entities(extract.clone()).await.unwrap();
    assert!(first.report.mentions.is_empty());
    assert_eq!(
        svc.import_status(status.clone())
            .await
            .unwrap()
            .session
            .progress
            .processed_segments,
        1,
    );

    let second = svc.import_extract_entities(extract.clone()).await.unwrap();
    assert_eq!(
        svc.import_status(status)
            .await
            .unwrap()
            .session
            .progress
            .processed_segments,
        2,
        "the empty first scene has completed and must not consume the next batch",
    );
    assert_eq!(first.report.completed_segment_ids, vec![scenes[0].clone()]);
    assert_eq!(second.report.completed_segment_ids.len(), 2);
    assert!(
        second
            .report
            .mentions
            .iter()
            .any(|mention| { mention.segment_id == scenes[1] && mention.surface_form == "Mara" })
    );

    let retry = svc.import_extract_entities(extract).await.unwrap();
    assert_eq!(retry.report.mentions.len(), second.report.mentions.len());
    assert_eq!(
        log.lock().unwrap().len(),
        2,
        "completed scenes do not dispatch again"
    );
}

#[tokio::test]
async fn import_extraction_does_not_checkpoint_partial_segment() {
    let (_tmp, svc, mut extract, ids) =
        extraction_fixture("Chapter 1\n\nKade crossed the lane. Mara opened the gate.\n").await;
    assert_eq!(ids.len(), 1);
    extract.limit = Some(1);

    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER fail_second_import_mention BEFORE INSERT ON import_entity_mention
                 WHEN NEW.surface_form = 'Mara'
                 BEGIN SELECT RAISE(ABORT, 'injected mention write failure'); END;",
            )
        })
        .await
        .unwrap();
    let failure = svc
        .import_extract_entities(extract.clone())
        .await
        .unwrap_err();
    assert!(format!("{failure:#}").contains("injected mention write failure"));
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER fail_second_import_mention"))
        .await
        .unwrap();

    let retry = svc.import_extract_entities(extract).await.unwrap();
    let names = retry
        .report
        .mentions
        .iter()
        .map(|mention| mention.surface_form.as_str())
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(names, std::collections::BTreeSet::from(["Kade", "Mara"]));
    assert_eq!(retry.report.mentions.len(), 2);
    assert_eq!(retry.report.review_items_created, 2);
}

async fn extraction_fixture(
    text: &str,
) -> (
    TempDir,
    SqliteSpindleService,
    ImportExtractEntitiesInput,
    Vec<String>,
) {
    use crate::sqlite::import::slicer::IngestSourcesOptions;
    use crate::sqlite::import::{analyze_structure, ingest_sources};
    use crate::sqlite::import_service::{
        import_hydration_mode_name, import_pass_name, import_progress, import_session_status_name,
    };
    use crate::sqlite::repository::CreateImportSessionParams;
    use spindle_core::models::{ImportHydrationMode, ImportPassName, ImportSessionStatus};

    let (tmp, svc) = fresh_service_local().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "Resumable import".into(),
            project_type: "novel".into(),
            genre: "fiction".into(),
            reader_contract: ReaderContract {
                promise: "An unassuming journey".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let branch = svc
        .repository()
        .get_active_branch(&project.project_id)
        .await
        .unwrap();

    // Seed structural analysis using the same ingestion and persistence as
    // import_manuscript, with an explicit temp directory for the source copy.
    let path = tmp.path().join("manuscript.txt");
    std::fs::write(&path, text).unwrap();
    let documents = ingest_sources(&[path], IngestSourcesOptions::new(tmp.path())).unwrap();
    let analysis = analyze_structure(documents);
    let session = svc
        .repository()
        .create_import_session(CreateImportSessionParams {
            project_id: Some(project.project_id.clone()),
            target_branch_id: Some(branch.id),
            source_format: None,
            active_pass: import_pass_name(&ImportPassName::StructuralAnalysis),
            progress: serde_json::to_value(import_progress(
                1,
                0,
                analysis.total_segments(),
                0,
                0,
                0,
            ))
            .unwrap(),
            session_status: import_session_status_name(&ImportSessionStatus::Running),
            hydrate_mode: import_hydration_mode_name(&ImportHydrationMode::ExistingProject),
            source_count: 1,
        })
        .await
        .unwrap();
    let (structure, _) = svc
        .persist_structural_analysis(&session.id, &project.project_id, &analysis)
        .await
        .unwrap();
    let scene_ids = structure
        .chapters
        .iter()
        .flat_map(|c| &c.scenes)
        .map(|scene| scene.segment_id.clone())
        .collect();
    (
        tmp,
        svc,
        ImportExtractEntitiesInput {
            project_id: project.project_id,
            session_id: session.id,
            segment_ids: vec![],
            limit: None,
        },
        scene_ids,
    )
}

async fn reopen_extraction(tmp: &TempDir) -> SqliteSpindleService {
    let pool = SqlitePool::open(&tmp.path().join("svc.db")).await.unwrap();
    SqliteSpindleService::new(Repository::with_model_router(
        pool,
        tmp.path().join("data"),
        crate::ai::ModelRouter::local_only(),
    ))
}

fn extraction_status(input: &ImportExtractEntitiesInput) -> ImportStatusInput {
    ImportStatusInput {
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
    }
}

#[tokio::test]
async fn extraction_empty_filter_reopens_without_replaying() {
    let (tmp, svc, mut input, ids) =
        extraction_fixture("Chapter 1\n\nKade crossed the lane. he opened the gate and went home.\n\n* * *\n\nthe rain fell across the field. it softened the road.\n")
            .await;
    assert_eq!(ids.len(), 2);
    input.segment_ids = vec![ids[1].clone(), ids[1].clone()];
    input.limit = Some(0);
    let log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let none = svc.import_extract_entities(input.clone()).await.unwrap();
    assert!(none.report.completed_segment_ids.is_empty());
    assert!(log.lock().unwrap().is_empty());
    input.limit = Some(1);
    let one = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(log.lock().unwrap().len(), 1);
    assert!(one.report.mentions.is_empty());
    assert_eq!(one.report.completed_segment_ids, vec![ids[1].clone()]);
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(status.session.progress.processed_segments, 1);
    assert_eq!(
        status.entity_extraction.unwrap().completed_segment_ids,
        one.report.completed_segment_ids
    );
    svc.import_extract_entities(input.clone()).await.unwrap();
    assert!(log.lock().unwrap().is_empty());
    input.segment_ids.clear();
    let all = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(all.report.completed_segment_ids.len(), 2);
    assert_eq!(all.report.mentions.len(), 1);
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn extraction_abort_on_review_preserves_pre_attempt_state() {
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nKade crossed the lane. Mara stood at the gate.\n").await;
    let before = svc.import_status(extraction_status(&input)).await.unwrap();
    svc.repository().pool().write(|conn| conn.execute_batch(
       "CREATE TRIGGER fail_review BEFORE INSERT ON import_review_item WHEN NEW.pass_name='entity_extraction'
        BEGIN SELECT RAISE(ABORT,'reject review'); END;")).await.unwrap();
    let err = svc
        .import_extract_entities(input.clone())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("reject review"));
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(
        serde_json::to_value(&before).unwrap(),
        serde_json::to_value(&status).unwrap()
    );
    assert!(
        svc.repository()
            .list_import_entity_mentions(&input.session_id)
            .await
            .unwrap()
            .is_empty()
    );
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER fail_review"))
        .await
        .unwrap();
    let ok = svc.import_extract_entities(input).await.unwrap();
    assert_eq!(ok.report.mentions.len(), 2);
    assert_eq!(ok.report.review_items_created, 2);
}

#[tokio::test]
async fn extraction_unmarked_legacy_rows_reconcile_without_erasing_decisions() {
    use crate::sqlite::repository::{
        CreateImportEntityMentionParams, CreateImportReviewItemParams,
    };
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nKade crossed the lane. Mara stood nearby.\n").await;
    let original = svc
        .repository()
        .create_import_entity_mention(CreateImportEntityMentionParams {
            session_id: input.session_id.clone(),
            segment_id: ids[0].clone(),
            entity_kind: "character".into(),
            surface_form: "Kade".into(),
            normalized_name: "kade".into(),
            alias_hint: None,
            surrounding_text: None,
            confidence: 0.63,
            extraction_pass: "extract-1".into(),
        })
        .await
        .unwrap();
    let manual = svc
        .repository()
        .create_import_review_item(CreateImportReviewItemParams {
            session_id: input.session_id.clone(),
            pass_name: "entity_extraction".into(),
            item_kind: "entity".into(),
            severity: "requires_review".into(),
            status: "resolved".into(),
            title: "Keep Kade".into(),
            description: "Checked".into(),
            related_segment_ids: ids.clone(),
            related_entity_ids: vec![original.id.clone()],
            confidence: Some(0.63),
            proposed_correction: None,
            resolver_notes: Some("author accepted".into()),
        })
        .await
        .unwrap();
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let pending = svc.import_status(extraction_status(&input)).await.unwrap();
    assert!(
        pending
            .entity_extraction
            .is_none_or(|report| report.completed_segment_ids.is_empty())
    );
    let log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let output = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(output.report.mentions.len(), 2);
    assert_eq!(output.report.review_items_created, 2);
    assert!(
        output
            .report
            .mentions
            .iter()
            .any(|m| m.mention_id == original.id)
    );
    assert_eq!(output.report.completed_segment_ids, ids);
    let review = svc
        .repository()
        .get_import_review_item(&manual.id)
        .await
        .unwrap();
    assert_eq!(review.status, "resolved");
    assert_eq!(review.resolver_notes.as_deref(), Some("author accepted"));
    let replay = svc.import_extract_entities(input).await.unwrap();
    assert_eq!(
        serde_json::to_value(output).unwrap(),
        serde_json::to_value(replay).unwrap()
    );
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn extraction_refuses_changed_source_before_dispatch() {
    let (_tmp, svc, input, _) = extraction_fixture("Chapter 1\n\nMara crossed the lane.\n").await;
    let docs = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap();
    let source = &docs[0].normalized_text_ref;
    let text = std::fs::read_to_string(source).unwrap();
    std::fs::write(source, text.replace("Mara", "Kade")).unwrap();
    let log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    assert!(svc.import_extract_entities(input.clone()).await.is_err());
    assert!(log.lock().unwrap().is_empty());
    assert!(
        svc.repository()
            .list_import_entity_mentions(&input.session_id)
            .await
            .unwrap()
            .is_empty()
    );
    std::fs::write(source, text).unwrap();
    let output = svc.import_extract_entities(input).await.unwrap();
    assert_eq!(output.report.mentions[0].surface_form, "Mara");
    assert_eq!(log.lock().unwrap().len(), 1);
}

#[tokio::test]
async fn extraction_two_connections_share_one_claim_and_one_fallback_warning() {
    use tokio::io::{AsyncReadExt, AsyncWriteExt};
    use tokio::net::TcpListener;
    use tokio::time::{Duration, timeout};

    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    let peer = reopen_extraction(&tmp).await;
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let config = tmp.path().join("test.toml");
    std::fs::write(
        &config,
        format!(
            r#"
[health_check]
enabled = false
[[agents]]
id = "mock"
name = "Mock"
provider = "openai-compatible"
endpoint = "http://{}/v1"
model = "extract"
ratings = ["general"]
[[routing]]
route = "import_extract"
agent = "mock"
"#,
            listener.local_addr().unwrap()
        ),
    )
    .unwrap();
    for service in [&svc, &peer] {
        service
            .repository()
            .model_router()
            .configure(config.to_str())
            .unwrap();
    }
    let received = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
    let seen = received.clone();
    let (arrived_tx, arrived_rx) = tokio::sync::oneshot::channel();
    let (release_tx, release_rx) = tokio::sync::oneshot::channel();
    let worker = tokio::spawn(async move {
        let mut first = Some((arrived_tx, release_rx));
        loop {
            let (mut request, _) = listener.accept().await.unwrap();
            let mut data = vec![0; 16384];
            let n = request.read(&mut data).await.unwrap();
            assert!(data[..n].starts_with(b"POST "));
            seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
            if let Some((tx, rx)) = first.take() {
                tx.send(()).unwrap();
                rx.await.unwrap();
            }
            let body = "content policy";
            let response = format!(
                "HTTP/1.1 400 Bad Request\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            );
            request.write_all(response.as_bytes()).await.unwrap();
        }
    });
    let a = input.clone();
    let first = tokio::spawn(async move { svc.import_extract_entities(a).await });
    let wait = Duration::from_secs(10);
    timeout(wait, arrived_rx).await.unwrap().unwrap();
    // A second connection can write during the provider call. No SQL
    // transaction may be held while waiting for extraction.
    peer.repository()
        .pool()
        .write(|conn| conn.execute_batch("BEGIN IMMEDIATE; COMMIT;"))
        .await
        .unwrap();
    let b = input.clone();
    let second = tokio::spawn(async move { peer.import_extract_entities(b).await });
    release_tx.send(()).unwrap();
    let one = timeout(wait, first).await.unwrap().unwrap().unwrap();
    let two = timeout(wait, second).await.unwrap().unwrap().unwrap();
    worker.abort();
    assert_eq!(received.load(std::sync::atomic::Ordering::SeqCst), 1);
    assert_eq!(one.report.completed_segment_ids, ids);
    assert_eq!(one.report.review_items_created, 1);
    assert_eq!(one.review_items.len(), 1);
    assert!(one.review_items[0].title.contains("refused"));
    assert_eq!(
        serde_json::to_value(one).unwrap(),
        serde_json::to_value(two).unwrap()
    );

    let reopened = reopen_extraction(&tmp).await;
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_eq!(status.entity_extraction.unwrap().completed_segment_ids, ids);
    assert_eq!(status.session.progress.processed_segments, 1);
    assert_eq!(
        status
            .review_items
            .iter()
            .filter(|item| item.title.contains("refused"))
            .count(),
        1
    );
}

struct FallbackProvider {
    endpoint: String,
    config: std::path::PathBuf,
    requests: std::sync::Arc<std::sync::atomic::AtomicUsize>,
    response_sent: std::sync::Arc<tokio::sync::Notify>,
    worker: tokio::task::JoinHandle<()>,
}

impl FallbackProvider {
    async fn start(tmp: &TempDir) -> Self {
        Self::start_with_reply(
            tmp,
            "import_extract",
            "400 Bad Request",
            r#"{"error":{"code":"content_policy","request_id":"new-format"}}"#,
        )
        .await
    }

    async fn start_with_reply(
        tmp: &TempDir,
        route: &str,
        status: &'static str,
        body: impl Into<String>,
    ) -> Self {
        use tokio::io::{AsyncReadExt, AsyncWriteExt};
        let body = body.into();
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let base = format!("http://{}/v1", listener.local_addr().unwrap());
        let config = tmp.path().join("fallback.toml");
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "fallback"
name = "Fallback"
provider = "openai-compatible"
endpoint = "{base}"
model = "extract"
ratings = ["general"]
[[routing]]
route = "{route}"
agent = "fallback"
"#
            ),
        )
        .unwrap();
        let requests = std::sync::Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let seen = requests.clone();
        let response_sent = std::sync::Arc::new(tokio::sync::Notify::new());
        let sent = response_sent.clone();
        let worker = tokio::spawn(async move {
            loop {
                let (mut request, _) = listener.accept().await.unwrap();
                let mut data = vec![0; 16384];
                let n = request.read(&mut data).await.unwrap();
                assert!(data[..n].starts_with(b"POST "));
                seen.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let response = format!(
                    "HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                    body.len()
                );
                request.write_all(response.as_bytes()).await.unwrap();
                sent.notify_one();
            }
        });
        Self {
            endpoint: format!("{base}/chat/completions"),
            config,
            requests,
            response_sent,
            worker,
        }
    }

    fn configure(&self, svc: &SqliteSpindleService) {
        svc.repository()
            .model_router()
            .configure(self.config.to_str())
            .unwrap();
    }

    async fn seed_legacy_warning(
        &self,
        svc: &SqliteSpindleService,
        input: &ImportExtractEntitiesInput,
        segments: &[String],
        detail: &str,
    ) -> crate::sqlite::records::ImportReviewItem {
        seed_fallback_review(svc, input, segments, legacy_refusal(&self.endpoint, detail)).await
    }

    fn posts(&self) -> usize {
        self.requests.load(std::sync::atomic::Ordering::SeqCst)
    }
}

impl Drop for FallbackProvider {
    fn drop(&mut self) {
        self.worker.abort();
    }
}

fn legacy_refusal(endpoint: &str, detail: &str) -> String {
    format!(
        "The import model ({endpoint}) refused this segment on content-policy grounds; local extraction still ran. Route import to an explicit-cleared agent (see `route_import_to_explicit`) to avoid this. Detail: {detail}"
    )
}

async fn seed_fallback_review(
    svc: &SqliteSpindleService,
    input: &ImportExtractEntitiesInput,
    segments: &[String],
    description: String,
) -> crate::sqlite::records::ImportReviewItem {
    svc.repository()
        .create_import_review_item(crate::sqlite::repository::CreateImportReviewItemParams {
            session_id: input.session_id.clone(),
            pass_name: "entity_extraction".into(),
            item_kind: "entity".into(),
            severity: "warning".into(),
            status: "open".into(),
            title: "Model refused entity extraction (content policy)".into(),
            description,
            related_segment_ids: segments.to_vec(),
            related_entity_ids: vec![],
            confidence: None,
            proposed_correction: None,
            resolver_notes: None,
        })
        .await
        .unwrap()
}

async fn decide_import_review(
    svc: &SqliteSpindleService,
    input: &ImportExtractEntitiesInput,
    id: &str,
    resolution: spindle_core::models::ImportReviewStatus,
    notes: Option<&str>,
) {
    use spindle_core::models::{ImportApplyReviewDecisionsInput, ImportReviewDecisionInput};
    svc.import_apply_review_decisions(ImportApplyReviewDecisionsInput {
        placement_target: None,
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
        decisions: vec![ImportReviewDecisionInput {
            review_item_id: id.to_owned(),
            resolution,
            correction: None,
            resolver_notes: notes.map(str::to_owned),
        }],
    })
    .await
    .unwrap();
}

async fn settle_initial_import_reviews(
    svc: &SqliteSpindleService,
    input: &ImportExtractEntitiesInput,
) {
    let reviews = svc
        .repository()
        .list_import_review_items(&input.session_id)
        .await
        .unwrap();
    for review in reviews {
        decide_import_review(
            svc,
            input,
            &review.id,
            spindle_core::models::ImportReviewStatus::Resolved,
            None,
        )
        .await;
    }
}

#[tokio::test]
async fn extraction_fallback_recovery_preserves_the_accepted_legacy_review() {
    use spindle_core::models::{ImportReviewStatus, ImportSessionStatus};
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let first = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 1")
        .await;
    let accepted = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 2")
        .await;
    let notes = "author accepted fallback\nKeep the earlier wording in this record.";
    decide_import_review(
        &svc,
        &input,
        &accepted.id,
        ImportReviewStatus::Resolved,
        Some(notes),
    )
    .await;
    let accepted = svc
        .repository()
        .get_import_review_item(&accepted.id)
        .await
        .unwrap();
    let legacy = v60_import_snapshot(&svc);
    drop(svc);
    let svc = reopen_extraction(&legacy).await;
    let before = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(before.session.progress.open_review_items, 1);
    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
        "CREATE TRIGGER reject_fallback_progress BEFORE UPDATE OF progress ON import_session
         BEGIN SELECT RAISE(ABORT, 'reject fallback progress'); END;"
    )
        })
        .await
        .unwrap();
    drop(svc);
    let svc = reopen_extraction(&legacy).await;
    provider.configure(&svc);
    let err = svc
        .import_extract_entities(input.clone())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("reject fallback progress"));
    assert_eq!(provider.posts(), 1);
    drop(svc);

    let svc = reopen_extraction(&legacy).await;
    let rolled_back = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(
        serde_json::to_value(&rolled_back).unwrap(),
        serde_json::to_value(&before).unwrap()
    );
    assert!(rolled_back.entity_extraction.is_none());
    assert_eq!(
        serde_json::to_value(
            svc.repository()
                .get_import_review_item(&first.id)
                .await
                .unwrap()
        )
        .unwrap(),
        serde_json::to_value(&first).unwrap()
    );
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER reject_fallback_progress"))
        .await
        .unwrap();
    provider.configure(&svc);
    let completed = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 2);
    assert_eq!(completed.report.completed_segment_ids, ids);
    assert!(completed.report.mentions.is_empty());
    assert_eq!(completed.report.review_items_created, 2);
    assert!(completed.review_items.iter().any(|item| {
        item.review_item_id == accepted.id && matches!(item.status, ImportReviewStatus::Resolved)
    }));
    drop(svc);

    let svc = reopen_extraction(&legacy).await;
    provider.configure(&svc);
    let replay = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 2);
    assert_eq!(
        serde_json::to_value(&replay).unwrap(),
        serde_json::to_value(&completed).unwrap()
    );
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(status.session.progress.processed_segments, 1);
    assert_eq!(
        status.session.progress.total_review_items,
        before.review_items.len()
    );
    assert_eq!(status.session.progress.open_review_items, 0);
    assert!(matches!(
        status.session.status,
        ImportSessionStatus::Running
    ));
    assert_eq!(status.entity_extraction.unwrap().completed_segment_ids, ids);
    let kept = svc
        .repository()
        .get_import_review_item(&accepted.id)
        .await
        .unwrap();
    assert_automatic_fallback_skip(&svc, &first).await;
    assert_eq!(kept.status, "resolved");
    assert_eq!(kept.resolver_notes.as_deref(), Some(notes));
    assert_eq!(
        serde_json::to_value(kept).unwrap(),
        serde_json::to_value(accepted).unwrap()
    );
}

#[tokio::test]
async fn extraction_fallback_recovery_keeps_distinct_providers_and_scenes() {
    let (tmp, svc, mut input, ids) = extraction_fixture(
        "Chapter 1\n\nthe rain fell across the field. it softened the road.\n\n* * *\n\nthe train leaves at dusk. the last car has a broken door.\n"
    ).await;
    assert_eq!(ids.len(), 2);
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let target = &ids[..1];
    input.segment_ids = target.to_vec();
    let first = provider
        .seed_legacy_warning(&svc, &input, target, "content policy")
        .await;
    let duplicate = provider
        .seed_legacy_warning(&svc, &input, target, "blocked by the safety system")
        .await;
    let other_provider = seed_fallback_review(
        &svc,
        &input,
        target,
        legacy_refusal("http://127.0.0.1:1/v1/chat/completions", "content policy"),
    )
    .await;
    let other_scene = provider
        .seed_legacy_warning(&svc, &input, &ids[1..], "content policy")
        .await;
    let shared = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy")
        .await;
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    provider.configure(&svc);
    let complete = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 1);
    assert_eq!(complete.report.completed_segment_ids, target);
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_automatic_fallback_skip(&svc, &duplicate).await;
    let actual = status
        .review_items
        .into_iter()
        .filter(|review| {
            matches!(
                review.pass_name,
                spindle_core::models::ImportPassName::EntityExtraction
            )
        })
        .map(|review| review.review_item_id)
        .collect::<std::collections::BTreeSet<_>>();
    assert_eq!(
        actual,
        std::collections::BTreeSet::from([
            first.id,
            duplicate.id,
            other_provider.id,
            other_scene.id,
            shared.id
        ])
    );
    assert_eq!(status.session.progress.open_review_items, 4);
}

#[tokio::test]
async fn extraction_fallback_recovery_preserves_independent_edits() {
    use spindle_core::models::ImportReviewStatus;
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let mut history = Vec::new();
    for (resolution, notes) in [
        (ImportReviewStatus::Resolved, Some("accept one decision")),
        (
            ImportReviewStatus::Skipped,
            Some("prefer to skip the other"),
        ),
        (ImportReviewStatus::Open, Some("keep this follow-up")),
        (ImportReviewStatus::Open, None),
    ] {
        let row = provider
            .seed_legacy_warning(&svc, &input, &ids, "content policy")
            .await;
        decide_import_review(&svc, &input, &row.id, resolution, notes).await;
        history.push(
            svc.repository()
                .get_import_review_item(&row.id)
                .await
                .unwrap(),
        );
    }
    let duplicate = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy")
        .await;
    provider.configure(&svc);
    let complete = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 1);
    assert_eq!(complete.report.completed_segment_ids, ids);
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    assert_automatic_fallback_skip(&svc, &duplicate).await;
    let reviews = svc
        .repository()
        .list_import_review_items(&input.session_id)
        .await
        .unwrap()
        .into_iter()
        .filter(|row| row.pass_name == "entity_extraction" && row.id != duplicate.id)
        .collect::<Vec<_>>();
    assert_eq!(
        serde_json::to_value(reviews).unwrap(),
        serde_json::to_value(history).unwrap()
    );
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(status.session.progress.open_review_items, 2);
}

const LEGACY_IMPORT_REVIEW_COLUMNS: &str = "id, session_id, pass_name, item_kind, severity, status, title, description, related_segment_ids, related_entity_ids, confidence, proposed_correction, resolver_notes, created_at, updated_at";

// V61 only introduces receipt storage. Copy the exercised rows into a database
// migrated through V60 so opening this fixture runs the real upgrade.
fn v60_import_snapshot(svc: &SqliteSpindleService) -> TempDir {
    let legacy = TempDir::new().unwrap();
    let mut conn = rusqlite::Connection::open(legacy.path().join("svc.db")).unwrap();
    crate::sqlite::migrations::runner()
        .set_target(refinery::Target::Version(60))
        .run(&mut conn)
        .unwrap();
    conn.execute(
        "ATTACH DATABASE ?1 AS fixture",
        [svc.repository().pool().db_path().to_str().unwrap()],
    )
    .unwrap();
    conn.execute_batch(&format!(
        "PRAGMA foreign_keys=ON;
         INSERT INTO main.project SELECT * FROM fixture.project;
         INSERT INTO main.bible_branch SELECT * FROM fixture.bible_branch;
         INSERT INTO main.import_session SELECT * FROM fixture.import_session;
         INSERT INTO main.import_source_document SELECT * FROM fixture.import_source_document;
         INSERT INTO main.import_segment SELECT * FROM fixture.import_segment;
         INSERT INTO main.import_review_item ({LEGACY_IMPORT_REVIEW_COLUMNS})
         SELECT {LEGACY_IMPORT_REVIEW_COLUMNS} FROM fixture.import_review_item;",
    ))
    .unwrap();
    let version: i64 = conn
        .query_row(
            "SELECT max(version) FROM refinery_schema_history",
            [],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(version, 60);
    legacy
}

#[tokio::test]
async fn extraction_fallback_recovery_does_not_assume_an_unattributed_provider() {
    use spindle_core::models::ImportReviewStatus;
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let description = "Same refusal produced by an older retry";
    let accepted = seed_fallback_review(&svc, &input, &ids, description.into()).await;
    let other = seed_fallback_review(&svc, &input, &ids, description.into()).await;
    decide_import_review(
        &svc,
        &input,
        &accepted.id,
        ImportReviewStatus::Resolved,
        Some("author accepted fallback"),
    )
    .await;
    provider.configure(&svc);
    let complete = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 1);
    assert_eq!(complete.report.completed_segment_ids, ids);
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(complete.review_items.len(), 3);
    assert!(
        status
            .review_items
            .iter()
            .any(|row| row.description.contains(&provider.endpoint)
                && row.description.contains("new-format"))
    );
    for id in [&accepted.id, &other.id] {
        let row = svc.repository().get_import_review_item(id).await.unwrap();
        assert_eq!(row.description, description);
    }
    let row = svc
        .repository()
        .get_import_review_item(&accepted.id)
        .await
        .unwrap();
    assert_eq!(
        row.resolver_notes.as_deref(),
        Some("author accepted fallback")
    );
    assert_eq!(status.session.progress.open_review_items, 2);
}

#[tokio::test]
async fn extraction_fallback_after_hydration_keeps_referenced_ids_and_refreshes_progress() {
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let oldest = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy")
        .await;
    let referenced = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy")
        .await;
    let hydrated = svc
        .import_hydrate_bible(fallback_hydration_input(&input))
        .await
        .unwrap();
    assert!(hydrated.report.review_item_ids.contains(&oldest.id));
    assert!(hydrated.report.review_item_ids.contains(&referenced.id));
    let before = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(before.session.progress.open_review_items, 2);
    provider.configure(&svc);
    let complete = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 1);
    assert_eq!(complete.report.completed_segment_ids, ids);
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(
        serde_json::to_value(&status.hydration_report).unwrap(),
        serde_json::to_value(Some(hydrated.report)).unwrap()
    );
    let survivor = svc
        .repository()
        .get_import_review_item(&oldest.id)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(survivor).unwrap(),
        serde_json::to_value(oldest).unwrap()
    );
    assert_automatic_fallback_skip(&svc, &referenced).await;
    assert_hydration_review_progress(&svc, &input, &status, 1).await;
}

fn fallback_hydration_input(
    input: &ImportExtractEntitiesInput,
) -> spindle_core::models::ImportHydrateBibleInput {
    spindle_core::models::ImportHydrateBibleInput {
        operation_key: None,
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
        target_project_id: Some(input.project_id.clone()),
        target_branch_id: None,
        create_project_name: None,
        hydrate_mode: None,
        include_scenes: false,
    }
}

async fn assert_hydration_review_progress(
    svc: &SqliteSpindleService,
    input: &ImportExtractEntitiesInput,
    status: &spindle_core::models::ImportStatusOutput,
    open: usize,
) {
    use spindle_core::models::{ImportPassName, ImportSessionProgress, ImportSessionStatus};
    let session = svc
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    assert_eq!(session.active_pass, "hydration");
    assert_eq!(session.session_status, "hydrated");
    let progress: ImportSessionProgress = serde_json::from_value(session.progress).unwrap();
    assert_eq!(progress.open_review_items, open);
    assert_eq!(progress.total_review_items, status.review_items.len());
    assert!(matches!(
        status.session.active_pass,
        ImportPassName::Hydration
    ));
    assert!(matches!(
        status.session.status,
        ImportSessionStatus::Hydrated
    ));
    assert_eq!(status.session.progress.open_review_items, open);
    assert_eq!(
        status.session.progress.total_review_items,
        status.review_items.len()
    );
}

#[tokio::test]
async fn extraction_progress_failure_rolls_back_all_segment_output() {
    let (tmp, svc, input, ids) = extraction_fixture("Chapter 1\n\nMara crossed the lane.\n").await;
    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER stop_progress BEFORE UPDATE OF progress ON import_session
         BEGIN SELECT RAISE(ABORT,'reject progress'); END;",
            )
        })
        .await
        .unwrap();
    let err = svc
        .import_extract_entities(input.clone())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("reject progress"));
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert!(status.entity_extraction.is_none());
    assert!(
        reopened
            .repository()
            .list_import_entity_mentions(&input.session_id)
            .await
            .unwrap()
            .is_empty()
    );
    reopened
        .repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER stop_progress"))
        .await
        .unwrap();
    let output = reopened.import_extract_entities(input).await.unwrap();
    assert_eq!(output.report.completed_segment_ids, ids);
    assert_eq!(output.report.review_items_created, 1);
}

#[tokio::test]
async fn extraction_upgrades_v60_without_inventing_completion() {
    let temp = TempDir::new().unwrap();
    let db = temp.path().join("legacy.db");
    let _warm = SqlitePool::open(&temp.path().join("warm.db"))
        .await
        .unwrap();
    {
        let mut conn = rusqlite::Connection::open(&db).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(60))
            .run(&mut conn)
            .unwrap();
        conn.execute_batch("INSERT INTO import_session
            (id,active_pass,progress,session_status,hydrate_mode,source_count,imported_at,updated_at)
            VALUES('import_session:legacy','entity_extraction','{}','running','existing_project',1,0,0);").unwrap();
    }
    for _ in 0..2 {
        let pool = SqlitePool::open(&db).await.unwrap();
        let (sessions,tables)=pool.read(|conn|conn.query_row(
            "SELECT (SELECT count(*) FROM import_session WHERE id='import_session:legacy'),
                    (SELECT count(*) FROM sqlite_schema WHERE type='table' AND name='import_segment_completion')",
            [],|row|Ok((row.get::<_,u32>(0)?,row.get::<_,u32>(1)?)))).await.unwrap();
        assert_eq!((sessions, tables), (1, 1));
        pool.read(|conn| {
            let count: i64 =
                conn.query_row("SELECT count(*) FROM import_segment_completion", [], |r| {
                    r.get(0)
                })?;
            assert_eq!(count, 0);
            let check: String = conn.query_row("PRAGMA integrity_check", [], |row| row.get(0))?;
            assert_eq!(check, "ok");
            assert!(!conn.prepare("PRAGMA foreign_key_check")?.exists([])?);
            Ok(())
        })
        .await
        .unwrap();
    }
}

#[tokio::test]
async fn extraction_never_silently_rebinds_reviews_to_a_different_source_revision() {
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nMara crossed the lane. it was raining.\n").await;
    let output = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(output.report.completed_segment_ids, ids);
    let docs = svc
        .repository()
        .list_import_source_documents(&input.session_id)
        .await
        .unwrap();
    let source = &docs[0].normalized_text_ref;
    let original = std::fs::read_to_string(source).unwrap();
    let revised = original.replace("lane", "ford");
    assert_ne!(original, revised);
    let mut connection = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let update = |conn: &mut rusqlite::Connection, text: &str| {
        std::fs::write(source, text).unwrap();
        let digest = crate::sqlite::import::sha256_hex(text.as_bytes());
        assert_eq!(
            conn.execute(
                "UPDATE import_source_document SET normalized_sha256=?1 WHERE id=?2",
                [&digest, &docs[0].id]
            )
            .unwrap(),
            1
        );
    };
    update(&mut connection, &revised);
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(status.session.progress.processed_segments, 0);
    assert!(
        status
            .entity_extraction
            .is_none_or(|report| report.completed_segment_ids.is_empty())
    );
    let log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let error = svc
        .import_extract_entities(input.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("source revision"));
    assert!(log.lock().unwrap().is_empty());
    update(&mut connection, &original);
    let again = svc.import_extract_entities(input).await.unwrap();
    assert_eq!(
        serde_json::to_value(again).unwrap(),
        serde_json::to_value(output).unwrap()
    );
    assert!(log.lock().unwrap().is_empty());
}

#[tokio::test]
async fn extraction_recovering_an_unmarked_batch_preserves_a_finished_session() {
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe rain softened the road.\n").await;
    let progress = crate::sqlite::import_service::import_progress(1, 1, 1, 1, 0, 0);
    let before = svc
        .repository()
        .update_import_session_state(
            &input.session_id,
            "hydration",
            serde_json::to_value(&progress).unwrap(),
            "hydrated",
        )
        .await
        .unwrap();
    let output = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(output.report.completed_segment_ids, ids);
    drop(svc);
    let after = reopen_extraction(&tmp)
        .await
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    assert_eq!(after.active_pass, before.active_pass);
    assert_eq!(after.session_status, before.session_status);
    assert_eq!(after.progress, before.progress);
}

#[tokio::test]
async fn extraction_an_incomplete_legacy_mention_cannot_enter_consolidation() {
    use spindle_core::models::ImportConsolidateEntitiesInput;
    let (_tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nKade crossed the lane. Mara stood nearby.\n").await;
    svc.repository()
        .create_import_entity_mention(crate::sqlite::repository::CreateImportEntityMentionParams {
            session_id: input.session_id.clone(),
            segment_id: ids[0].clone(),
            entity_kind: "character".into(),
            surface_form: "Kade".into(),
            normalized_name: "kade".into(),
            alias_hint: None,
            surrounding_text: None,
            confidence: 0.63,
            extraction_pass: "extract-1".into(),
        })
        .await
        .unwrap();
    let consolidate = ImportConsolidateEntitiesInput {
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
        entity_kinds: vec![],
    };
    let error = svc
        .import_consolidate_entities(consolidate.clone())
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("extraction"));
    assert!(
        svc.repository()
            .list_import_entity_clusters(&input.session_id)
            .await
            .unwrap()
            .is_empty()
    );
    let complete = svc.import_extract_entities(input).await.unwrap();
    assert_eq!(complete.report.mentions.len(), 2);
    svc.import_consolidate_entities(consolidate.clone())
        .await
        .unwrap();
    assert_eq!(
        svc.repository()
            .list_import_entity_clusters(&consolidate.session_id)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn extraction_mentions_alone_do_not_prove_completion() {
    let (_tmp, svc, input, _) = extraction_fixture("Chapter 1\n\nMara crossed the lane.\n").await;
    let output = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(output.report.mentions.len(), 1);
    let mentions = svc
        .repository()
        .list_import_entity_mentions(&input.session_id)
        .await
        .unwrap();
    let reviews = svc
        .repository()
        .list_import_review_items(&input.session_id)
        .await
        .unwrap();
    let summary =
        crate::sqlite::import_service::entity_extraction_report_from_records(&mentions, &reviews);
    assert!(
        summary.completed_segment_ids.is_empty(),
        "records have no segment receipts"
    );
    assert_eq!(summary.mentions.len(), output.report.mentions.len());
    assert_eq!(
        summary.review_items_created,
        output.report.review_items_created
    );
}

#[test]
fn extraction_waiting_for_a_claim_cannot_starve_blocking_work() {
    // A real provider can require the blocking pool to resolve an endpoint.
    // One queued duplicate must not hold its last thread until that provider
    // returns. All waits below release the first claim even on failure.
    let rt = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .max_blocking_threads(1)
        .build()
        .unwrap();
    rt.block_on(async {
        let (_tmp, svc, input, _) =
            extraction_fixture("Chapter 1\n\nMara crossed the lane.\n").await;
        let repo = svc.repository();
        let first = repo.claim_extraction(&input.session_id).await.unwrap();
        let mut waiting = std::pin::pin!(repo.claim_extraction(&input.session_id));
        tokio::select! {
            biased;
            result = &mut waiting => panic!("duplicate claim completed while held: {result:?}"),
            _ = tokio::task::yield_now() => (),
        }
        let observed = std::sync::Arc::downgrade(&first);
        let (done, finished) = tokio::sync::oneshot::channel();
        let blocking = tokio::task::spawn_blocking(move || {
            let before_release = observed.upgrade().is_some();
            let _ = done.send(());
            before_release
        });
        // A watchdog releases the original handle if the waiter stalls.
        // The blocking task records the actual observed order in either case.
        let _ = tokio::time::timeout(std::time::Duration::from_secs(3), finished).await;
        drop(first);
        let next = tokio::time::timeout(std::time::Duration::from_secs(3), waiting)
            .await
            .unwrap()
            .unwrap();
        drop(next);
        assert!(
            blocking.await.unwrap(),
            "the blocking task ran only after the original claim was released"
        );
    });
}

#[tokio::test]
async fn extraction_fallback_success_reconciles_legacy_duplicates() {
    use spindle_core::models::ImportReviewStatus;
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let redundant = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 1")
        .await;
    let accepted = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 2")
        .await;
    decide_import_review(
        &svc,
        &input,
        &accepted.id,
        ImportReviewStatus::Resolved,
        Some("author accepted fallback"),
    )
    .await;
    // Leave the route on its ordinary successful local default. The legacy
    // endpoint has already been identified by both generated review rows.
    let dispatches = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let extraction = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 0);
    assert_eq!(extraction.report.completed_segment_ids, ids);
    let _ = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(dispatches.lock().unwrap().len(), 1);
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_eq!(status.entity_extraction.unwrap().completed_segment_ids, ids);
    let decision = reopened
        .repository()
        .get_import_review_item(&accepted.id)
        .await
        .unwrap();
    assert_eq!(
        decision.resolver_notes.as_deref(),
        Some("author accepted fallback")
    );
    assert_eq!(
        status.session.progress.open_review_items, 0,
        "a successful retry must not seal a redundant fallback as outstanding: {}",
        redundant.id
    );
    assert_automatic_fallback_skip(&reopened, &redundant).await;
}

#[tokio::test]
async fn extraction_fallback_concurrent_hydration_can_resolve_all_review_ids() {
    use super::super::import_hydration::HYDRATION_REVIEW_SNAPSHOT_TEST_GATE;
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let first = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 1")
        .await;
    let duplicate = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 2")
        .await;
    assert!(
        HYDRATION_REVIEW_SNAPSHOT_TEST_GATE
            .set((
                input.session_id.clone(),
                tokio::sync::Barrier::new(2),
                tokio::sync::Barrier::new(2),
            ))
            .is_ok()
    );
    let (_, snapshot, resume) = HYDRATION_REVIEW_SNAPSHOT_TEST_GATE.get().unwrap();
    let extractor = reopen_extraction(&tmp).await;
    let hydrator = reopen_extraction(&tmp).await;
    let hydrate = fallback_hydration_input(&input);
    let run = tokio::spawn(async move { hydrator.import_hydrate_bible(hydrate).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), snapshot.wait())
        .await
        .unwrap();

    provider.configure(&extractor);
    let extract = input.clone();
    let concurrent = tokio::spawn(async move { extractor.import_extract_entities(extract).await });
    tokio::time::timeout(
        std::time::Duration::from_secs(15),
        provider.response_sent.notified(),
    )
    .await
    .unwrap();
    assert_eq!(provider.posts(), 1);
    resume.wait().await;

    let hydrated = run.await.unwrap().unwrap();
    let extracted = concurrent.await.unwrap().unwrap();
    assert_eq!(extracted.report.completed_segment_ids, ids);
    assert!(hydrated.report.review_item_ids.contains(&first.id));
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_hydration_review_progress(&reopened, &input, &status, 1).await;
    let stored_ids = status
        .review_items
        .iter()
        .map(|row| row.review_item_id.clone())
        .collect::<std::collections::BTreeSet<_>>();
    let references = status
        .hydration_report
        .as_ref()
        .unwrap()
        .review_item_ids
        .clone();
    assert_eq!(references, hydrated.report.review_item_ids);
    assert!(references.contains(&duplicate.id));
    assert!(
        references.iter().all(|id| stored_ids.contains(id)),
        "completed hydration references a missing import review {}: {references:?}; present: {stored_ids:?}",
        duplicate.id
    );
    assert_automatic_fallback_skip(&reopened, &duplicate).await;
}

#[tokio::test]
async fn extraction_fallback_changed_endpoint_still_reconciles_legacy_duplicates() {
    use spindle_core::models::ImportReviewStatus;
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let active = FallbackProvider::start(&tmp).await;
    let prior_endpoint = "http://127.0.0.1:1/v1/chat/completions";
    let mut old = Vec::new();
    for detail in [
        "content policy: first attempt",
        "content policy: second attempt",
    ] {
        old.push(
            seed_fallback_review(&svc, &input, &ids, legacy_refusal(prior_endpoint, detail)).await,
        );
    }
    decide_import_review(
        &svc,
        &input,
        &old[1].id,
        ImportReviewStatus::Resolved,
        Some("accepted on the previous endpoint"),
    )
    .await;
    active.configure(&svc);
    let result = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(active.posts(), 1);
    assert_eq!(result.report.completed_segment_ids, ids);
    assert_eq!(result.report.review_items_created, 3);
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(status.session.progress.open_review_items, 1);
    let open = status
        .review_items
        .iter()
        .find(|r| matches!(r.status, ImportReviewStatus::Open))
        .unwrap();
    assert!(open.description.contains(&active.endpoint));
    assert!(open.description.contains("new-format"));
    let prior = svc
        .repository()
        .get_import_review_item(&old[1].id)
        .await
        .unwrap();
    assert_eq!(prior.status, "resolved");
    assert_eq!(
        prior.resolver_notes.as_deref(),
        Some("accepted on the previous endpoint")
    );
    assert_automatic_fallback_skip(&svc, &old[0]).await;
}

#[tokio::test]
async fn extraction_fallback_reconciliation_never_replaces_the_last_undecided_warning() {
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let first = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 1")
        .await;
    let duplicate = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: old request 2")
        .await;
    let initial = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(initial.report.completed_segment_ids, ids);
    let skipped = assert_automatic_fallback_skip(&svc, &duplicate).await;

    // A repair may process an unmarked slice again. Its earlier automated
    // skip must not make the one genuine open review look redundant.
    let session = input.session_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "DELETE FROM import_segment_completion WHERE session_id=?1",
                [session],
            )
        })
        .await
        .unwrap();
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    provider.configure(&svc);
    let retried = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 1);
    assert_eq!(
        serde_json::to_value(retried).unwrap(),
        serde_json::to_value(initial).unwrap()
    );
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(status.session.progress.open_review_items, 1);
    let kept = svc
        .repository()
        .get_import_review_item(&first.id)
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(kept).unwrap(),
        serde_json::to_value(first).unwrap()
    );
    assert_eq!(
        serde_json::to_value(assert_automatic_fallback_skip(&svc, &duplicate).await).unwrap(),
        serde_json::to_value(skipped).unwrap()
    );
}

async fn assert_automatic_fallback_skip(
    svc: &SqliteSpindleService,
    original: &crate::sqlite::records::ImportReviewItem,
) -> crate::sqlite::records::ImportReviewItem {
    let saved = svc
        .repository()
        .get_import_review_item(&original.id)
        .await
        .unwrap();
    assert_eq!(saved.status, "skipped");
    assert!(
        saved.resolver_notes.as_deref().is_some_and(
            |note| note.contains("Automatically skipped") && note.contains("duplicate")
        )
    );
    let mut unchanged = saved.clone();
    unchanged.status = original.status.clone();
    unchanged.resolver_notes = original.resolver_notes.clone();
    unchanged.updated_at = original.updated_at;
    assert_eq!(
        serde_json::to_value(unchanged).unwrap(),
        serde_json::to_value(original).unwrap()
    );
    saved
}
#[tokio::test]
async fn extraction_fallback_hydration_publishes_report_and_review_progress_together() {
    let (tmp, svc, input, _) = extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    svc.repository().pool().write(|conn| conn.execute_batch(
        "CREATE TRIGGER abort_import_hydration_progress BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'reject hydration progress'); END;"
    )).await.unwrap();
    let err = svc
        .import_hydrate_bible(fallback_hydration_input(&input))
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("reject hydration progress"));
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let session = svc
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    assert_eq!(session.active_pass, "hydration");
    assert_eq!(session.session_status, "running");
    assert!(
        session.hydration_report.is_some(),
        "the applied work must leave a durable receipt even if final progress fails"
    );
    assert!(
        svc.import_status(extraction_status(&input))
            .await
            .unwrap()
            .hydration_report
            .is_none()
    );
}

#[tokio::test]
async fn extraction_fallback_hydrated_progress_abort_preserves_review_and_receipt_boundary() {
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let provider = FallbackProvider::start(&tmp).await;
    let first = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: one")
        .await;
    let redundant = provider
        .seed_legacy_warning(&svc, &input, &ids, "content policy: two")
        .await;
    let hydrated = svc
        .import_hydrate_bible(fallback_hydration_input(&input))
        .await
        .unwrap();
    let before = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(before.session.progress.open_review_items, 2);
    svc.repository().pool().write(|conn| conn.execute_batch(
        "CREATE TRIGGER abort_later_review_progress BEFORE UPDATE OF progress ON import_session
         WHEN OLD.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'reject later review progress'); END;"
    )).await.unwrap();
    provider.configure(&svc);
    let err = svc
        .import_extract_entities(input.clone())
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("reject later review progress"));
    assert_eq!(provider.posts(), 1);
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let after = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(
        serde_json::to_value(after).unwrap(),
        serde_json::to_value(before).unwrap()
    );
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER abort_later_review_progress;"))
        .await
        .unwrap();
    provider.configure(&svc);
    let committed = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(committed.report.completed_segment_ids, ids);
    let replay = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(provider.posts(), 2);
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(committed).unwrap()
    );
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let after = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_hydration_review_progress(&svc, &input, &after, 1).await;
    assert_eq!(
        serde_json::to_value(after.hydration_report.unwrap()).unwrap(),
        serde_json::to_value(hydrated.report).unwrap()
    );
    assert_eq!(
        serde_json::to_value(
            svc.repository()
                .get_import_review_item(&first.id)
                .await
                .unwrap()
        )
        .unwrap(),
        serde_json::to_value(first).unwrap()
    );
    assert_automatic_fallback_skip(&svc, &redundant).await;
}

#[tokio::test]
async fn extraction_fallback_hydration_retry_preserves_author_edits_and_applied_review() {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};
    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nthe fight ended before dusk.\n").await;
    assert_eq!(ids.len(), 1);
    settle_initial_import_reviews(&svc, &input).await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    svc.repository().pool().write(|conn| conn.execute_batch(
        "CREATE TRIGGER abort_only_final_progress BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'reject only final progress'); END;"
    )).await.unwrap();
    let err = svc.import_hydrate_bible(hydrate.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("reject only final progress"));
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let rating_review_ids = |status: spindle_core::models::ImportStatusOutput| {
        status
            .review_items
            .into_iter()
            .filter(|item| item.title.starts_with("Review content rating for"))
            .map(|item| item.review_item_id)
            .collect::<Vec<_>>()
    };
    let applied = svc
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap()
        .hydration_report;
    let before_status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert!(before_status.hydration_report.is_none());
    let first_reviews = rating_review_ids(before_status);
    assert_eq!(
        first_reviews.len(),
        1,
        "the first attempt committed the rating review"
    );
    let branch = svc
        .repository()
        .get_active_branch(&input.project_id)
        .await
        .unwrap();
    let manuscript_edit = "the author edits the existing scene.";
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: input.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: manuscript_edit.into(),
        summary: manuscript_edit.into(),
        content_rating: ContentRating::General,
        ..Default::default()
    })
    .await
    .unwrap();
    decide_import_review(
        &svc,
        &input,
        &first_reviews[0],
        spindle_core::models::ImportReviewStatus::Resolved,
        Some("the author checked the rating"),
    )
    .await;
    let review_before = svc
        .repository()
        .get_import_review_item(&first_reviews[0])
        .await
        .unwrap();
    let retry_error = svc.import_hydrate_bible(hydrate.clone()).await.unwrap_err();
    assert!(format!("{retry_error:#}").contains("reject only final progress"));
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let after_abort = svc
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    assert_eq!(after_abort.hydration_report, applied);
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER abort_only_final_progress;"))
        .await
        .unwrap();
    let completed = svc.import_hydrate_bible(hydrate.clone()).await.unwrap();
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let scene = svc
        .repository()
        .find_scene_by_natural_key(&input.project_id, &branch.id, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_hydration_review_progress(&svc, &input, &status, 0).await;
    let expected: spindle_core::models::ImportHydrationReport =
        serde_json::from_value(applied.unwrap()).unwrap();
    assert_eq!(
        serde_json::to_value(&completed.report).unwrap(),
        serde_json::to_value(expected).unwrap()
    );
    assert_eq!(
        serde_json::to_value(&status.hydration_report).unwrap(),
        serde_json::to_value(Some(&completed.report)).unwrap()
    );
    let retried_reviews = rating_review_ids(status);
    assert_eq!(
        (scene.full_text.as_str(), retried_reviews),
        (manuscript_edit, first_reviews.clone()),
        "retry must not reapply completed destination writes"
    );
    let review = svc
        .repository()
        .get_import_review_item(&first_reviews[0])
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(review).unwrap(),
        serde_json::to_value(review_before).unwrap()
    );
    let replay = svc.import_hydrate_bible(hydrate).await.unwrap();
    assert_eq!(
        serde_json::to_value(replay).unwrap(),
        serde_json::to_value(completed).unwrap()
    );
}

#[tokio::test]
async fn extraction_fallback_hydration_retry_reuses_a_pending_created_project() {
    let (tmp, svc, input, _) = extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    let previous = svc
        .import_hydrate_bible(fallback_hydration_input(&input))
        .await
        .unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_project_id = None;
    hydrate.create_project_name = Some("Created hydration target".into());
    svc.repository().pool().write(|conn| conn.execute_batch(
        "CREATE TRIGGER abort_new_hydration_progress BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated' BEGIN SELECT RAISE(ABORT, 'reject new hydration progress'); END;"
    )).await.unwrap();
    let err = svc.import_hydrate_bible(hydrate.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("reject new hydration progress"));
    drop(svc);
    let svc = reopen_extraction(&tmp).await;
    let status = svc.import_status(extraction_status(&input)).await.unwrap();
    assert_eq!(
        serde_json::to_value(status.hydration_report).unwrap(),
        serde_json::to_value(Some(previous.report)).unwrap()
    );
    let projects = svc.repository().list_projects().await.unwrap();
    assert_eq!(projects.len(), 2);
    let created = projects
        .iter()
        .find(|row| row.id != input.project_id)
        .unwrap();
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER abort_new_hydration_progress;"))
        .await
        .unwrap();
    let recovered = svc.import_hydrate_bible(hydrate.clone()).await.unwrap();
    assert_eq!(recovered.report.project_id, created.id);
    assert_eq!(svc.repository().list_projects().await.unwrap().len(), 2);
    assert!(recovered.report.created_project);

    let next = svc.import_hydrate_bible(hydrate).await.unwrap();
    assert_ne!(next.report.project_id, created.id);
    assert_eq!(svc.repository().list_projects().await.unwrap().len(), 3);
}

#[tokio::test]
async fn extraction_fallback_hydration_retry_applies_work_after_an_early_abort() {
    let (_tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
        "CREATE TRIGGER abort_before_hydration_writes BEFORE UPDATE OF progress ON import_session
         WHEN NEW.active_pass='hydration' AND NEW.session_status='running'
         BEGIN SELECT RAISE(ABORT, 'reject before hydration writes'); END;"
    )
        })
        .await
        .unwrap();
    let err = svc.import_hydrate_bible(hydrate.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("reject before hydration writes"));
    let project = &input.project_id;
    let branch = svc
        .repository()
        .get_active_branch(project)
        .await
        .unwrap()
        .id;
    assert!(
        svc.repository()
            .get_import_session(&input.session_id)
            .await
            .unwrap()
            .hydration_report
            .is_none()
    );
    assert!(
        svc.repository()
            .find_scene_by_natural_key(project, &branch, 1, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER abort_before_hydration_writes;"))
        .await
        .unwrap();
    let applied = svc.import_hydrate_bible(hydrate).await.unwrap();
    assert_eq!(applied.report.project_id, *project);
    let scene = svc
        .repository()
        .find_scene_by_natural_key(project, &branch, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(scene.full_text.contains("the train leaves at dusk."));
}

use super::super::import_hydration::HydrationTestStage;

fn pause_hydration(
    input: &spindle_core::models::ImportHydrateBibleInput,
    stage: HydrationTestStage,
) -> super::super::import_hydration::HydrationTestGate {
    use super::super::import_hydration::HYDRATION_TEST_GATES;
    let gate = std::sync::Arc::new((tokio::sync::Barrier::new(2), tokio::sync::Barrier::new(2)));
    assert!(
        HYDRATION_TEST_GATES
            .lock()
            .unwrap()
            .insert(
                (
                    input.session_id.clone(),
                    input.create_project_name.clone().unwrap_or_default(),
                    stage,
                ),
                gate.clone(),
            )
            .is_none()
    );
    gate
}

#[tokio::test]
async fn hydration_late_aborted_publication_keeps_latest_report() {
    let (tmp, svc, input, _) = extraction_fixture("Chapter 1\n\nthe train leaves at dusk.\n").await;
    let original = svc
        .import_hydrate_bible(fallback_hydration_input(&input))
        .await
        .unwrap();
    let mut slow = fallback_hydration_input(&input);
    slow.target_project_id = None;
    slow.create_project_name = Some("Slow authored target".into());
    let gate = pause_hydration(&slow, HydrationTestStage::Apply);
    let (ready, resume) = &*gate;
    let slow_svc = reopen_extraction(&tmp).await;
    let run = tokio::spawn(async move { slow_svc.import_hydrate_bible(slow).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), ready.wait())
        .await
        .unwrap();

    let mut fast = fallback_hydration_input(&input);
    fast.target_project_id = None;
    fast.create_project_name = Some("Fast authored target".into());
    let fast = svc.import_hydrate_bible(fast).await.unwrap();
    assert_ne!(fast.report.project_id, original.report.project_id);
    let latest = svc.import_status(extraction_status(&input)).await.unwrap();
    let expected_report = serde_json::to_value(Some(&fast.report)).unwrap();
    assert_eq!(
        serde_json::to_value(latest.hydration_report).unwrap(),
        expected_report,
    );

    svc.repository().pool().write(|conn| conn.execute_batch(
        "CREATE TRIGGER abort_slow_hydration_progress BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated'
          AND (SELECT name FROM project WHERE id=json_extract(NEW.hydration_report,'$.project_id'))='Slow authored target'
         BEGIN SELECT RAISE(ABORT, 'reject slow hydration progress'); END;"
    )).await.unwrap();
    resume.wait().await;
    let err = run.await.unwrap().unwrap_err();
    assert!(format!("{err:#}").contains("reject slow hydration progress"));

    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let status = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_eq!(
        serde_json::to_value(status.hydration_report).unwrap(),
        expected_report,
        "aborted late publication must keep the latest completed report"
    );
}

#[tokio::test]
async fn hydration_late_staging_preserves_pending_receipt_and_author_edit() {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nthe fight ended before dusk.\n").await;
    settle_initial_import_reviews(&svc, &input).await;
    let mut original = fallback_hydration_input(&input);
    original.target_project_id = None;
    original.create_project_name = Some("Original target".into());
    svc.import_hydrate_bible(original).await.unwrap();

    let mut slow = fallback_hydration_input(&input);
    slow.target_project_id = None;
    slow.create_project_name = Some("Slow authored target".into());
    let gate = pause_hydration(&slow, HydrationTestStage::Apply);
    let (ready, resume) = &*gate;
    let slow_svc = reopen_extraction(&tmp).await;
    let run = tokio::spawn(async move { slow_svc.import_hydrate_bible(slow).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), ready.wait())
        .await
        .unwrap();

    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
        "CREATE TRIGGER abort_fast_hydration_progress BEFORE UPDATE OF progress ON import_session
         WHEN NEW.session_status='hydrated'
          AND NEW.project_id=json_extract(NEW.hydration_report,'$.project_id')
         BEGIN SELECT RAISE(ABORT, 'reject fast hydration progress'); END;"
    )
        })
        .await
        .unwrap();
    let mut fast = fallback_hydration_input(&input);
    fast.include_scenes = true;
    let err = svc.import_hydrate_bible(fast.clone()).await.unwrap_err();
    assert!(format!("{err:#}").contains("reject fast hydration progress"));
    let raw = svc
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    let receipt = raw.hydration_report.unwrap();
    assert_eq!(
        receipt["project_id"].as_str(),
        Some(input.project_id.as_str())
    );
    assert!(receipt.get("pending_publication").is_some());
    let rating_reviews = |status: spindle_core::models::ImportStatusOutput| {
        status
            .review_items
            .into_iter()
            .filter(|item| item.title.starts_with("Review content rating for"))
            .map(|item| item.review_item_id)
            .collect::<Vec<_>>()
    };
    let original_reviews =
        rating_reviews(svc.import_status(extraction_status(&input)).await.unwrap());
    assert_eq!(original_reviews.len(), 1);
    let author_text = "the author rewrote the existing scene.";
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: input.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: author_text.into(),
        summary: author_text.into(),
        content_rating: ContentRating::General,
        ..Default::default()
    })
    .await
    .unwrap();

    resume.wait().await;
    let slow_err = run.await.unwrap().unwrap_err();
    assert!(format!("{slow_err:#}").contains("awaiting publication; retry hydration"));
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let stored = reopened
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    assert_eq!(stored.hydration_report, Some(receipt));
    assert!(
        !reopened
            .repository()
            .list_projects()
            .await
            .unwrap()
            .iter()
            .any(|project| project.name == "Slow authored target"),
        "a losing hydration must leave no project or destination work",
    );
    reopened
        .repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER abort_fast_hydration_progress;"))
        .await
        .unwrap();
    reopened.import_hydrate_bible(fast).await.unwrap();
    let branch = reopened
        .repository()
        .get_active_branch(&input.project_id)
        .await
        .unwrap();
    let scene = reopened
        .repository()
        .find_scene_by_natural_key(&input.project_id, &branch.id, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    let current_reviews = rating_reviews(
        reopened
            .import_status(extraction_status(&input))
            .await
            .unwrap(),
    );
    assert_eq!(
        (scene.full_text.as_str(), current_reviews),
        (author_text, original_reviews),
        "recovery must preserve the saved draft and its existing rating review"
    );
}

#[tokio::test]
async fn hydration_uses_requested_branch_without_overwriting_active_prose() {
    use crate::sqlite::import::slicer::IngestSourcesOptions;
    use crate::sqlite::import::{analyze_structure, ingest_sources};
    use crate::sqlite::import_service::{
        import_hydration_mode_name, import_pass_name, import_progress, import_session_status_name,
    };
    use crate::sqlite::repository::CreateImportSessionParams;
    use spindle_core::models::{
        CreateBranchInput, ImportHydrateBibleInput, ImportHydrationMode, ImportPassName,
        ImportSessionStatus, SaveSceneDraftInput,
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

    const ORIGINAL: &str = "The main line already has prose at this story position.";
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: source_project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        full_text: ORIGINAL.into(),
        summary: "The established main line.".into(),
        ..Default::default()
    })
    .await
    .unwrap();
    let target = svc
        .create_branch(CreateBranchInput {
            project_id: source_project.project_id.clone(),
            name: "Separate import".into(),
            branch_type: "draft".into(),
            description: None,
            parent_branch_id: Some(source_branch.id.clone()),
        })
        .await
        .unwrap();

    let input = ImportHydrateBibleInput {
        operation_key: None,
        project_id: source_project.project_id.clone(),
        session_id: session.id,
        target_project_id: Some(source_project.project_id.clone()),
        target_branch_id: Some(target.branch_id.clone()),
        create_project_name: None,
        hydrate_mode: Some(ImportHydrationMode::ExistingProject),
        include_scenes: true,
    };
    let result = svc.import_hydrate_bible(input).await.unwrap();
    assert_eq!(result.report.target_branch_id, target.branch_id);

    let main = svc
        .repository()
        .find_scene_by_natural_key(&source_project.project_id, &source_branch.id, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        main.full_text, ORIGINAL,
        "hydrating a draft branch must preserve main"
    );

    let imported = svc
        .repository()
        .find_scene_by_natural_key(&source_project.project_id, &target.branch_id, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(imported.full_text.contains("Mara opened the gate."));
    let active = svc
        .repository()
        .get_active_branch(&source_project.project_id)
        .await
        .unwrap();
    assert_eq!(active.id, source_branch.id);
}

async fn hydration_storage_snapshot(
    svc: &SqliteSpindleService,
    input: &ImportExtractEntitiesInput,
) -> serde_json::Value {
    let session = svc
        .repository()
        .get_import_session(&input.session_id)
        .await
        .unwrap();
    let reviews = svc
        .repository()
        .list_import_review_items(&input.session_id)
        .await
        .unwrap();
    let tables = svc
        .repository()
        .pool()
        .read(|conn| {
            let mut rows = serde_json::Map::new();
            for table in [
                "project",
                "bible_branch",
                "book",
                "chapter",
                "character",
                "character_state",
                "relates_to",
                "knowledge_fact",
                "scene",
                "scene_version",
                "fts_scene",
                "planning_embedding_refresh",
                "search_embedding",
            ] {
                let mut stmt = conn.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
                let columns = stmt.column_count();
                let values = stmt
                    .query_map([], |row| {
                        (0..columns)
                            .map(|index| row.get::<_, rusqlite::types::Value>(index))
                            .collect::<rusqlite::Result<Vec<_>>>()
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.insert(table.to_string(), serde_json::json!(format!("{values:?}")));
            }
            Ok(rows)
        })
        .await
        .unwrap();
    serde_json::json!({"tables": tables, "session": session, "reviews": reviews})
}

#[tokio::test]
async fn hydration_rolls_back_destination_when_later_scene_fails() {
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara opened the citadel gate. Mara held the lantern.\n\nChapter 2\n\nKade watched the lighthouse. Kade counted the waves.\n",
    ).await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    hydrate.target_project_id = None;
    hydrate.create_project_name = Some("All-or-nothing imported target".into());
    let before = hydration_storage_snapshot(&svc, &input).await;
    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
                "CREATE TRIGGER abort_second_imported_scene BEFORE INSERT ON scene
         WHEN NEW.chapter_number=2 AND EXISTS (
            SELECT 1 FROM scene WHERE project_id=NEW.project_id AND chapter_number=1
         )
         BEGIN SELECT RAISE(ABORT, 'reject second imported scene after the first'); END;",
            )
        })
        .await
        .unwrap();
    let error = svc.import_hydrate_bible(hydrate.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("reject second imported scene after the first"));
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
    reopened
        .repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER abort_second_imported_scene;"))
        .await
        .unwrap();
    let applied = reopened.import_hydrate_bible(hydrate).await.unwrap();
    let counts = applied
        .report
        .record_counts
        .iter()
        .find(|row| row.entity_type == "scene")
        .unwrap();
    assert_eq!((counts.created, counts.updated), (2, 0));
    assert!(applied.report.created_project);
    assert_eq!(
        reopened.repository().list_projects().await.unwrap().len(),
        2
    );
}

#[tokio::test]
async fn hydration_cancellation_before_receipt_rolls_back_destination() {
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the citadel gate. Mara held the lantern.\n")
            .await;
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.include_scenes = true;
    hydrate.target_project_id = None;
    hydrate.create_project_name = Some("Cancelled target".into());
    let before = hydration_storage_snapshot(&svc, &input).await;
    let gate = pause_hydration(&hydrate, HydrationTestStage::Receipt);
    let service = reopen_extraction(&tmp).await;
    let in_flight = tokio::spawn(async move { service.import_hydrate_bible(hydrate).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), gate.0.wait())
        .await
        .unwrap();
    in_flight.abort();
    assert!(in_flight.await.unwrap_err().is_cancelled());
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    reopened
        .repository()
        .pool()
        .write(|conn| conn.execute_batch("BEGIN IMMEDIATE; ROLLBACK;"))
        .await
        .unwrap();
    assert_eq!(hydration_storage_snapshot(&reopened, &input).await, before);
}

#[tokio::test]
async fn hydration_existing_target_rechecks_replay_before_destination_work() {
    use spindle_core::models::SaveSceneDraftInput;
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nthe fight ended before dusk.\n").await;
    let mut slow = fallback_hydration_input(&input);
    slow.include_scenes = true;
    let gate = pause_hydration(&slow, HydrationTestStage::Apply);
    let slow_svc = reopen_extraction(&tmp).await;
    let request = slow.clone();
    let run = tokio::spawn(async move { slow_svc.import_hydrate_bible(request).await });
    tokio::time::timeout(std::time::Duration::from_secs(15), gate.0.wait())
        .await
        .unwrap();

    let winner = svc.import_hydrate_bible(slow).await.unwrap();
    let author_text = "The author's copy of the scene, kept after hydration.";
    let authored = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: input.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: author_text.into(),
            summary: author_text.into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let before_loser = hydration_storage_snapshot(&svc, &input).await;
    gate.1.wait().await;
    let late = run.await.unwrap().unwrap();
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    assert_eq!(
        hydration_storage_snapshot(&reopened, &input).await,
        before_loser
    );
    assert_eq!(
        serde_json::to_value(late.report).unwrap(),
        serde_json::to_value(winner.report).unwrap()
    );
    let scene = reopened
        .repository()
        .get_scene(&authored.scene_id)
        .await
        .unwrap();
    assert_eq!(scene.full_text, author_text);
    assert_eq!(
        reopened
            .repository()
            .list_scene_versions(&scene.id)
            .await
            .unwrap()
            .len(),
        1
    );
}

async fn hydration_test_branch(
    svc: &SqliteSpindleService,
    project_id: &str,
    parent: &str,
    name: &str,
) -> String {
    svc.create_branch(spindle_core::models::CreateBranchInput {
        project_id: project_id.into(),
        parent_branch_id: Some(parent.into()),
        name: name.into(),
        branch_type: "draft".into(),
        description: None,
    })
    .await
    .unwrap()
    .branch_id
}

#[tokio::test]
async fn hydration_both_scene_paths_keep_history_and_fts_on_target_branch() {
    use spindle_core::models::SaveSceneDraftInput;
    let (tmp, svc, input, _) = extraction_fixture(
        "Chapter 1\n\nMara found the imported citadel. Mara held the lantern.\n\nChapter 2\n\nKade watched the imported lighthouse. Kade counted the waves.\n",
    ).await;
    let project = &input.project_id;
    let main = svc
        .repository()
        .get_active_branch(project)
        .await
        .unwrap()
        .id;
    let target = hydration_test_branch(&svc, project, &main, "Import draft").await;
    let active = hydration_test_branch(&svc, project, &main, "Independent draft").await;
    svc.repository()
        .ensure_chapter(project, 1, 2)
        .await
        .unwrap();
    let mut authored = Vec::new();
    for (branch, chapter, text) in [
        (&main, 2, "This inherited harbor belongs to main."),
        (
            &target,
            1,
            "This prior citadel draft belongs in target history.",
        ),
        (&active, 1, "This independent tower must survive unchanged."),
    ] {
        svc.repository()
            .switch_active_branch(project, branch)
            .await
            .unwrap();
        let saved = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.clone(),
                book_number: 1,
                chapter_number: chapter,
                scene_order: 1,
                full_text: text.into(),
                summary: text.into(),
                ..Default::default()
            })
            .await
            .unwrap();
        authored.push((saved.scene_id, text));
    }
    let session_id = input.session_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            let n = conn.execute(
            "UPDATE import_segment SET confidence=CASE chapter_number WHEN 1 THEN 0.95 ELSE 0.1 END
             WHERE session_id=?1 AND segment_type='scene'", [session_id],
        )?;
            assert_eq!(n, 2);
            Ok(())
        })
        .await
        .unwrap();
    let inherited = svc
        .repository()
        .list_scenes_resolved_for_branch(project, &target)
        .await
        .unwrap();
    assert!(inherited.iter().any(|scene| scene.id == authored[0].0));
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_branch_id = Some(target.clone());
    hydrate.include_scenes = true;
    let applied = svc.import_hydrate_bible(hydrate).await.unwrap();
    assert_eq!(applied.report.branch_id, target);
    assert_eq!(applied.report.target_branch_id, target);
    let count = applied
        .report
        .record_counts
        .iter()
        .find(|row| row.entity_type == "scene")
        .unwrap();
    assert_eq!((count.created, count.updated, count.skipped), (1, 1, 0));
    assert_eq!(
        applied
            .report
            .notes
            .iter()
            .filter(|note| note.contains("chapter-level scene hydration"))
            .count(),
        1
    );
    assert!(
        applied
            .report
            .notes
            .iter()
            .any(|note| note.contains("Chapter 1.2 used chapter-level"))
    );
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let repo = reopened.repository();
    assert_eq!(repo.get_active_branch(project).await.unwrap().id, active);
    for i in [0, 2] {
        let (id, text) = &authored[i];
        assert_eq!(&repo.get_scene(id).await.unwrap().full_text, text);
        assert!(repo.list_scene_versions(id).await.unwrap().is_empty());
    }
    let first = repo
        .find_scene_by_natural_key(project, &target, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    let second = repo
        .find_scene_by_natural_key(project, &target, 1, 2, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(first.id, authored[1].0);
    assert!(first.full_text.contains("imported citadel"));
    assert!(second.full_text.contains("imported lighthouse"));
    let history = repo.list_scene_versions(&first.id).await.unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].full_text, authored[1].1);
    assert_eq!(history[0].branch_id, target);
    assert!(
        repo.list_scene_versions(&second.id)
            .await
            .unwrap()
            .is_empty()
    );
    let indexed = repo.pool().read(|conn| {
        let mut stmt = conn.prepare("SELECT branch_id, scene_id FROM fts_scene WHERE fts_scene MATCH 'imported' ORDER BY scene_id")?;
        stmt.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)))?
            .collect::<rusqlite::Result<Vec<_>>>()
    }).await.unwrap();
    let mut expected = vec![(target.clone(), first.id), (target, second.id)];
    expected.sort_by(|a, b| a.1.cmp(&b.1));
    assert_eq!(indexed, expected);
}

#[tokio::test]
async fn hydration_refuses_branch_from_another_project_before_destination_writes() {
    let (tmp, svc, input, _) = extraction_fixture("Chapter 1\n\nMara opened the gate.\n").await;
    let foreign = svc
        .create_project(CreateProjectInput {
            name: "Different manuscript".into(),
            project_type: "novel".into(),
            genre: "fiction".into(),
            reader_contract: ReaderContract {
                promise: "A separate manuscript".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_branch_id = Some(foreign.branch_id);
    hydrate.include_scenes = true;
    let before = hydration_storage_snapshot(&svc, &input).await;
    let error = svc.import_hydrate_bible(hydrate).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("target branch does not belong to the requested project")
    );
    drop(svc);
    assert_eq!(
        hydration_storage_snapshot(&reopen_extraction(&tmp).await, &input).await,
        before
    );
}

#[tokio::test]
async fn hydration_keeps_dossiers_pacing_summaries_and_embeddings_on_target_branch() {
    use crate::sqlite::repository::{
        UpsertImportNarrativeDossierParams, UpsertImportWorldDossierParams,
    };
    use serde_json::json;
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the glimmergate. Mara held the lantern.\n")
            .await;
    let project = &input.project_id;
    let main = svc
        .repository()
        .get_active_branch(project)
        .await
        .unwrap()
        .id;
    let target = hydration_test_branch(&svc, project, &main, "Dossier import").await;
    svc.repository().upsert_import_world_dossier(UpsertImportWorldDossierParams {
        session_id: input.session_id.clone(),
        world_rules: json!([{
            "rule_name":"Keeping the Gate", "rule_type":"magic",
            "description":"Only a lit lantern opens the glimmergate.", "confidence":0.95, "confidence_level":"high"
        }]),
        locations: json!([{
            "name":"Glimmergate", "kind":"gate", "summary":"A gate above a marsh.",
            "confidence":0.95, "confidence_level":"high"
        }]),
        entities: json!([{
            "entity_kind":"faction", "canonical_name":"The Lamplighters",
            "summary":"The people who keep the lantern burning.", "confidence":0.95, "confidence_level":"high"
        }]),
        system_signals: json!([]),
    }).await.unwrap();
    svc.repository().upsert_import_narrative_dossier(UpsertImportNarrativeDossierParams {
        session_id: input.session_id.clone(), plot_lines: json!([]), conflicts: json!([]),
        narrative_promises: json!([]), arcs: json!([]), motifs: json!([]),
        themes: json!([{
            "theme_statement":"Custody of a shared light", "thesis_antithesis":"Care and neglect",
            "confidence":0.95, "confidence_level":"high"
        }]),
        reader_contract: json!({
            "reader_contract":{"promise":"A journey through the marsh"}, "confidence":0.95, "confidence_level":"high"
        }),
        pacing_hints: json!([{
            "book_number":1, "summary":"A measured opening", "confidence":0.95, "confidence_level":"high"
        }]),
    }).await.unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_branch_id = Some(target.clone());
    let applied = svc.import_hydrate_bible(hydrate).await.unwrap();
    assert_eq!(applied.report.branch_id, target);
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let repo = reopened.repository();
    let expected = target.clone();
    let scope = project.clone();
    let rows = repo
        .pool()
        .read(move |conn| {
            let mut rows = std::collections::BTreeMap::new();
            for table in [
                "location",
                "world_state",
                "world_rule",
                "faction",
                "theme",
                "pacing_config",
                "pacing_curve",
                "chapter_summary",
                "book_digest",
                "search_embedding",
            ] {
                let mut stmt = conn.prepare(&format!(
                    "SELECT branch_id FROM {table} WHERE project_id=?1 ORDER BY branch_id"
                ))?;
                let branches = stmt
                    .query_map([&scope], |row| row.get::<_, String>(0))?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.insert(table, branches);
            }
            Ok(rows)
        })
        .await
        .unwrap();
    assert_eq!(repo.get_active_branch(project).await.unwrap().id, main);
    for (table, branches) in rows {
        let count = if table == "search_embedding" { 4 } else { 1 };
        assert_eq!(
            branches,
            vec![expected.clone(); count],
            "wrong destination for {table}"
        );
    }
}

#[tokio::test]
async fn hydration_shadows_inherited_relationship_and_knowledge_on_target_branch() {
    use crate::sqlite::repository::{
        UpsertImportCharacterDossierParams, UpsertImportEntityClusterParams,
        UpsertImportResumeSnapshotParams,
    };
    use serde_json::json;
    use spindle_core::models::{CreateCharacterInput, CreateRelationshipInput};
    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the gate. Kade offered a lantern.\n").await;
    let project = &input.project_id;
    let main = svc
        .repository()
        .get_active_branch(project)
        .await
        .unwrap()
        .id;
    let target = hydration_test_branch(&svc, project, &main, "Imported relationship").await;
    let mut ids = Vec::new();
    let mut clusters = Vec::new();
    for name in ["Mara", "Kade"] {
        ids.push(
            svc.create_character(CreateCharacterInput {
                project_id: project.clone(),
                name: name.to_string(),
                summary: name.to_string(),
                role: "supporting".into(),
                realm: None,
                voice_profile: Default::default(),
                emotional_profile: Default::default(),
                initial_state: None,
                aliases: vec![],
            })
            .await
            .unwrap()
            .character_id,
        );
        let cluster = svc
            .repository()
            .upsert_import_entity_cluster(UpsertImportEntityClusterParams {
                session_id: input.session_id.clone(),
                entity_kind: "character".into(),
                canonical_name: name.into(),
                normalized_name: name.to_lowercase(),
                aliases: vec![],
                mention_ids: vec![],
                first_segment_id: None,
                last_segment_id: None,
                importance_rank: 1,
                merge_confidence: 0.95,
                review_required: false,
                notes: vec![],
            })
            .await
            .unwrap();
        clusters.push(cluster.id.clone());
        svc.repository()
            .upsert_import_character_dossier(UpsertImportCharacterDossierParams {
                session_id: input.session_id.clone(),
                cluster_id: cluster.id,
                canonical_name: name.into(),
                aliases: vec![],
                importance_rank: 1,
                voice_profile: json!({}),
                emotional_profile: json!({}),
                state_trajectory: json!([]),
                relationship_inferences: json!([]),
                decision_patterns: vec![],
                dialogue_samples: vec![],
                confidence: 0.95,
                review_required: false,
            })
            .await
            .unwrap();
    }
    svc.create_relationship(CreateRelationshipInput {
        character_a_id: ids[0].clone(),
        character_b_id: ids[1].clone(),
        relationship_type: "allies".into(),
        initial_trust: 1,
        initial_tension: 3,
        dynamics: vec![],
    })
    .await
    .unwrap();
    svc.repository().upsert_import_resume_snapshot(UpsertImportResumeSnapshotParams {
        session_id: input.session_id.clone(), book_number: 1, chapter_number: 1, scene_order: Some(1),
        summary: "Mara and Kade reached the gate.".into(),
        characters: json!([{
            "cluster_id":clusters[0], "canonical_name":"Mara",
            "notes":["The lantern opens the gate."], "confidence":0.95, "confidence_level":"high"
        }]),
        relationships: json!([{
            "source_character_cluster_id":clusters[0], "target_character_cluster_id":clusters[1],
            "relationship_type":"allies", "trust":8, "tension":2, "summary":"They share the lantern.",
            "confidence":0.95, "confidence_level":"high"
        }]),
        locations: json!([]), plot_threads: json!([]),
    }).await.unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_branch_id = Some(target.clone());
    let applied = svc.import_hydrate_bible(hydrate).await.unwrap();
    let count = applied
        .report
        .record_counts
        .iter()
        .find(|row| row.entity_type == "relationship")
        .unwrap();
    assert_eq!((count.created, count.updated), (1, 0));
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let repo = reopened.repository();
    let inherited = repo
        .get_relationship(&main, &ids[0], &ids[1])
        .await
        .unwrap();
    let imported = repo
        .get_relationship(&target, &ids[0], &ids[1])
        .await
        .unwrap();
    assert_eq!(
        (inherited.branch_id, inherited.trust, inherited.tension),
        (main.clone(), 1, 3)
    );
    assert_eq!(
        (imported.branch_id, imported.trust, imported.tension),
        (target.clone(), 8, 2)
    );
    assert!(
        repo.list_knowledge_facts_by_project_and_branch(project, &main)
            .await
            .unwrap()
            .is_empty()
    );
    let learned = repo
        .list_knowledge_facts_by_project_and_branch(project, &target)
        .await
        .unwrap();
    assert_eq!(learned.len(), 1);
    assert_eq!(
        (&learned[0].branch_id, learned[0].fact.as_str()),
        (&target, "The lantern opens the gate.")
    );
}

#[tokio::test]
async fn hydration_recovery_indexes_the_current_author_edit_and_only_the_target() {
    use crate::sqlite::repository::UpsertImportWorldDossierParams;
    use serde_json::json;
    use spindle_core::models::{CreateLocationInput, UpdateEntityInput};
    let (tmp, svc, input, _) = extraction_fixture("Chapter 1\n\nMara reached the gate.\n").await;
    let project = &input.project_id;
    let main = svc
        .repository()
        .get_active_branch(project)
        .await
        .unwrap()
        .id;
    let target = hydration_test_branch(&svc, project, &main, "Indexed import").await;
    let sibling = svc
        .create_location(CreateLocationInput {
            project_id: project.clone(),
            name: "Author's main gate".into(),
            kind: "gate".into(),
            realm: None,
            summary: "Previously indexed main prose".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();
    // Queue an actual later edit on main without updating its old projection.
    let sibling_id = sibling.location_id.clone();
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE location SET summary = 'Unrelated planning refresh' WHERE id = ?1",
                [sibling_id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    svc.repository()
        .queue_planning_embedding(
            project,
            &main,
            &sibling.location_id,
            &crate::ai::SearchDocument::from_entity(
                "location",
                "Author's main gate",
                "Unrelated planning refresh",
                &[],
            ),
        )
        .await
        .unwrap();
    svc.repository().upsert_import_world_dossier(UpsertImportWorldDossierParams {
        session_id: input.session_id.clone(), world_rules: json!([]), entities: json!([]), system_signals: json!([]),
        locations: json!([{
            "name":"Imported glimmergate", "kind":"gate", "summary":"The unpublished import description.",
            "confidence":0.95, "confidence_level":"high"
        }]),
    }).await.unwrap();
    svc.repository()
        .pool()
        .write(|conn| {
            conn.execute_batch(
        "CREATE TRIGGER reject_hydration_search_fixture BEFORE UPDATE OF progress ON import_session
         WHEN NEW.active_pass='hydration' AND NEW.session_status='hydrated'
         BEGIN SELECT RAISE(ABORT, 'hold publication until author edit'); END;"
    )
        })
        .await
        .unwrap();
    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_branch_id = Some(target.clone());
    let error = svc.import_hydrate_bible(hydrate.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("hold publication until author edit"));
    let locations = svc
        .repository()
        .list_locations_by_project_and_branch(project, &target)
        .await
        .unwrap();
    let imported = locations
        .into_iter()
        .find(|location| location.branch_id == target)
        .unwrap();
    let author_edit = "Author's current description after the import";
    svc.update_entity(UpdateEntityInput {
        entity_type: "location".into(),
        entity_id: imported.id.clone(),
        changes: json!({"summary":author_edit}),
        allow_rename: None,
    })
    .await
    .unwrap();
    svc.repository()
        .pool()
        .write(|conn| conn.execute_batch("DROP TRIGGER reject_hydration_search_fixture;"))
        .await
        .unwrap();
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let published = reopened.import_hydrate_bible(hydrate).await.unwrap();
    assert_eq!(published.report.branch_id, target);
    let repo = reopened.repository();
    assert_eq!(
        repo.get_location(&imported.id).await.unwrap().summary,
        author_edit
    );
    let target_index = repo
        .list_search_embeddings_by_project_and_branch(project, &target)
        .await
        .unwrap();
    assert_eq!(target_index.len(), 1);
    assert_eq!(
        (&target_index[0].entity_id, target_index[0].excerpt.as_str()),
        (&imported.id, author_edit)
    );
    let main_index = repo
        .list_search_embeddings_by_project_and_branch(project, &main)
        .await
        .unwrap();
    assert_eq!(main_index.len(), 1);
    assert_eq!(main_index[0].excerpt, "Previously indexed main prose");
    let pending = repo
        .pool()
        .read(|conn| {
            let mut stmt = conn
                .prepare("SELECT entity_id FROM planning_embedding_refresh ORDER BY entity_id")?;
            stmt.query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
        .unwrap();
    assert_eq!(pending, vec![sibling.location_id]);
}

#[tokio::test]
async fn hydration_reports_an_off_lineage_character_without_binding_imported_state() {
    use crate::sqlite::repository::{
        UpsertImportCharacterDossierParams, UpsertImportEntityClusterParams,
        UpsertImportResumeSnapshotParams,
    };
    use serde_json::json;
    use spindle_core::models::{CreateCharacterInput, SaveSceneDraftInput};

    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara opened the citadel. Kade held the lantern.\n").await;
    let project = &input.project_id;
    let repo = svc.repository();
    let main = repo.get_active_branch(project).await.unwrap().id;
    let target = hydration_test_branch(&svc, project, &main, "Hydration target").await;
    let sibling = hydration_test_branch(&svc, project, &main, "Authored sibling").await;
    repo.switch_active_branch(project, &sibling).await.unwrap();

    let original = svc
        .create_character(CreateCharacterInput {
            project_id: project.clone(),
            name: "Mara".into(),
            summary: "Mara's authored sibling canon.".into(),
            role: "supporting".into(),
            realm: None,
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            initial_state: None,
            aliases: vec![],
        })
        .await
        .unwrap();
    let author_text = "The author's independent observatory scene.";
    let author_scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: author_text.into(),
            summary: author_text.into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let author_character =
        serde_json::to_value(repo.get_character(&original.character_id).await.unwrap()).unwrap();
    let author_states = serde_json::to_value(
        repo.list_character_states_by_project_and_branch(project, &sibling)
            .await
            .unwrap(),
    )
    .unwrap();

    let mut clusters = Vec::new();
    for name in ["MARA", "Kade"] {
        let cluster = repo
            .upsert_import_entity_cluster(UpsertImportEntityClusterParams {
                session_id: input.session_id.clone(),
                entity_kind: "character".into(),
                canonical_name: name.into(),
                normalized_name: name.to_lowercase(),
                aliases: vec![],
                mention_ids: vec![],
                first_segment_id: None,
                last_segment_id: None,
                importance_rank: 1,
                merge_confidence: 0.95,
                review_required: false,
                notes: vec![],
            })
            .await
            .unwrap();
        clusters.push(cluster.id.clone());
        repo.upsert_import_character_dossier(UpsertImportCharacterDossierParams {
            session_id: input.session_id.clone(),
            cluster_id: cluster.id,
            canonical_name: name.into(),
            aliases: vec![],
            importance_rank: 1,
            voice_profile: json!({}),
            emotional_profile: json!({}),
            state_trajectory: json!([]),
            relationship_inferences: json!([]),
            decision_patterns: vec![],
            dialogue_samples: vec![],
            confidence: 0.95,
            review_required: false,
        })
        .await
        .unwrap();
    }
    repo.upsert_import_resume_snapshot(UpsertImportResumeSnapshotParams {
        session_id: input.session_id.clone(), book_number: 1, chapter_number: 1, scene_order: Some(1),
        summary: "Mara and Kade reached the citadel.".into(),
        characters: json!([
            {"cluster_id":clusters[0], "canonical_name":"MARA",
             "notes":["The imported Mara knows the secret password."], "confidence":0.95, "confidence_level":"high"},
            {"cluster_id":clusters[1], "canonical_name":"Kade",
             "notes":["The lantern marks the entrance."], "confidence":0.95, "confidence_level":"high"}
        ]),
        relationships: json!([{
            "source_character_cluster_id":clusters[0], "target_character_cluster_id":clusters[1],
            "relationship_type":"allies", "trust":8, "tension":2, "summary":"They share the lantern.",
            "confidence":0.95, "confidence_level":"high"
        }]),
        locations: json!([]), plot_threads: json!([]),
    }).await.unwrap();

    let mut hydrate = fallback_hydration_input(&input);
    hydrate.target_branch_id = Some(target.clone());
    hydrate.include_scenes = true;
    let applied = svc.import_hydrate_bible(hydrate.clone()).await;
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let repo = reopened.repository();
    assert_eq!(repo.get_active_branch(project).await.unwrap().id, sibling);
    assert_eq!(
        serde_json::to_value(repo.get_character(&original.character_id).await.unwrap()).unwrap(),
        author_character
    );
    assert_eq!(
        repo.get_scene(&author_scene.scene_id)
            .await
            .unwrap()
            .full_text,
        author_text
    );
    assert!(
        repo.list_scene_versions(&author_scene.scene_id)
            .await
            .unwrap()
            .is_empty()
    );
    let applied = applied
        .expect("a reserved off-lineage character name must not block the rest of hydration");
    let counts = |kind: &str| {
        let row = applied
            .report
            .record_counts
            .iter()
            .find(|row| row.entity_type == kind)
            .unwrap();
        (row.created, row.updated, row.skipped)
    };
    assert_eq!(counts("character"), (1, 0, 1));
    assert_eq!(counts("relationship"), (0, 0, 1));
    assert_eq!(counts("scene"), (1, 0, 0));
    assert!(applied.report.notes.iter().any(|note| {
        note.contains("MARA") && note.contains("outside the target branch lineage")
    }));

    let target_characters = repo
        .list_characters_by_project_and_branch(project, &target)
        .await
        .unwrap();
    assert_eq!(target_characters.len(), 1);
    let kade = &target_characters[0];
    assert_eq!((kade.name.as_str(), &kade.branch_id), ("Kade", &target));
    let target_states = repo
        .list_character_states_by_project_and_branch(project, &target)
        .await
        .unwrap();
    assert!(
        target_states
            .iter()
            .any(|state| state.character_id == kade.id && state.scene_order == 1)
    );
    assert!(
        target_states
            .iter()
            .all(|state| state.character_id == kade.id)
    );
    assert_eq!(
        serde_json::to_value(
            repo.list_character_states_by_project_and_branch(project, &sibling)
                .await
                .unwrap()
        )
        .unwrap(),
        author_states
    );
    assert!(
        repo.list_relationships_by_branch(&target)
            .await
            .unwrap()
            .is_empty()
    );
    let facts = repo
        .list_knowledge_facts_by_project_and_branch(project, &target)
        .await
        .unwrap();
    assert_eq!(facts.len(), 1);
    assert_eq!(
        (&facts[0].character_id, facts[0].fact.as_str()),
        (&kade.id, "The lantern marks the entrance.")
    );
    let scene = repo
        .find_scene_by_natural_key(project, &target, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(scene.full_text.contains("Mara opened the citadel."));
    let indexed = repo
        .pool()
        .read(|conn| {
            let mut stmt = conn.prepare(
                "SELECT branch_id, scene_id FROM fts_scene WHERE fts_scene MATCH 'citadel'",
            )?;
            stmt.query_map([], |row| {
                Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
            })?
            .collect::<rusqlite::Result<Vec<_>>>()
        })
        .await
        .unwrap();
    assert_eq!(indexed, vec![(target, scene.id)]);

    let published = serde_json::to_value(&applied.report).unwrap();
    let before_retry = hydration_storage_snapshot(&reopened, &input).await;
    let retry = reopened.import_hydrate_bible(hydrate).await.unwrap();
    assert_eq!(serde_json::to_value(retry.report).unwrap(), published);
    drop(reopened);
    let after_retry = reopen_extraction(&tmp).await;
    assert_eq!(
        hydration_storage_snapshot(&after_retry, &input).await,
        before_retry
    );
}

#[tokio::test]
async fn hydration_keeps_all_v48_branch_local_name_keys_distinct() {
    use crate::sqlite::repository::{
        UpsertImportNarrativeDossierParams, UpsertImportWorldDossierParams,
    };
    use serde_json::json;

    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara crossed the causeway.\n").await;
    let project = &input.project_id;
    let main = svc
        .repository()
        .get_active_branch(project)
        .await
        .unwrap()
        .id;
    let target = hydration_test_branch(&svc, project, &main, "Hydration target").await;
    let sibling = hydration_test_branch(&svc, project, &main, "Authored sibling").await;
    svc.repository()
        .switch_active_branch(project, &sibling)
        .await
        .unwrap();
    let tables = [
        ("world_rule", "description"),
        ("faction", "summary"),
        ("religion", "summary"),
        ("economy", "summary"),
        ("term", "definition"),
        ("plot_line", "summary"),
        ("conflict", "stakes"),
        ("motif", "description"),
    ];
    for (branch, text) in [
        (&sibling, "Established sibling canon"),
        (&target, "Imported target canon"),
    ] {
        let entities = ["faction", "religion", "economy", "term"].map(|kind| {
            json!({
                "entity_kind":kind, "canonical_name":"Lamplighters", "summary":text,
                "confidence":0.95, "confidence_level":"high"
            })
        });
        svc.repository()
            .upsert_import_world_dossier(UpsertImportWorldDossierParams {
                session_id: input.session_id.clone(),
                locations: json!([]),
                system_signals: json!([]),
                world_rules: json!([{
                    "rule_name":"The Lantern Rule", "rule_type":"magic", "description":text,
                    "confidence":0.95, "confidence_level":"high"
                }]),
                entities: json!(entities),
            })
            .await
            .unwrap();
        svc.repository().upsert_import_narrative_dossier(UpsertImportNarrativeDossierParams {
            session_id: input.session_id.clone(), narrative_promises: json!([]),
            arcs: json!([]), themes: json!([]), pacing_hints: json!([]),
            plot_lines: json!([{
                "name":"The Night Crossing", "plot_type":"main", "summary":text,
                "confidence":0.95, "confidence_level":"high"
            }]),
            conflicts: json!([{
                "name":"The Contest", "conflict_type":"external", "stakes":text,
                "confidence":0.95, "confidence_level":"high"
            }]),
            motifs: json!([{
                "name":"Lanterns", "description":text, "confidence":0.95, "confidence_level":"high"
            }]),
            reader_contract: json!({
                "reader_contract":{"promise":"The lanterns light the way"},
                "confidence":0.95, "confidence_level":"high"
            }),
        }).await.unwrap();

        let mut hydrate = fallback_hydration_input(&input);
        hydrate.target_branch_id = Some(branch.clone());
        hydrate.include_scenes = branch == &target;
        let applied = svc.import_hydrate_bible(hydrate).await.unwrap();
        assert_eq!(&applied.report.branch_id, branch);
        for (kind, _) in tables {
            let count = applied
                .report
                .record_counts
                .iter()
                .find(|row| row.entity_type == kind)
                .unwrap();
            assert_eq!(
                (count.created, count.updated, count.skipped),
                (1, 0, 0),
                "{kind}"
            );
        }
    }
    drop(svc);

    let reopened = reopen_extraction(&tmp).await;
    let repo = reopened.repository();
    assert_eq!(repo.get_active_branch(project).await.unwrap().id, sibling);
    let owner = project.clone();
    let rows = repo
        .pool()
        .read(move |conn| {
            let mut result = std::collections::BTreeMap::new();
            for (table, column) in tables {
                let mut stmt = conn.prepare(&format!(
                "SELECT id, branch_id, {column} FROM {table} WHERE project_id=?1 ORDER BY {column}"
            ))?;
                let rows = stmt
                    .query_map([&owner], |row| {
                        Ok((
                            row.get::<_, String>(0)?,
                            row.get::<_, String>(1)?,
                            row.get::<_, String>(2)?,
                        ))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                result.insert(table, rows);
            }
            Ok(result)
        })
        .await
        .unwrap();
    for (kind, rows) in rows {
        assert_eq!(rows.len(), 2, "{kind}");
        assert_ne!(rows[0].0, rows[1].0, "{kind}");
        assert_eq!(
            (&rows[0].1, rows[0].2.as_str()),
            (&sibling, "Established sibling canon"),
            "{kind}"
        );
        assert_eq!(
            (&rows[1].1, rows[1].2.as_str()),
            (&target, "Imported target canon"),
            "{kind}"
        );
    }
    let scene = repo
        .find_scene_by_natural_key(project, &target, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert!(scene.full_text.contains("Mara crossed the causeway."));
}

#[tokio::test]
async fn empty_import_acknowledgment_preserves_local_extraction_and_strict_text_calls() {
    use spindle_core::models::{ContinueGenerationInput, GetModelUsageInput, TestAgentInput};

    let (tmp, svc, input, ids) =
        extraction_fixture("Chapter 1\n\nMara took a train across the plain.\n").await;
    let provider = FallbackProvider::start_with_reply(
        &tmp,
        "import_extract",
        "200 OK",
        r#"{"choices":[{"message":{"role":"assistant","content":""},"finish_reason":"stop"}],"usage":{"prompt_tokens":7,"completion_tokens":0}}"#,
    )
    .await;
    provider.configure(&svc);
    let result = svc.import_extract_entities(input.clone()).await;
    assert_eq!(provider.posts(), 1);
    let text = svc
        .test_agent(TestAgentInput {
            agent_id: "fallback".into(),
            route: Some("import_extract".into()),
            test_prompt: Some("Return some text.".into()),
            ..Default::default()
        })
        .await;
    let continuation = svc
        .continue_generation(ContinueGenerationInput {
            route: "import_extract".into(),
            original_prompt: "Write a story.".into(),
            prior_output: "The opening.".into(),
            ..Default::default()
        })
        .await;
    assert_eq!(provider.posts(), 3);
    for error in [text.unwrap_err(), continuation.unwrap_err()] {
        assert!(
            error.to_string().contains("without completion text"),
            "{error:#}"
        );
    }
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let persisted = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_eq!(
        (
            result.is_ok(),
            persisted.session.progress.processed_segments
        ),
        (true, 1),
        "{result:?}"
    );
    let output = result.unwrap();
    assert_eq!(output.report.completed_segment_ids, ids);
    assert!(
        output
            .report
            .mentions
            .iter()
            .any(|m| m.surface_form == "Mara")
    );
    assert_eq!(
        persisted.entity_extraction.unwrap().completed_segment_ids,
        ids
    );
    let usage = reopened
        .get_model_usage(GetModelUsageInput::default())
        .await
        .unwrap();
    assert_eq!(
        (
            usage.total_calls,
            usage.known_input_tokens,
            usage.known_output_tokens
        ),
        (3, 21, 0)
    );
    assert_eq!(usage.calls_with_unknown_tokens, 0);
    let mut outcomes: Vec<_> = usage
        .calls
        .iter()
        .map(|call| call.outcome.as_str())
        .collect();
    outcomes.sort_unstable();
    assert_eq!(outcomes, ["failed", "failed", "succeeded"]);
    let receipts: i64 = reopened
        .repository()
        .pool()
        .read(|conn| {
            conn.query_row("SELECT COUNT(*) FROM generation_receipt", [], |row| {
                row.get(0)
            })
        })
        .await
        .unwrap();
    assert_eq!(receipts, 0);
}

#[tokio::test]
async fn empty_import_synthesis_acknowledgments_complete_local_passes() {
    use spindle_core::models::{
        GetModelUsageInput, ImportAnalyzeCharacterInput, ImportAnalyzeNarrativeInput,
        ImportComputeFinalStateInput, ImportConsolidateEntitiesInput, ImportExtractWorldInput,
    };

    let (tmp, svc, input, _) =
        extraction_fixture("Chapter 1\n\nMara took a train across the plain.\n").await;
    let extracted = svc.import_extract_entities(input.clone()).await.unwrap();
    assert_eq!(extracted.report.mentions.len(), 1);
    let provider = FallbackProvider::start_with_reply(
        &tmp,
        "import_synthesize",
        "200 OK",
        r#"{"choices":[{"message":{"role":"assistant","content":null},"finish_reason":"stop"}],"usage":{"prompt_tokens":11,"completion_tokens":0}}"#,
    )
    .await;
    provider.configure(&svc);
    let consolidated = svc
        .import_consolidate_entities(ImportConsolidateEntitiesInput {
            project_id: input.project_id.clone(),
            session_id: input.session_id.clone(),
            entity_kinds: vec![],
        })
        .await;
    assert_eq!(provider.posts(), 1);
    let consolidated = consolidated.expect("empty acknowledgment permits local consolidation");
    assert_eq!(consolidated.report.clusters.len(), 1);
    let characters = svc
        .import_analyze_character(ImportAnalyzeCharacterInput {
            project_id: input.project_id.clone(),
            session_id: input.session_id.clone(),
            cluster_ids: vec![],
        })
        .await
        .unwrap();
    assert_eq!(provider.posts(), 2);
    assert_eq!(characters.characters[0].canonical_name, "Mara");
    svc.import_extract_world(ImportExtractWorldInput {
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
    })
    .await
    .unwrap();
    assert_eq!(provider.posts(), 3);
    svc.import_analyze_narrative(ImportAnalyzeNarrativeInput {
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
    })
    .await
    .unwrap();
    assert_eq!(provider.posts(), 4);
    svc.import_compute_final_state(ImportComputeFinalStateInput {
        project_id: input.project_id.clone(),
        session_id: input.session_id.clone(),
    })
    .await
    .unwrap();
    assert_eq!(provider.posts(), 5);

    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    let persisted = reopened
        .import_status(extraction_status(&input))
        .await
        .unwrap();
    assert_eq!(persisted.entity_consolidation.unwrap().clusters.len(), 1);
    assert_eq!(persisted.characters[0].canonical_name, "Mara");
    assert!(persisted.world.is_some());
    assert!(persisted.narrative.is_some());
    assert!(persisted.final_state.is_some());
    let usage = reopened
        .get_model_usage(GetModelUsageInput::default())
        .await
        .unwrap();
    let matching: Vec<_> = usage
        .calls
        .iter()
        .filter(|call| call.route == "import_synthesize")
        .collect();
    assert_eq!(matching.len(), 5);
    for call in matching {
        assert_eq!(call.outcome, "succeeded");
        let tokens = call.usage.as_ref().unwrap();
        assert_eq!(
            (tokens.input_tokens, tokens.output_tokens),
            (Some(11), Some(0))
        );
    }
}

#[tokio::test]
async fn import_acknowledgment_checks_terminal_errors_without_requiring_text() {
    use spindle_core::models::GetModelUsageInput;

    for (reason, falls_back) in [("tool_calls", false), ("content_filter", true)] {
        let (tmp, svc, input, ids) =
            extraction_fixture("Chapter 1\n\nMara took a train across the plain.\n").await;
        let provider = FallbackProvider::start_with_reply(
            &tmp,
            "import_extract",
            "200 OK",
            serde_json::json!({
                "choices": [{"message": {"content": null}, "finish_reason": reason}],
                "usage": {"prompt_tokens": 13, "completion_tokens": 0}
            })
            .to_string(),
        )
        .await;
        provider.configure(&svc);
        let result = svc.import_extract_entities(input.clone()).await;
        drop(svc);
        let reopened = reopen_extraction(&tmp).await;
        let persisted = reopened
            .import_status(extraction_status(&input))
            .await
            .unwrap();
        assert_eq!(provider.posts(), 1);
        assert_eq!(result.is_ok(), falls_back, "{reason}");
        assert_eq!(
            persisted.session.progress.processed_segments,
            usize::from(falls_back)
        );
        if falls_back {
            assert_eq!(
                persisted.entity_extraction.unwrap().completed_segment_ids,
                ids
            );
            assert!(
                persisted
                    .review_items
                    .iter()
                    .any(|item| item.title.contains("refused"))
            );
        }
        let usage = reopened
            .get_model_usage(GetModelUsageInput::default())
            .await
            .unwrap();
        assert_eq!(
            (
                usage.total_calls,
                usage.known_input_tokens,
                usage.known_output_tokens
            ),
            (1, 13, 0)
        );
        assert_eq!(usage.calls_with_unknown_tokens, 0);
        assert_eq!(usage.calls[0].outcome, "failed");
    }
}

#[tokio::test]
async fn existing_hydration_honors_a_later_request_for_scenes() {
    use spindle_core::models::{ImportHydrationMode, ImportHydrationStatus};

    let (tmp, svc, extracted, _) = extraction_fixture(
        "Chapter 1\n\nMara opened the gate. Kade waited beyond. They welcomed each other.",
    )
    .await;
    let branch = svc
        .repository()
        .get_active_branch(&extracted.project_id)
        .await
        .unwrap()
        .id;
    let mut input = fallback_hydration_input(&extracted);
    input.target_branch_id = Some(branch.clone());
    input.hydrate_mode = Some(ImportHydrationMode::ExistingProject);
    let first = svc.import_hydrate_bible(input.clone()).await.unwrap();
    assert!(matches!(
        first.report.status,
        ImportHydrationStatus::Partial
    ));
    assert!(
        first
            .report
            .skipped_sections
            .iter()
            .any(|section| section == "scenes")
    );
    assert!(
        svc.repository()
            .find_scene_by_natural_key(&extracted.project_id, &branch, 1, 1, 1)
            .await
            .unwrap()
            .is_none()
    );
    drop(svc);
    let reopened = reopen_extraction(&tmp).await;
    input.include_scenes = true;
    let second = reopened.import_hydrate_bible(input).await.unwrap();
    let scenes = reopened
        .repository()
        .list_scenes_by_project_and_branch(&extracted.project_id, &branch)
        .await
        .unwrap();
    assert_eq!(scenes.len(), 1);
    assert!(scenes[0].full_text.contains("Mara opened the gate."));
    assert!(
        !second
            .report
            .skipped_sections
            .iter()
            .any(|section| section == "scenes")
    );
}
