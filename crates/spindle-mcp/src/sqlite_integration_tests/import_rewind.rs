//! A corrected import on a child must survive both sides of a main-branch rewind.
use super::*;
use spindle_adapters::sqlite::import_service::import_pass_name;
use spindle_adapters::sqlite::repository::CreateImportReviewItemParams;
use spindle_core::models::{
    CreateSavePointInput, ImportApplyReviewDecisionsInput, ImportCorrectionPayload,
    ImportHydrateBibleInput, ImportManuscriptInput, ImportPassName, ImportReviewDecisionInput,
    ImportReviewPlacementTarget, ImportReviewStatus, KnowledgeLearnedEntry, RestoreSavePointInput,
    SetSceneClockInput, StoryClock,
};

const BEFORE: &str = "base64:SGVsbG8=";
const AFTER: &str = "The lantern was still lit.";
const REJECTED: &str = "Mara extinguished every lantern.";
const SECOND_BOOK: &str = "The harbor was already frozen.";
// The normalized slice excludes the heading but keeps both line breaks.
const IMPORT: &str = "\nMara pocketed the iron key. A bell rang behind her.\n";
const REVISED_IMPORT: &str = "Mara pocketed the iron key before the last bell.";

struct Rewind {
    project: String,
    main: String,
    child: String,
    first: String,
    second: String,
    keeper: String,
    point: String,
}

async fn set_clock(svc: &SqliteSpindleService, project: &str, id: &str, day: i64) {
    svc.set_scene_clock(SetSceneClockInput {
        project_id: project.into(),
        scene_id: id.into(),
        clock: StoryClock {
            day_index: Some(day),
            time_of_day: Some(360),
            ..Default::default()
        },
        temporal_mode: Some("linear".into()),
        thread_key: Some("harbor".into()),
    })
    .await
    .unwrap();
}

fn draft(project: &str, book_number: i32, text: &str) -> SaveSceneDraftInput {
    SaveSceneDraftInput {
        project_id: project.into(),
        book_number,
        chapter_number: 1,
        scene_order: 1,
        full_text: text.into(),
        summary: "A change at the harbor".into(),
        content_rating: ContentRating::General,
        ..Default::default()
    }
}

async fn initial(svc: &SqliteSpindleService) -> Rewind {
    let created = svc
        .create_project(CreateProjectInput {
            name: "Rewind".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Mara returns.".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let project = created.project_id;
    let main = created.branch_id;
    let keeper = svc
        .create_character(CreateCharacterInput {
            project_id: project.clone(),
            name: "Mara".into(),
            role: "keeper".into(),
            summary: "Keeps the harbor.".into(),
            realm: None,
            aliases: vec![],
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            initial_state: None,
        })
        .await
        .unwrap()
        .character_id;
    let first = svc
        .save_scene_draft(draft(&project, 1, BEFORE))
        .await
        .unwrap()
        .scene_id;
    let book = svc
        .create_book(spindle_core::models::CreateBookInput {
            project_id: project.clone(),
            title: Some("Winter".into()),
        })
        .await
        .unwrap();
    assert_eq!(book.book_number, 2);
    let chapter = svc
        .create_chapter(spindle_core::models::CreateChapterInput {
            project_id: project.clone(),
            book_number: None,
            book_id: Some(book.book_id),
            chapter_number: Some(1),
            title: None,
        })
        .await
        .unwrap();
    assert_eq!((chapter.book_number, chapter.chapter_number), (2, 1));
    let second = svc
        .save_scene_draft(draft(&project, 2, SECOND_BOOK))
        .await
        .unwrap()
        .scene_id;
    set_clock(svc, &project, &first, 2).await;
    set_clock(svc, &project, &second, 90).await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            name: "An early visit".into(),
            parent_branch_id: Some(main.clone()),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap()
        .branch_id;
    let point = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.clone(),
            name: "Before the thaw".into(),
            description: None,
        })
        .await
        .unwrap()
        .save_point_id;
    Rewind {
        project,
        main,
        child,
        first,
        second,
        keeper,
        point,
    }
}

async fn corrected_import(
    tmp: &TempDir,
    svc: &SqliteSpindleService,
    fx: &Rewind,
) -> ImportHydrateBibleInput {
    let path = tmp.path().join("visit.txt");
    std::fs::write(&path, format!("Chapter 1\n{IMPORT}")).unwrap();
    let imported = svc
        .import_manuscript(ImportManuscriptInput {
            source_paths: vec![path.to_string_lossy().into_owned()],
            target_project_id: Some(fx.project.clone()),
            target_branch_id: Some(fx.child.clone()),
            create_project_name: None,
            source_format_hint: None,
            duplicate_strategy: None,
        })
        .await
        .unwrap();
    assert_eq!(imported.session.target_branch_id.as_ref(), Some(&fx.child));
    let session_id = imported.session.session_id;
    assert_eq!(imported.structure.chapters.len(), 1);
    let chapter = &imported.structure.chapters[0];
    assert_eq!(chapter.chapter_number, 1);
    let ids = vec![chapter.segment_id.clone()];
    let item = svc
        .repository()
        .create_import_review_item(CreateImportReviewItemParams {
            session_id: session_id.clone(),
            pass_name: import_pass_name(&ImportPassName::StructuralAnalysis),
            item_kind: "structure".into(),
            severity: "warning".into(),
            status: "open".into(),
            title: "Chapter number".into(),
            description: "The visit belongs in chapter three.".into(),
            related_segment_ids: ids.clone(),
            related_entity_ids: vec![],
            confidence: None,
            proposed_correction: None,
            resolver_notes: None,
        })
        .await
        .unwrap();
    let applied = svc
        .import_apply_review_decisions(ImportApplyReviewDecisionsInput {
            project_id: fx.project.clone(),
            session_id: session_id.clone(),
            placement_target: Some(ImportReviewPlacementTarget::ExistingProject {
                target_project_id: fx.project.clone(),
                target_branch_id: Some(fx.child.clone()),
            }),
            decisions: vec![ImportReviewDecisionInput {
                review_item_id: item.id,
                resolution: ImportReviewStatus::Applied,
                correction: Some(ImportCorrectionPayload::Structural {
                    chapter_number: Some(3),
                    scene_order: None,
                    pov_character_name: None,
                    segment_ids: ids,
                }),
                resolver_notes: None,
            }],
        })
        .await
        .unwrap();
    assert_eq!(applied.updated_review_items.len(), 1);
    assert!(matches!(
        applied.updated_review_items[0].status,
        ImportReviewStatus::Applied
    ));
    serde_json::from_value(serde_json::json!({
        "project_id":fx.project,"session_id":session_id,"hydrate_mode":"existing_project",
        "target_project_id":fx.project,"target_branch_id":fx.child,"include_scenes":true
    }))
    .unwrap()
}

struct Visit {
    id: String,
    state: String,
    archive_id: String,
}

async fn import_visit(tmp: &TempDir, svc: &SqliteSpindleService, fx: &Rewind) -> Visit {
    let request = Box::pin(corrected_import(tmp, svc, fx)).await;
    // Explicit child placement must win while main is active.
    let result = Box::pin(svc.import_hydrate_bible(request.clone()))
        .await
        .unwrap();
    assert_eq!(result.report.target_branch_id, fx.child);
    let repo = svc.repository();
    assert_eq!(
        repo.active_branch_id_public(&fx.project).await.unwrap(),
        fx.main
    );
    let scenes = repo
        .list_scenes_by_project_and_branch(&fx.project, &fx.child)
        .await
        .unwrap();
    assert_eq!(scenes.len(), 1);
    let imported = &scenes[0];
    assert_eq!(
        (
            imported.book_number,
            imported.chapter_number,
            imported.scene_order
        ),
        (1, 3, 1)
    );
    assert_eq!(imported.full_text, IMPORT);
    // A later request should acknowledge the same import, not revise the child again.
    let replay = Box::pin(svc.import_hydrate_bible(request)).await.unwrap();
    assert_eq!(replay.report.target_branch_id, fx.child);
    assert_eq!(
        serde_json::to_value(replay.report.record_counts).unwrap(),
        serde_json::to_value(result.report.record_counts).unwrap()
    );
    let switch = |id: &str| SwitchBranchInput {
        project_id: fx.project.clone(),
        branch_id: id.into(),
    };
    svc.switch_branch(switch(&fx.child)).await.unwrap();
    assert!(
        repo.list_scene_versions(&imported.id)
            .await
            .unwrap()
            .is_empty()
    );
    let revised = svc
        .save_scene_draft(SaveSceneDraftInput {
            chapter_number: 3,
            ..draft(&fx.project, 1, REVISED_IMPORT)
        })
        .await
        .unwrap();
    assert_eq!(revised.scene_id, imported.id);
    let versions = repo.list_scene_versions(&imported.id).await.unwrap();
    assert_eq!(versions.len(), 1);
    assert_eq!(versions[0].version_number, 1);
    assert_eq!(versions[0].full_text, IMPORT);
    set_clock(svc, &fx.project, &imported.id, 8).await;
    let state = svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: fx.keeper.clone(),
            scene_id: Some(imported.id.clone()),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: Default::default(),
                goals: None,
                status: None,
                notes: Some(vec!["iron key".into()]),
                source_summary: Some("Visit".into()),
            },
        })
        .await
        .unwrap();
    svc.switch_branch(switch(&fx.main)).await.unwrap();
    Visit {
        id: imported.id.clone(),
        state: state.state_id,
        archive_id: versions[0].id.clone(),
    }
}

async fn check_state(
    svc: &SqliteSpindleService,
    fx: &Rewind,
    visit: Option<&Visit>,
    changed: bool,
) -> Option<String> {
    let repo = svc.repository();
    assert_eq!(
        repo.active_branch_id_public(&fx.project).await.unwrap(),
        fx.main
    );
    let text = if changed { AFTER } else { BEFORE };
    let mut slots = vec![
        (&fx.first, &fx.main, 1, 1, text, if changed { 4 } else { 2 }),
        (&fx.second, &fx.main, 2, 1, SECOND_BOOK, 90),
    ];
    if let Some(v) = visit {
        slots.push((&v.id, &fx.child, 1, 3, REVISED_IMPORT, 8));
        let state = repo.get_character_state_by_id(&v.state).await.unwrap();
        assert_eq!(state.project_id, fx.project);
        assert_eq!(state.character_id, fx.keeper);
        assert_eq!(state.branch_id, fx.child);
        assert_eq!(state.scene_id.as_ref(), Some(&v.id));
        assert_eq!(state.notes, ["iron key"]);
    }
    let physical = repo.list_all_scenes(&fx.project).await.unwrap();
    assert_eq!(physical.len(), slots.len());
    for &(id, owner, book, chapter, prose, day) in &slots {
        let scene = physical.iter().find(|s| s.id == *id).unwrap();
        assert_eq!(scene.project_id, fx.project);
        assert_eq!(scene.branch_id, *owner);
        assert_eq!(
            (scene.book_number, scene.chapter_number, scene.scene_order),
            (book, chapter, 1)
        );
        assert_eq!(scene.full_text, prose);
        let stamp = repo.get_scene_clock(id).await.unwrap().unwrap();
        assert_eq!(stamp.scene_id, *id);
        assert_eq!(stamp.project_id, fx.project);
        assert_eq!(stamp.branch_id, *owner);
        assert_eq!(stamp.clock.day_index, Some(day));
        assert_eq!(stamp.clock.time_of_day, Some(360));
        assert_eq!(stamp.thread_key.as_deref(), Some("harbor"));
    }
    for branch in [&fx.child, &fx.main] {
        let resolved = repo
            .list_scenes_resolved_for_branch(&fx.project, branch)
            .await
            .unwrap();
        let expected = slots
            .iter()
            .filter(|(_, owner, ..)| *owner == &fx.main || *owner == branch)
            .map(|(id, _, book, chapter, prose, _)| ((*book, *chapter, 1), (id.as_str(), *prose)))
            .collect::<BTreeMap<_, _>>();
        assert_eq!(resolved.len(), expected.len());
        let actual = resolved
            .iter()
            .map(|s| {
                (
                    (s.book_number, s.chapter_number, s.scene_order),
                    (s.id.as_str(), s.full_text.as_str()),
                )
            })
            .collect::<BTreeMap<_, _>>();
        assert_eq!(actual, expected);
    }
    let versions = repo.list_all_scene_versions(&fx.project).await.unwrap();
    if let Some(v) = visit {
        let archive = versions
            .iter()
            .find(|version| version.id == v.archive_id)
            .expect("the imported child scene lost its original archive row");
        assert_eq!(archive.project_id, fx.project);
        assert_eq!(archive.branch_id, fx.child);
        assert_eq!(archive.scene_id, v.id);
        assert_eq!(
            (
                archive.book_number,
                archive.chapter_number,
                archive.scene_order
            ),
            (1, 3, 1)
        );
        assert_eq!(archive.version_number, 1);
        assert_eq!(archive.full_text, IMPORT);
    }
    assert_eq!(
        versions.len(),
        usize::from(changed) + usize::from(visit.is_some())
    );
    let main_archive = changed.then(|| {
        let archive = versions
            .iter()
            .find(|version| version.scene_id == fx.first)
            .unwrap();
        assert_eq!(archive.project_id, fx.project);
        assert_eq!(archive.branch_id, fx.main);
        assert_eq!(archive.version_number, 1);
        assert_eq!(archive.full_text, BEFORE);
        archive.id.clone()
    });
    assert!(
        repo.list_knowledge_facts_by_project(&fx.project)
            .await
            .unwrap()
            .is_empty(),
        "the rejected main draft left character knowledge"
    );
    let (integrity, violations) = repo
        .pool()
        .read(|db| {
            let integrity: String = db.query_row("PRAGMA integrity_check", [], |r| r.get(0))?;
            let count: i32 =
                db.query_row("SELECT count(*) FROM pragma_foreign_key_check", [], |r| {
                    r.get(0)
                })?;
            Ok((integrity, count))
        })
        .await
        .unwrap();
    assert_eq!(integrity, "ok");
    assert_eq!(violations, 0);
    main_archive
}

#[tokio::test]
async fn import_rewind_preserves_main_child_and_clock() {
    let (tmp, svc) = fresh_service().await;
    let fx = Box::pin(initial(&svc)).await;
    drop(svc);

    let svc = reopen_service(&tmp).await;
    assert_eq!(check_state(&svc, &fx, None, false).await, None);
    let visit = Box::pin(import_visit(&tmp, &svc, &fx)).await;
    drop(svc);

    let svc = reopen_service(&tmp).await;
    assert_eq!(check_state(&svc, &fx, Some(&visit), false).await, None);
    let mut rejected = draft(&fx.project, 1, REJECTED);
    rejected.knowledge_learned = vec![
        KnowledgeLearnedEntry {
            character_id: fx.keeper.clone(),
            fact: "The last light was extinguished.".into(),
            source_summary: None,
            secret_of_fact_id: None,
            reader_visible: None,
        },
        KnowledgeLearnedEntry {
            character_id: fx.keeper.clone(),
            fact: "The light was hidden in the vault.".into(),
            source_summary: None,
            secret_of_fact_id: Some("canonical_fact:missing".into()),
            reader_visible: None,
        },
    ];
    let error = svc.save_scene_draft(rejected).await.unwrap_err();
    assert!(
        format!("{error:#}").contains("secret_of_fact_id 'canonical_fact:missing'"),
        "{error:#}"
    );
    drop(svc);

    let svc = reopen_service(&tmp).await;
    assert_eq!(check_state(&svc, &fx, Some(&visit), false).await, None);
    let saved = svc
        .save_scene_draft(draft(&fx.project, 1, AFTER))
        .await
        .unwrap();
    assert_eq!(saved.scene_id, fx.first);
    set_clock(&svc, &fx.project, &fx.first, 4).await;
    drop(svc);

    let svc = reopen_service(&tmp).await;
    let history = check_state(&svc, &fx, Some(&visit), true).await;
    let restore = |id: String| RestoreSavePointInput {
        project_id: fx.project.clone(),
        save_point_id: id,
    };
    let result = svc
        .restore_save_point(restore(fx.point.clone()))
        .await
        .unwrap();
    assert_eq!(result.branch_id, fx.main);
    assert_ne!(result.backup_save_point_id, fx.point);
    drop(svc);

    let svc = reopen_service(&tmp).await;
    assert_eq!(check_state(&svc, &fx, Some(&visit), false).await, None);
    let undo = svc
        .restore_save_point(restore(result.backup_save_point_id))
        .await
        .unwrap();
    assert_eq!(undo.branch_id, fx.main);
    drop(svc);

    let svc = reopen_service(&tmp).await;
    assert_eq!(check_state(&svc, &fx, Some(&visit), true).await, history);
}
