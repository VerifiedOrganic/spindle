use super::*;
use spindle_core::models::{
    CanonicalFactScope, ContentRating, CreateBranchInput, CreateTimelineEventInput,
    CreateWorldRuleInput, MergeBranchInput, RegisterCanonicalFactInput, SaveSceneDraftInput,
    SelectAlternativeInput, SetTimelineEventClockInput, StoryClock, StoryPlacement,
};

async fn merge_fixture_branch(svc: &SqliteSpindleService, project_id: &str, main: &str) -> String {
    named_merge_branch(svc, project_id, main, "alternate crossing").await
}

async fn named_merge_branch(
    svc: &SqliteSpindleService,
    project_id: &str,
    parent: &str,
    name: &str,
) -> String {
    svc.create_branch(CreateBranchInput {
        project_id: project_id.into(),
        parent_branch_id: Some(parent.into()),
        name: name.into(),
        branch_type: "feature".into(),
        description: None,
    })
    .await
    .unwrap()
    .branch_id
}

async fn merge_fixture_scene(
    svc: &SqliteSpindleService,
    project_id: &str,
    scene_order: i32,
    text: &str,
) -> String {
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.into(),
        book_number: 1,
        chapter_number: 1,
        scene_order,
        full_text: text.into(),
        summary: text.into(),
        content_rating: ContentRating::General,
        ..Default::default()
    })
    .await
    .unwrap()
    .scene_id
}

fn merge_fixture_input(project: &str, source: &str) -> MergeBranchInput {
    MergeBranchInput {
        project_id: project.into(),
        source_branch_id: source.into(),
        target_branch_id: None,
        merge_type: "fast_forward".into(),
    }
}

fn reopened_merge_state(path: &std::path::Path) -> Vec<Vec<Vec<rusqlite::types::Value>>> {
    let db = rusqlite::Connection::open(path).unwrap();
    [
        "project",
        "bible_branch",
        "scene",
        "scene_version",
        "canon_delta",
        "world_rule",
        "character_state",
        "relates_to",
        "relationship_scene_delta",
        "pacing_tracker",
        "canonical_fact",
        "narrative_promise",
        "knowledge_fact",
        "character_arc",
        "project_quantity_scheme",
        "quantity_state",
        "timeline_event",
        "timeline_event_clock",
        "search_embedding",
        "planning_embedding_refresh",
    ]
    .into_iter()
    .map(|table| {
        let mut stmt = db
            .prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))
            .unwrap();
        let columns = stmt.column_count();
        stmt.query_map([], |row| (0..columns).map(|index| row.get(index)).collect())
            .unwrap()
            .collect::<rusqlite::Result<_>>()
            .unwrap()
    })
    .collect()
}

fn stage_merge_fixture_delta(
    db: &std::path::Path,
    project: &str,
    branch: &str,
    scene: &str,
    key: &str,
) {
    rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "INSERT INTO canon_delta (id, project_id, branch_id, scene_id, delta_class, payload,
                                  evidence, confidence, created_at, updated_at)
         VALUES (?1, ?2, ?3, ?4, 'world_rule', '{}', 'Crossing', 'high', 1, 1)",
            rusqlite::params![format!("canon_delta:{key}"), project, branch, scene],
        )
        .unwrap();
}

#[tokio::test]
async fn promotion_switch_failure_rolls_back_the_completed_copy() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, original) =
        merge_fixture_project_and_scene(&svc, "The floodgate held.").await;
    merge_fixture_scene(&svc, &project, 1, "The floodgate cracked.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let added = merge_fixture_scene(&svc, &project, 2, "The ferryman crossed.").await;
    let db = tmp.path().join("svc.db");
    stage_merge_fixture_delta(&db, &project, &main, &original, "merge-main");
    stage_merge_fixture_delta(&db, &project, &source, &added, "merge-source");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER fail_completed_promotion BEFORE UPDATE OF active_branch_id ON project
         WHEN EXISTS (
             SELECT 1 FROM scene WHERE branch_id = NEW.active_branch_id
                 AND full_text = 'The ferryman crossed.'
         )
         BEGIN SELECT RAISE(ABORT, 'forced branch switch failure after copy'); END;",
        )
        .unwrap();
    let before = reopened_merge_state(&db);
    let error = svc
        .select_alternative(SelectAlternativeInput {
            project_id: project,
            branch_id: source,
        })
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("forced branch switch failure after copy"));
    assert!(
        reopened_merge_state(&db) == before,
        "failed switch changed durable branch rows"
    );
}

#[tokio::test]
async fn promotion_checks_that_the_active_switch_took_effect() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The floodgate held.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    merge_fixture_scene(&svc, &project, 2, "The ferryman crossed.").await;
    let db = tmp.path().join("svc.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER ignore_completed_promotion BEFORE UPDATE OF active_branch_id ON project
         WHEN EXISTS (SELECT 1 FROM scene WHERE branch_id = NEW.active_branch_id
                      AND full_text = 'The ferryman crossed.')
         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    let before = reopened_merge_state(&db);
    let result = svc
        .select_alternative(SelectAlternativeInput {
            project_id: project,
            branch_id: source,
        })
        .await;
    assert!(
        result.is_err(),
        "promotion reported success without switching: {result:?}"
    );
    assert!(
        reopened_merge_state(&db) == before,
        "failed switch changed durable branch rows"
    );
}

#[tokio::test]
async fn merge_rehomes_owned_timeline_clock() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let event = svc
        .create_timeline_event(CreateTimelineEventInput {
            project_id: project.clone(),
            title: "Bridge opening".into(),
            event_type: "history".into(),
            placement: StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                note: None,
            },
            summary: "Sera opens the bridge.".into(),
            related_entity_ids: vec![],
        })
        .await
        .unwrap()
        .timeline_event_id;
    let clock = StoryClock {
        day_index: Some(8),
        time_of_day: Some(90),
        duration_days: Some(0.5),
        precision: Some("minute".into()),
    };
    svc.set_timeline_event_clock(SetTimelineEventClockInput {
        project_id: project.clone(),
        timeline_event_id: event.clone(),
        clock: clock.clone(),
    })
    .await
    .unwrap();

    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(result.target_branch_id, main);
    assert!(!result.has_conflicts);
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let (event_branch, clock_project, clock_branch): (String, String, String) = db
        .query_row(
            "SELECT e.branch_id, c.project_id, c.branch_id FROM timeline_event e
         JOIN timeline_event_clock c ON c.timeline_event_id = e.id WHERE e.id = ?1",
            [&event],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(event_branch, main);
    assert_eq!(clock_project, project);
    assert_eq!(
        svc.repository()
            .get_timeline_event_clock(&event)
            .await
            .unwrap()
            .unwrap()
            .clock,
        clock
    );
    assert_eq!(clock_branch, main, "clock retained the source branch stamp");
}

async fn merge_fixture_fact(
    svc: &SqliteSpindleService,
    project: &str,
    scene: &str,
    value: &str,
    correction_of: Option<String>,
) -> String {
    svc.register_canonical_fact(RegisterCanonicalFactInput {
        project_id: project.into(),
        scene_id: Some(scene.into()),
        book_number: 1,
        chapter_number: 1,
        fact_type: None,
        key: None,
        value: None,
        context: None,
        subject_table: Some("project".into()),
        subject_id: None,
        predicate: Some("ferries_available".into()),
        value_kind: Some("string".into()),
        value_text: Some(value.into()),
        value_number: None,
        value_unit: None,
        value_json: None,
        aliases: vec![],
        scope: Some(CanonicalFactScope::Evolving),
        valid_from: None,
        valid_until: None,
        legacy_untyped: None,
        supersedes_fact_id: correction_of,
        secrecy: None,
    })
    .await
    .unwrap()
    .canonical_fact_id
}

#[tokio::test]
async fn merge_rehomes_evolution_history_and_preserves_same_branch_correction() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let opening = merge_fixture_scene(&svc, &project, 2, "The two ferries circle.").await;
    let closing = merge_fixture_scene(&svc, &project, 3, "The final ferry sinks.").await;
    let earlier = merge_fixture_fact(&svc, &project, &opening, "two", None).await;
    let corrected =
        merge_fixture_fact(&svc, &project, &opening, "three", Some(earlier.clone())).await;
    let later = merge_fixture_fact(&svc, &project, &closing, "zero", None).await;

    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(result.applied_scenes, 2);
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    for (id, expected_replaced_by, expected_replaces) in [
        (&earlier, Some(corrected.as_str()), None),
        (&corrected, None, Some(earlier.as_str())),
        (&later, None, None),
    ] {
        let (branch, replaced_by, replaces): (String, Option<String>, Option<String>) = db.query_row(
            "SELECT branch_id, superseded_by, supersedes_fact_id FROM canonical_fact WHERE id = ?1",
            [id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        ).unwrap();
        assert_eq!(
            branch, main,
            "physical evolution history remained on the source"
        );
        assert_eq!(replaced_by.as_deref(), expected_replaced_by);
        assert_eq!(replaces.as_deref(), expected_replaces);
    }
}

#[tokio::test]
async fn merge_replaces_stale_rule_embeddings_and_indexes_the_moved_rule() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let rule = |description: &str| CreateWorldRuleInput {
        project_id: project.clone(),
        rule_name: "Ferry bell".into(),
        rule_type: "navigation".into(),
        description: description.into(),
        scan_pattern: None,
        relevance_tags: vec![],
        established_in: None,
    };
    let old = svc
        .create_world_rule(rule("The bell rings once."))
        .await
        .unwrap()
        .world_rule_id;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let moved = svc
        .create_world_rule(rule("The bell rings twice."))
        .await
        .unwrap()
        .world_rule_id;
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let count = || -> i32 {
        db.query_row(
            "SELECT COUNT(*) FROM search_embedding WHERE entity_id IN (?1, ?2)",
            rusqlite::params![&old, &moved],
            |row| row.get(0),
        )
        .unwrap()
    };
    assert_eq!(
        count(),
        2,
        "fixture must start with embeddings for both rules"
    );

    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(result.target_branch_id, main);
    let obsolete: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM search_embedding WHERE entity_id = ?1",
            [&old],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(obsolete, 0, "merge kept a stale entity embedding");
    for branch in [main, source] {
        let excerpt: String = db
            .query_row(
                "SELECT excerpt FROM search_embedding WHERE entity_id = ?1 AND branch_id = ?2",
                [&moved, &branch],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(excerpt, "The bell rings twice.");
    }
}
struct ConflictingMerge {
    project: String,
    main: String,
    source: String,
    main_scene: String,
    source_scenes: [String; 2],
}

async fn conflicting_merge_fixture(
    svc: &SqliteSpindleService,
    db: &std::path::Path,
) -> ConflictingMerge {
    let (project, main, _) =
        merge_fixture_project_and_scene(svc, "Sera reaches the junction.").await;
    let source = merge_fixture_branch(svc, &project, &main).await;
    let main_scene = merge_fixture_scene(svc, &project, 1, "Sera takes the canal route.").await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let source_scenes = [
        merge_fixture_scene(svc, &project, 1, "Sera takes the river route.").await,
        merge_fixture_scene(svc, &project, 2, "Sera waits for the tide.").await,
    ];
    rusqlite::Connection::open(db)
        .unwrap()
        .execute(
            "UPDATE scene SET updated_at = (SELECT created_at + 1 FROM bible_branch WHERE id = ?1)
         WHERE id = ?2",
            [&source, &main_scene],
        )
        .unwrap();
    stage_merge_fixture_delta(db, &project, &main, &main_scene, "conflict-main");
    stage_merge_fixture_delta(db, &project, &source, &source_scenes[1], "conflict-source");
    ConflictingMerge {
        project,
        main,
        source,
        main_scene,
        source_scenes,
    }
}

#[tokio::test]
async fn select_alternative_conflict_leaves_other_target_scenes_unchanged() {
    let (tmp, svc) = fresh_service().await;
    let db = tmp.path().join("svc.db");
    let fixture = conflicting_merge_fixture(&svc, &db).await;
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER reject_unplanned_scene_copy BEFORE INSERT ON scene
         WHEN NEW.full_text = 'Sera waits for the tide.'
         BEGIN SELECT RAISE(ABORT, 'attempted copy during conflict preflight'); END;",
        )
        .unwrap();
    let before = reopened_merge_state(&db);
    let error = svc
        .select_alternative(SelectAlternativeInput {
            project_id: fixture.project.clone(),
            branch_id: fixture.source.clone(),
        })
        .await
        .unwrap_err();
    assert!(error.to_string().contains("unresolved scene conflict"));
    let active = svc
        .repository()
        .get_active_branch(&fixture.project)
        .await
        .unwrap();
    assert_eq!(active.id, fixture.source);
    let main = svc
        .repository()
        .list_scenes_by_project_and_branch(&fixture.project, &fixture.main)
        .await
        .unwrap();
    assert_eq!(
        main.iter()
            .map(|scene| scene.id.as_str())
            .collect::<Vec<_>>(),
        [fixture.main_scene.as_str()],
        "blocked promotion copied a non-conflicting scene into main",
    );
    assert_eq!(main[0].full_text, "Sera takes the canal route.");
    let source = svc
        .repository()
        .list_scenes_by_project_and_branch(&fixture.project, &fixture.source)
        .await
        .unwrap();
    assert_eq!(
        source
            .iter()
            .map(|scene| scene.id.as_str())
            .collect::<Vec<_>>(),
        fixture
            .source_scenes
            .iter()
            .map(String::as_str)
            .collect::<Vec<_>>(),
    );
    assert!(
        reopened_merge_state(&db) == before,
        "conflicting promotion changed durable branch rows"
    );
}

#[tokio::test]
async fn direct_merge_commits_the_nonconflicting_scene_and_reports_the_conflict() {
    let (tmp, svc) = fresh_service_local().await;
    let db = tmp.path().join("svc.db");
    let fixture = conflicting_merge_fixture(&svc, &db).await;
    let result = svc
        .merge_branch(merge_fixture_input(&fixture.project, &fixture.source))
        .await
        .unwrap();
    assert!(result.has_conflicts);
    assert_eq!(result.conflicts.len(), 1);
    assert_eq!(
        result.conflicts[0].source_scene_id,
        fixture.source_scenes[0]
    );
    assert_eq!(result.conflicts[0].target_scene_id, fixture.main_scene);
    assert_eq!(result.applied_scenes, 1);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let mut stmt = conn
        .prepare("SELECT full_text FROM scene WHERE branch_id = ?1 ORDER BY scene_order")
        .unwrap();
    let mut texts = |branch: &str| {
        stmt.query_map([branch], |row| row.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    };
    assert_eq!(
        texts(&fixture.main),
        ["Sera takes the canal route.", "Sera waits for the tide."]
    );
    assert_eq!(
        texts(&fixture.source),
        ["Sera takes the river route.", "Sera waits for the tide."]
    );
    let (active, staged): (String, i32) = conn
        .query_row(
            "SELECT active_branch_id, (SELECT COUNT(*) FROM canon_delta WHERE status = 'staged')
         FROM project WHERE id = ?1",
            [&fixture.project],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(active, fixture.source);
    assert_eq!(staged, 2);
}

#[tokio::test]
async fn merge_timeline_collision_does_not_publish_a_scene_on_error() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, original) =
        merge_fixture_project_and_scene(&svc, "The old watch ended.").await;
    merge_fixture_scene(&svc, &project, 1, "The dawn watch ended.").await;
    let event = |summary: &str| CreateTimelineEventInput {
        project_id: project.clone(),
        title: "The bell".into(),
        event_type: "milestone".into(),
        placement: StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            note: None,
        },
        summary: summary.into(),
        related_entity_ids: vec![],
    };
    let main_event = svc
        .create_timeline_event(event("Dawn"))
        .await
        .unwrap()
        .timeline_event_id;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let source_event = svc
        .create_timeline_event(event("Dusk"))
        .await
        .unwrap()
        .timeline_event_id;
    let source_scene = merge_fixture_scene(&svc, &project, 2, "The old bell rang.").await;
    let source_rule = svc
        .create_world_rule(CreateWorldRuleInput {
            project_id: project.clone(),
            rule_name: "Bell code".into(),
            rule_type: "navigation".into(),
            description: "Two bells summon the night watch.".into(),
            scan_pattern: None,
            relevance_tags: vec![],
            established_in: None,
        })
        .await
        .unwrap()
        .world_rule_id;
    svc.repository()
        .switch_active_branch(&project, &main)
        .await
        .unwrap();
    let db = tmp.path().join("svc.db");
    stage_merge_fixture_delta(&db, &project, &main, &original, "collision-main");
    stage_merge_fixture_delta(&db, &project, &source, &source_scene, "collision-source");

    let before = reopened_merge_state(&db);
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await;
    let error = result.unwrap_err();
    assert!(format!("{error:#}").contains("UNIQUE constraint failed: timeline_event.project_id, timeline_event.branch_id, timeline_event.title"));
    let found = svc
        .repository()
        .find_scene_by_natural_key(&project, &main, 1, 1, 2)
        .await
        .unwrap();
    assert!(
        found.is_none(),
        "scene persisted after the merge failed: {error:#}"
    );
    assert!(
        reopened_merge_state(&db) == before,
        "timeline collision changed durable branch rows"
    );

    rusqlite::Connection::open(&db)
        .unwrap()
        .execute(
            "UPDATE timeline_event SET title = 'The evening bell' WHERE id = ?1",
            [&source_event],
        )
        .unwrap();
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(result.target_branch_id, main);
    assert_eq!(result.applied_scenes, 1);
    assert!(!result.has_conflicts);
    let conn = rusqlite::Connection::open(&db).unwrap();
    let (active, copied_scene, original_event, moved_event, moved_rule, staged): (String, i32, i32, i32, i32, i32) =
        conn.query_row(
            "SELECT active_branch_id,
                 (SELECT COUNT(*) FROM scene WHERE branch_id = ?2 AND scene_order = 2 AND full_text = 'The old bell rang.'),
                 (SELECT COUNT(*) FROM timeline_event WHERE id = ?3 AND branch_id = ?2 AND title = 'The bell'),
                 (SELECT COUNT(*) FROM timeline_event WHERE id = ?4 AND branch_id = ?2 AND title = 'The evening bell'),
                 (SELECT COUNT(*) FROM world_rule WHERE id = ?5 AND branch_id = ?2),
                 (SELECT COUNT(*) FROM canon_delta WHERE status = 'staged')
             FROM project WHERE id = ?1",
            [&project, &main, &main_event, &source_event, &source_rule],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?, row.get(4)?, row.get(5)?)),
        ).unwrap();
    assert_eq!(
        (
            active,
            copied_scene,
            original_event,
            moved_event,
            moved_rule,
            staged
        ),
        (main, 1, 1, 1, 1, 2)
    );
}

#[tokio::test]
async fn merge_refuses_to_count_a_scene_that_was_never_copied() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The floodgate held.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    merge_fixture_scene(&svc, &project, 2, "The ferryman crossed.").await;
    let db = tmp.path().join("svc.db");
    rusqlite::Connection::open(&db)
        .unwrap()
        .execute_batch(
            "CREATE TRIGGER ignore_copied_scene BEFORE INSERT ON scene
         WHEN NEW.full_text = 'The ferryman crossed.'
         BEGIN SELECT RAISE(IGNORE); END;",
        )
        .unwrap();
    let before = reopened_merge_state(&db);
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await;
    assert!(
        result.is_err(),
        "merge returned success for an absent target scene: {result:?}"
    );
    assert!(reopened_merge_state(&db) == before);
}

async fn merge_fixture_project_and_scene(
    svc: &SqliteSpindleService,
    prose: &str,
) -> (String, String, String) {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput};
    let p = svc
        .create_project(CreateProjectInput {
            name: "Tide".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: p.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: prose.into(),
            summary: "Original".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    (p.project_id, p.branch_id, scene.scene_id)
}

async fn indexed_merge_rule(svc: &SqliteSpindleService, project: &str, text: &str) -> String {
    svc.create_world_rule(CreateWorldRuleInput {
        project_id: project.into(),
        rule_name: "Beacon code".into(),
        rule_type: "navigation".into(),
        description: text.into(),
        scan_pattern: None,
        relevance_tags: vec![],
        established_in: None,
    })
    .await
    .unwrap()
    .world_rule_id
}

async fn semantic_rule_ids(svc: &SqliteSpindleService, project: &str) -> Vec<String> {
    semantic_rule_ids_with_limit(svc, project, 20).await
}

async fn semantic_rule_ids_with_limit(
    svc: &SqliteSpindleService,
    project: &str,
    limit: usize,
) -> Vec<String> {
    use spindle_core::models::SearchBibleInput;
    svc.search_bible(SearchBibleInput {
        project_id: project.into(),
        query: "copper lantern signals the flood watch".into(),
        limit: Some(limit),
        mode: None,
        field: None,
        subject_table: None,
        format: None,
        budget_tokens: None,
    })
    .await
    .unwrap()
    .results
    .into_iter()
    .filter(|hit| hit.entity_type == "world_rule")
    .map(|hit| hit.entity_id)
    .collect()
}

#[tokio::test]
async fn merged_rule_remains_searchable_from_source_which_inherits_target() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let old = indexed_merge_rule(&svc, &project, "A wooden lantern signals the flood watch.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let moved =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    assert_eq!(semantic_rule_ids(&svc, &project).await, [moved.as_str()]);

    let output = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(output.target_branch_id, main);
    assert_eq!(
        svc.repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id,
        source
    );
    let rules = svc
        .repository()
        .list_world_rules_by_project_and_branch(&project, &source)
        .await
        .unwrap();
    assert_eq!(rules.len(), 1);
    assert_eq!(
        (rules[0].id.as_str(), rules[0].branch_id.as_str()),
        (moved.as_str(), main.as_str())
    );
    let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let counts: (i64, i64) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM search_embedding WHERE entity_id = ?1),
                (SELECT COUNT(*) FROM search_embedding WHERE entity_id = ?2 AND branch_id = ?3)",
            [&old, &moved, &main],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(counts, (0, 1));
    assert_eq!(
        semantic_rule_ids(&svc, &project).await,
        [moved.as_str()],
        "active source lost semantic search for its inherited rule"
    );
    svc.repository()
        .switch_active_branch(&project, &main)
        .await
        .unwrap();
    assert_eq!(semantic_rule_ids(&svc, &project).await, [moved.as_str()]);
}

#[tokio::test]
async fn late_ignored_rule_move_cannot_erase_existing_target_rule() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let old = indexed_merge_rule(&svc, &project, "A wooden lantern signals the flood watch.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    merge_fixture_scene(&svc, &project, 2, "The lantern was hung above the ferry.").await;
    let moved =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    let db = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER ignore_rule_rehome BEFORE UPDATE OF branch_id ON world_rule
         WHEN OLD.branch_id != NEW.branch_id AND OLD.description LIKE 'A copper lantern%'
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let before = reopened_merge_state(&db);
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await;
    let counts: (i64, i64, i64) = conn
        .query_row(
            "SELECT (SELECT COUNT(*) FROM world_rule WHERE id = ?1 AND branch_id = ?2),
                (SELECT COUNT(*) FROM world_rule WHERE id = ?3 AND branch_id = ?4),
                (SELECT COUNT(*) FROM search_embedding WHERE entity_id = ?3 AND branch_id = ?2)",
            [&old, &main, &moved, &source],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert!(
        result.is_err(),
        "merge returned {result:?} after ignoring the authoritative rule update, with reopened counts {counts:?}"
    );
    assert_eq!(counts, (1, 1, 0));
    assert!(reopened_merge_state(&db) == before);

    conn.execute_batch("DROP TRIGGER ignore_rule_rehome;")
        .unwrap();
    let retry = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(retry.applied_scenes, 1);
    let rule = svc.repository().get_world_rule(&moved).await.unwrap();
    assert_eq!(rule.branch_id, main);
    assert!(svc.repository().get_world_rule(&old).await.is_err());
}

#[tokio::test]
async fn sibling_merge_reconciles_former_and_new_descendant_search() {
    use spindle_core::models::RebuildSearchIndexInput;

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let root_rule =
        indexed_merge_rule(&svc, &project, "A wooden lantern signals the flood watch.").await;
    let source = named_merge_branch(&svc, &project, &main, "source").await;
    let former_descendant = named_merge_branch(&svc, &project, &source, "old descendant").await;
    let target = named_merge_branch(&svc, &project, &main, "sibling target").await;
    let target_descendant = named_merge_branch(&svc, &project, &target, "new descendant").await;
    let override_branch = named_merge_branch(&svc, &project, &target, "local override").await;

    let switch = |branch: String| {
        let svc = &svc;
        let project = &project;
        async move {
            svc.repository()
                .switch_active_branch(project, &branch)
                .await
                .unwrap();
        }
    };
    switch(override_branch.clone()).await;
    let override_rule =
        indexed_merge_rule(&svc, &project, "Iron bells signal the flood watch.").await;
    switch(source.clone()).await;
    let moved =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    switch(former_descendant.clone()).await;
    svc.rebuild_search_index(RebuildSearchIndexInput {
        project_id: project.clone(),
    })
    .await
    .unwrap();
    assert_eq!(semantic_rule_ids(&svc, &project).await, [moved.as_str()]);

    let mut input = merge_fixture_input(&project, &source);
    input.target_branch_id = Some(target.clone());
    let result = svc.merge_branch(input).await.unwrap();
    assert_eq!(result.target_branch_id, target);
    assert_eq!(
        svc.repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id,
        former_descendant,
    );
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let obsolete: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM search_embedding WHERE entity_id = ?1 AND branch_id IN (?2, ?3)",
            [&moved, &source, &former_descendant],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        obsolete, 0,
        "former descendants kept an obsolete projection"
    );
    assert_eq!(
        semantic_rule_ids(&svc, &project).await,
        [root_rule.as_str()]
    );
    for (branch, visible) in [
        (source, &root_rule),
        (main, &root_rule),
        (target, &moved),
        (target_descendant, &moved),
        (override_branch, &override_rule),
    ] {
        switch(branch).await;
        assert_eq!(semantic_rule_ids(&svc, &project).await, [visible.as_str()]);
    }
}

#[tokio::test]
async fn merge_rejects_an_ignored_canonical_fact_rehome() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let scene = merge_fixture_scene(&svc, &project, 2, "Two ferries crossed.").await;
    let fact = merge_fixture_fact(&svc, &project, &scene, "two", None).await;
    let db = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER ignore_fact_rehome BEFORE UPDATE OF branch_id ON canonical_fact
         WHEN OLD.branch_id != NEW.branch_id BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let before = reopened_merge_state(&db);
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await;
    assert!(
        result.is_err(),
        "merge accepted an ignored fact rehome: {result:?}"
    );
    assert!(reopened_merge_state(&db) == before);
    assert_eq!(
        svc.repository()
            .get_canonical_fact(&fact)
            .await
            .unwrap()
            .branch_id,
        source
    );
    conn.execute_batch("DROP TRIGGER ignore_fact_rehome;")
        .unwrap();
    let retry = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(retry.applied_scenes, 1);
    assert_eq!(
        svc.repository()
            .get_canonical_fact(&fact)
            .await
            .unwrap()
            .branch_id,
        main
    );
}

#[tokio::test]
async fn merge_rejects_an_ignored_quantity_scheme_copy() {
    use spindle_core::models::QuantityScheme;

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    merge_fixture_scene(&svc, &project, 2, "The purse changed hands.").await;
    let scheme = QuantityScheme {
        measure: "coin".into(),
        max_band_jump: Some(2),
        ..Default::default()
    };
    svc.repository()
        .upsert_project_quantity_scheme(&project, &source, &scheme)
        .await
        .unwrap();
    let db = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER ignore_scheme_copy BEFORE INSERT ON project_quantity_scheme
         WHEN NEW.measure = 'coin' BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let before = reopened_merge_state(&db);
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await;
    assert!(
        result.is_err(),
        "merge accepted an ignored quantity scheme: {result:?}"
    );
    assert!(reopened_merge_state(&db) == before);
    conn.execute_batch("DROP TRIGGER ignore_scheme_copy;")
        .unwrap();
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    let copied = svc
        .repository()
        .get_project_quantity_scheme(&project, &main, "coin")
        .await
        .unwrap()
        .unwrap();
    assert_eq!(copied.branch_id, main);
    assert_eq!(copied.scheme, scheme);
}

#[tokio::test]
async fn cancelling_promotion_after_switch_rolls_back_and_releases_the_writer() {
    use rusqlite::functions::FunctionFlags;
    use std::{
        sync::{Arc, mpsc},
        time::Duration,
    };
    use tokio::sync::oneshot;

    let (tmp, svc) = fresh_service_local().await;
    let svc = Arc::new(svc);
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let scene =
        merge_fixture_scene(&svc, &project, 2, "The lantern was hung above the ferry.").await;
    let rule_id =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    let db = tmp.path().join("svc.db");
    stage_merge_fixture_delta(&db, &project, &source, &scene, "cancel");
    let before = reopened_merge_state(&db);
    let (reached, paused) = oneshot::channel();
    let (release, resumed) = mpsc::channel();
    let mut reached = Some(reached);
    let pool = svc.repository().pool().clone();
    pool.write(move |conn| {
        conn.create_scalar_function(
            "s5_pause_switch",
            0,
            FunctionFlags::SQLITE_UTF8,
            move |_| {
                if let Some(reached) = reached.take() {
                    let _ = reached.send(());
                    resumed
                        .recv_timeout(Duration::from_secs(15))
                        .map_err(|error| rusqlite::Error::UserFunctionError(Box::new(error)))?;
                }
                Ok(0)
            },
        )?;
        conn.execute_batch(
            "CREATE TABLE s5_waiting_writer (id INTEGER PRIMARY KEY);
             CREATE TEMP TRIGGER s5_pause_promotion AFTER UPDATE OF active_branch_id ON project
             WHEN EXISTS (
                 SELECT 1 FROM scene WHERE branch_id = NEW.active_branch_id
                 AND full_text = 'The lantern was hung above the ferry.'
             )
             BEGIN SELECT s5_pause_switch(); END;",
        )
    })
    .await
    .unwrap();

    let input = SelectAlternativeInput {
        project_id: project.clone(),
        branch_id: source.clone(),
    };
    let promotion = {
        let svc = Arc::clone(&svc);
        let input = input.clone();
        tokio::spawn(async move { svc.select_alternative(input).await })
    };
    tokio::time::timeout(Duration::from_secs(10), paused)
        .await
        .unwrap()
        .unwrap();
    assert!(reopened_merge_state(&db) == before);

    let waiting = {
        let pool = pool.clone();
        tokio::spawn(async move {
            pool.write(|conn| conn.execute("INSERT INTO s5_waiting_writer VALUES (1)", []))
                .await
        })
    };
    promotion.abort();
    assert!(promotion.await.unwrap_err().is_cancelled());
    release.send(()).unwrap();
    assert_eq!(
        tokio::time::timeout(Duration::from_secs(10), waiting)
            .await
            .unwrap()
            .unwrap()
            .unwrap(),
        1
    );
    assert!(reopened_merge_state(&db) == before);
    let conn = rusqlite::Connection::open(&db).unwrap();
    assert_eq!(
        conn.query_row("SELECT id FROM s5_waiting_writer", [], |row| row
            .get::<_, i32>(0))
            .unwrap(),
        1
    );
    drop(conn);

    pool.write(|conn| conn.execute_batch("DROP TRIGGER s5_pause_promotion;"))
        .await
        .unwrap();
    let retry = svc.select_alternative(input).await.unwrap();
    assert_eq!(retry.target_branch_id, main);
    assert_eq!(
        svc.repository()
            .get_active_branch(&project)
            .await
            .unwrap()
            .id,
        main
    );
    assert_eq!(semantic_rule_ids(&svc, &project).await, [rule_id.as_str()]);
}

#[tokio::test]
async fn merged_branch_semantic_limit_is_applied_within_each_projection() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    let moved =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();

    for branch in [&source, &main] {
        svc.repository()
            .switch_active_branch(&project, branch)
            .await
            .unwrap();
        assert_eq!(semantic_rule_ids(&svc, &project).await, [moved.as_str()]);
        assert_eq!(
            semantic_rule_ids_with_limit(&svc, &project, 1).await,
            [moved.as_str()],
            "an identical vector in another branch must not consume this branch's top-k"
        );
    }
}

#[tokio::test]
async fn merge_rejects_a_rehomed_rule_with_changed_contents() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &source)
        .await
        .unwrap();
    merge_fixture_scene(&svc, &project, 2, "The lantern was hung above the ferry.").await;
    let moved =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    let db = tmp.path().join("svc.db");
    let conn = rusqlite::Connection::open(&db).unwrap();
    conn.execute_batch(
        "CREATE TRIGGER alter_rule_rehome AFTER UPDATE OF branch_id ON world_rule
         WHEN OLD.branch_id != NEW.branch_id
         BEGIN UPDATE world_rule SET description = 'Changed during merge' WHERE id = NEW.id; END;",
    )
    .unwrap();
    let before = reopened_merge_state(&db);
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await;
    assert!(
        result.is_err(),
        "merge published an altered rule: {result:?}"
    );
    assert!(reopened_merge_state(&db) == before);
    let rule = svc.repository().get_world_rule(&moved).await.unwrap();
    assert_eq!(
        rule.description,
        "A copper lantern signals the flood watch."
    );
    assert_eq!(rule.branch_id, source);
}

async fn drop_rule_vector_mirror(svc: &SqliteSpindleService, project: &str, rule: &str) {
    let (project, rule) = (project.to_owned(), rule.to_owned());
    let removed = svc
        .repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "DELETE FROM vec_embedding_gen_token_hash_v1_64 WHERE se_id IN (
                SELECT id FROM search_embedding WHERE project_id = ?1 AND entity_id = ?2
                AND generation_id = 'token-hash-v1:64'
             )",
                [&project, &rule],
            )
        })
        .await
        .unwrap();
    assert_eq!(removed, 1);
}

#[tokio::test]
async fn semantic_scope_tolerates_a_missing_vec_mirror() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let missing =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    let intact = svc
        .create_world_rule(CreateWorldRuleInput {
            project_id: project.clone(),
            rule_name: "Ferry signal".into(),
            rule_type: "navigation".into(),
            description: "A blue pennant calls for a ferry.".into(),
            scan_pattern: None,
            relevance_tags: vec![],
            established_in: None,
        })
        .await
        .unwrap()
        .world_rule_id;
    let other_branch = merge_fixture_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &other_branch)
        .await
        .unwrap();
    let out_of_scope =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    assert_eq!(
        semantic_rule_ids_with_limit(&svc, &project, 1).await,
        [out_of_scope.as_str()]
    );
    svc.repository()
        .switch_active_branch(&project, &main)
        .await
        .unwrap();

    let before = semantic_rule_ids(&svc, &project).await;
    assert_eq!(before.len(), 2);
    assert!(before.contains(&missing) && before.contains(&intact));
    assert_eq!(
        semantic_rule_ids_with_limit(&svc, &project, 1).await,
        [missing.as_str()]
    );

    drop_rule_vector_mirror(&svc, &project, &missing).await;
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let metadata_count = || {
        db.query_row(
            "SELECT COUNT(*) FROM search_embedding WHERE project_id = ?1 AND entity_id IN (?2, ?3)",
            [&project, &missing, &intact],
            |row| row.get::<_, i64>(0),
        )
        .unwrap()
    };
    assert_eq!(metadata_count(), 2);
    assert_eq!(semantic_rule_ids(&svc, &project).await, [intact.as_str()]);
    assert_eq!(
        semantic_rule_ids_with_limit(&svc, &project, 1).await,
        [intact.as_str()]
    );
    assert_eq!(metadata_count(), 2, "search must leave metadata unchanged");
}

#[tokio::test]
async fn semantic_scope_returns_empty_when_no_vec_mirror_exists() {
    let (_tmp, svc) = fresh_service_local().await;
    let (project, _, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let rule =
        indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    assert_eq!(
        semantic_rule_ids_with_limit(&svc, &project, 1).await,
        [rule.as_str()]
    );
    drop_rule_vector_mirror(&svc, &project, &rule).await;
    assert!(
        semantic_rule_ids_with_limit(&svc, &project, 1)
            .await
            .is_empty()
    );
}

#[tokio::test]
async fn merge_rebinds_existing_copied_and_pending_embeddings_to_the_new_owner() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.queue_planning_embedding(&project, &source, &moved, &doc)
        .await
        .unwrap();
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let owners = |table: &str, branch: &str| {
        db.query_row(
            &format!("SELECT source_kind, source_branch_id FROM {table} WHERE entity_id = ?1 AND branch_id = ?2"),
            [&moved, branch], |row| Ok((row.get::<_,String>(0)?, row.get::<_, Option<String>>(1)?)),
        ).unwrap()
    };
    for table in ["search_embedding", "planning_embedding_refresh"] {
        assert_eq!(
            owners(table, &source),
            ("authored".into(), Some(source.clone()))
        );
    }

    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    for table in ["search_embedding", "planning_embedding_refresh"] {
        for projection in [&source, &main] {
            assert_eq!(
                owners(table, projection),
                ("authored".into(), Some(main.clone())),
                "{table} on {projection} has the wrong owner"
            );
        }
    }
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    for branch in [&main, &source] {
        assert_eq!(
            owners("search_embedding", branch),
            ("authored".into(), Some(main.clone()))
        );
    }
}

#[tokio::test]
async fn merge_preserves_independent_projections_of_moved_and_replaced_rules() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let old = indexed_merge_rule(&svc, &project, "A brass lantern signals the flood watch.").await;
    let sister = named_merge_branch(&svc, &project, &main, "independent").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.queue_planning_embedding(&project, &source, &moved, &doc)
        .await
        .unwrap();
    let raw = crate::ai::SearchDocument::from_entity(
        "world_rule",
        "Radio log",
        "A different signal was recorded.",
        &[],
    );
    for id in [&moved, &old] {
        repo.upsert_search_embedding_document(&project, &sister, id, &raw)
            .await
            .unwrap();
    }
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let independent = || {
        db.prepare(
            "SELECT id, entity_id, content, embedding FROM search_embedding
             WHERE project_id = ?1 AND branch_id = ?2 AND source_kind = 'independent'
             AND source_branch_id IS NULL ORDER BY id",
        )
        .unwrap()
        .query_map([&project, &sister], |row| {
            Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?,
                row.get::<_, Vec<u8>>(3)?,
            ))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let before = independent();
    assert_eq!(before.len(), 2);
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(independent(), before);
    repo.flush_planning_embeddings(&project).await.unwrap();
    assert_eq!(independent(), before);
}

#[tokio::test]
async fn merge_keeps_raw_legacy_slots_and_retires_ambiguous_old_vectors() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let old = indexed_merge_rule(&svc, &project, "A brass lantern signals the flood watch.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.queue_planning_embedding(&project, &source, &moved, &doc)
        .await
        .unwrap();
    let raw = crate::ai::SearchDocument {
        content: "Notebook transcription of a coded message.".into(),
        ..doc
    };
    repo.upsert_search_embedding_document(&project, &main, &moved, &raw)
        .await
        .unwrap();
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE search_embedding SET source_kind = 'legacy', source_branch_id = NULL
         WHERE branch_id = ?1 AND entity_id IN (?2,?3)",
            [&main, &old, &moved],
        )
        .unwrap(),
        2
    );
    let old_blob = |table: &str| {
        db.query_row(
            &format!("SELECT id, embedding FROM {table} WHERE entity_id = ?1 AND branch_id = ?2"),
            [&old, &main],
            |row| Ok((row.get::<_, String>(0)?, row.get::<_, Vec<u8>>(1)?)),
        )
    };
    let old_vector = old_blob("search_embedding").unwrap();
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    assert_eq!(db.query_row(
        "SELECT content, source_kind FROM search_embedding WHERE branch_id = ?1 AND entity_id = ?2",
        [&main, &moved], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?)),
    ).unwrap(), (raw.content, "legacy".into()));
    assert_eq!(
        old_blob("retired_legacy_search_embedding").unwrap(),
        old_vector
    );
}

#[tokio::test]
async fn merge_defers_a_missing_vector_and_never_uses_an_independent_seed() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    // Even a byte-identical document has independent provenance.
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.upsert_search_embedding_document(&project, &source, &moved, &doc)
        .await
        .unwrap();
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    let counts = || {
        db.query_row(
        "SELECT (SELECT COUNT(*) FROM search_embedding WHERE branch_id = ?1 AND entity_id = ?2),
                (SELECT COUNT(*) FROM planning_embedding_refresh WHERE branch_id = ?1 AND entity_id = ?2
                 AND source_kind = 'authored' AND source_branch_id = ?1)",
        [&main, &moved], |row| Ok((row.get::<_,usize>(0)?,row.get::<_,usize>(1)?))
    ).unwrap()
    };
    assert_eq!(counts(), (0, 1));
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    assert_eq!(counts(), (1, 0));
    assert_eq!(
        db.query_row(
            "SELECT source_kind FROM search_embedding WHERE entity_id = ?1 AND branch_id = ?2",
            [&moved, &source],
            |row| row.get::<_, String>(0),
        )
        .unwrap(),
        "independent"
    );
}

#[tokio::test]
async fn delayed_merged_refresh_yields_to_a_new_independent_publication() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.queue_planning_embedding(&project, &main, &moved, &doc)
        .await
        .unwrap();
    let raw = crate::ai::SearchDocument::from_entity(
        "world_rule",
        "Signal log",
        "An independent account.",
        &[],
    );
    repo.upsert_search_embedding_document(&project, &main, &moved, &raw)
        .await
        .unwrap();
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    assert_eq!(db.query_row(
        "SELECT content, source_kind FROM search_embedding WHERE branch_id = ?1 AND entity_id = ?2",
        [&main, &moved], |row| Ok((row.get::<_,String>(0)?,row.get::<_,String>(1)?)),
    ).unwrap(), (raw.content, "independent".into()));
}

#[tokio::test]
async fn merge_respects_independent_pending_work_even_on_the_same_entity() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.queue_planning_embedding(&project, &source, &moved, &doc)
        .await
        .unwrap();
    // These publications share an opaque ID but belong to different tables.
    let independent = crate::ai::SearchDocument::from_entity(
        "field_notes",
        "Signal log",
        "An independent account.",
        &[],
    );
    repo.queue_planning_embedding(&project, &main, &moved, &independent)
        .await
        .unwrap();
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT entity_table, source_kind, content FROM planning_embedding_refresh
          WHERE branch_id = ?1 AND entity_id = ?2 AND entity_table = 'field_notes'",
            [&main, &moved],
            |row| Ok((
                row.get::<_, String>(0)?,
                row.get::<_, String>(1)?,
                row.get::<_, String>(2)?
            )),
        )
        .unwrap(),
        (
            "field_notes".into(),
            "independent".into(),
            independent.content
        )
    );
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM search_embedding WHERE branch_id = ?1 AND entity_id = ?2",
            [&main, &moved],
            |row| row.get::<_, usize>(0),
        )
        .unwrap(),
        2
    );
}

#[tokio::test]
async fn refused_merge_source_stamp_rolls_back_the_entire_move() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    indexed_merge_rule(&svc, &project, "A copper lantern signals the flood watch.").await;
    let path = tmp.path().join("svc.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_owner_update BEFORE UPDATE OF source_branch_id ON search_embedding
         WHEN NEW.source_branch_id IS NOT OLD.source_branch_id
         BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let before = reopened_merge_state(&path);
    let result = svc
        .merge_branch(merge_fixture_input(&project, &source))
        .await;
    assert!(
        result.is_err(),
        "published a move without updating its provenance"
    );
    assert_eq!(reopened_merge_state(&path), before);
    db.execute_batch("DROP TRIGGER reject_owner_update")
        .unwrap();
    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
}

#[tokio::test]
async fn merge_recovers_authored_refresh_after_other_table_leaves_queue() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let child = named_merge_branch(&svc, &project, &source, "source child").await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.upsert_search_embedding_document(&project, &source, &moved, &doc)
        .await
        .unwrap();
    let raw = crate::ai::SearchDocument::from_entity(
        "field_notes",
        "Signal log",
        "An independent account.",
        &[],
    );
    repo.queue_planning_embedding(&project, &main, &moved, &raw)
        .await
        .unwrap();

    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    assert_eq!(repo.get_world_rule(&moved).await.unwrap().branch_id, main);
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);

    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    for (branch, kind, provenance) in [
        (&source, "world_rule", "independent"),
        (&main, "field_notes", "independent"),
        (&child, "world_rule", "authored"),
    ] {
        assert_eq!(
            db.query_row(
                "SELECT source_kind FROM search_embedding
                 WHERE entity_id = ?1 AND branch_id = ?2 AND entity_table = ?3",
                rusqlite::params![moved, branch, kind],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            provenance,
        );
    }
    repo.switch_active_branch(&project, &main).await.unwrap();
    assert_eq!(
        semantic_rule_ids(&svc, &project).await,
        [moved.as_str()],
        "the independent field note must not make the now-authored rule permanently unsearchable on main"
    );
}

#[tokio::test]
async fn refused_merged_refresh_keeps_work_and_does_not_create_orphan_vector() {
    assert_refused_merged_refresh("BEFORE INSERT", "SELECT RAISE(IGNORE);").await;
}

#[tokio::test]
async fn removed_merged_refresh_metadata_keeps_work_and_does_not_create_orphan_vector() {
    assert_refused_merged_refresh(
        "AFTER INSERT",
        "DELETE FROM search_embedding WHERE id = NEW.id;",
    )
    .await;
}

#[tokio::test]
async fn changed_merged_refresh_title_keeps_the_job_until_publication_is_exact() {
    assert_refused_merged_refresh(
        "AFTER INSERT",
        "UPDATE search_embedding SET title = 'Other' WHERE id = NEW.id;",
    )
    .await;
}

async fn assert_refused_merged_refresh(when: &str, action: &str) {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.upsert_search_embedding_document(&project, &source, &moved, &doc)
        .await
        .unwrap();

    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    let path = tmp.path().join("svc.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.query_row(
            "SELECT source_branch_id FROM planning_embedding_refresh
             WHERE entity_id = ?1 AND branch_id = ?2",
            [&moved, &main],
            |row| row.get::<_, String>(0)
        )
        .unwrap(),
        main
    );
    db.execute_batch(&format!(
        "CREATE TRIGGER reject_queued_merge_insert {when} ON search_embedding
         WHEN NEW.entity_table = 'world_rule' AND NEW.source_kind = 'authored'
         BEGIN {action} END;"
    ))
    .unwrap();
    let remaining = repo.flush_planning_embeddings(&project).await.unwrap();
    let orphan_count: i64 = repo
        .pool()
        .read(|db| {
            db.query_row(
                "SELECT COUNT(*) FROM vec_embedding_gen_token_hash_v1_64 AS vec
                 LEFT JOIN search_embedding AS s ON s.id = vec.se_id
                 WHERE s.id IS NULL",
                [],
                |row| row.get(0),
            )
        })
        .await
        .unwrap();
    assert_eq!(
        (remaining, orphan_count),
        (1, 0),
        "a refused authored row must retain the durable merged refresh without an orphan vector"
    );
    db.execute_batch("DROP TRIGGER reject_queued_merge_insert")
        .unwrap();
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    repo.switch_active_branch(&project, &main).await.unwrap();
    assert_eq!(semantic_rule_ids(&svc, &project).await, [moved.as_str()]);
}

#[tokio::test]
async fn merge_rollback_flush_and_rewind_preserve_raw_legacy_and_remove_authored() {
    use spindle_core::embeddings::*;
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let save = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.clone(),
            name: "Before rule".into(),
            description: None,
        })
        .await
        .unwrap();
    let source = merge_fixture_branch(&svc, &project, &main).await;
    let child = named_merge_branch(&svc, &project, &source, "source child").await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &source).await.unwrap();
    let text = "A copper lantern signals the flood watch.";
    let moved = indexed_merge_rule(&svc, &project, text).await;
    let old_generation = repo.active_embedding_generation(&project).await.unwrap();
    let rebuilt = svc
        .rebuild_embedding_generation(RebuildEmbeddingGenerationInputV1 {
            project_id: project.clone(),
            spec: EmbeddingGenerationSpecV1 {
                provider: EmbeddingProviderKindV1::TokenHash,
                model: "merge-rewind-review".into(),
                dimension: 64,
                metric: EmbeddingMetricV1::Cosine,
                normalization: EmbeddingNormalizationV1::L2,
                version: "merge-rewind-review-v1".into(),
            },
            quality_probe: None,
            rollback_window_seconds: 60,
        })
        .await
        .unwrap();
    assert!(rebuilt.activated);
    let new_generation = repo.active_embedding_generation(&project).await.unwrap();
    let raw = crate::ai::SearchDocument {
        entity_table: "world_rule".into(),
        title: "Signal log".into(),
        excerpt: "An independent account.".into(),
        content: "A private publication about the flood watch.".into(),
    };
    let mut raw_vector = vec![0.0; 64];
    raw_vector[0] = 1.0;
    repo.upsert_embedding_document_for_generation(
        &project,
        Some(&main),
        &moved,
        &raw,
        &old_generation,
        &raw_vector,
    )
    .await
    .unwrap();
    let path = tmp.path().join("svc.db");
    let db = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        db.execute(
            "UPDATE search_embedding SET source_kind = 'legacy'
             WHERE branch_id = ?1 AND entity_id = ?2 AND generation_id = ?3",
            [&main, &moved, &old_generation.generation_id],
        )
        .unwrap(),
        1
    );
    let raw_bytes = |db: &rusqlite::Connection| {
        db.query_row(
            "SELECT id, source_kind, content, embedding, updated_at FROM search_embedding
             WHERE branch_id = ?1 AND entity_id = ?2 AND generation_id = ?3",
            [&main, &moved, &old_generation.generation_id],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, String>(2)?,
                    row.get::<_, Vec<u8>>(3)?,
                    row.get::<_, i64>(4)?,
                ))
            },
        )
        .unwrap()
    };
    let before = raw_bytes(&db);
    let authored = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    repo.queue_planning_embedding(&project, &source, &moved, &authored)
        .await
        .unwrap();

    svc.merge_branch(merge_fixture_input(&project, &source))
        .await
        .unwrap();
    for generation in [&old_generation, &new_generation] {
        for branch in [&source, &child] {
            assert_eq!(
                db.query_row(
                    "SELECT source_branch_id FROM search_embedding
                     WHERE branch_id = ?1 AND entity_id = ?2 AND generation_id = ?3",
                    [branch, &moved, &generation.generation_id],
                    |row| row.get::<_, String>(0)
                )
                .unwrap(),
                main
            );
        }
    }
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM planning_embedding_refresh
             WHERE entity_id = ?1 AND source_branch_id = ?2",
            [&moved, &main],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        3
    );
    let rollback = repo.rollback_embedding_generation(&project).await.unwrap();
    assert_eq!(rollback.active_generation_id, old_generation.generation_id);
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    assert_eq!(raw_bytes(&db), before);

    repo.switch_active_branch(&project, &main).await.unwrap();
    let rewind = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.clone(),
            save_point_id: save.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(rewind.status, "restored");
    assert!(repo.get_world_rule(&moved).await.is_err());
    let reopened = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(raw_bytes(&reopened), before);
    assert_eq!(
        reopened
            .query_row(
                "SELECT COUNT(*) FROM search_embedding
                 WHERE entity_id = ?1 AND source_kind = 'authored'",
                [&moved],
                |row| row.get::<_, i64>(0),
            )
            .unwrap(),
        0
    );
}

#[tokio::test]
async fn rewind_drops_only_the_authored_refresh_when_another_table_shares_its_id() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let save = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.clone(),
            name: "Before rule".into(),
            description: None,
        })
        .await
        .unwrap();
    let repo = svc.repository();
    let text = "A copper lantern signals the flood watch.";
    let rule = indexed_merge_rule(&svc, &project, text).await;
    let doc = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    let note =
        crate::ai::SearchDocument::from_entity("field_notes", "Signal log", "High water.", &[]);
    for publication in [&doc, &note] {
        repo.queue_planning_embedding(&project, &main, &rule, publication)
            .await
            .unwrap();
    }
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    let queued = || {
        db.prepare(
            "SELECT entity_table, source_kind FROM planning_embedding_refresh
                    WHERE branch_id=?1 AND entity_id=?2 ORDER BY entity_table",
        )
        .unwrap()
        .query_map([&main, &rule], |row| {
            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    let independent = ("field_notes".to_owned(), "independent".to_owned());
    assert_eq!(
        queued(),
        [
            independent.clone(),
            ("world_rule".into(), "authored".into())
        ]
    );
    let result = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.clone(),
            save_point_id: save.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(result.status, "restored");
    assert_eq!(queued(), [independent]);
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    assert_eq!(db.query_row(
        "SELECT entity_table, content FROM search_embedding WHERE branch_id=?1 AND entity_id=?2",
        [&main,&rule], |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
    ).unwrap(), ("field_notes".into(), note.content));
    assert!(semantic_rule_ids(&svc, &project).await.is_empty());
}

#[tokio::test]
async fn entity_flush_keeps_same_id_other_table_work_out_of_scope() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = merge_fixture_project_and_scene(&svc, "The river floods.").await;
    let repo = svc.repository();
    let text = "A copper lantern signals the flood watch.";
    let entity = indexed_merge_rule(&svc, &project, text).await;
    let rule = crate::ai::SearchDocument::from_entity("world_rule", "Beacon code", text, &[]);
    let note = crate::ai::SearchDocument::from_entity(
        "field_notes",
        "Signal log",
        "An independent account.",
        &[],
    );
    for document in [&rule, &note] {
        repo.queue_planning_embedding(&project, &main, &entity, document)
            .await
            .unwrap();
    }
    let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_unrelated_note BEFORE INSERT ON search_embedding
         WHEN NEW.entity_table = 'field_notes' BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    let result = repo
        .flush_entity_embedding(&project, &main, "world_rule", &entity)
        .await;
    let (authored_published, independent_queued): (i64, i64) = db
        .query_row(
            "SELECT (SELECT COUNT(*) FROM search_embedding WHERE project_id = ?1
                        AND branch_id = ?2 AND entity_id = ?3 AND entity_table = 'world_rule'
                        AND source_kind = 'authored'),
                (SELECT COUNT(*) FROM planning_embedding_refresh WHERE project_id = ?1
                        AND branch_id = ?2 AND entity_id = ?3 AND entity_table = 'field_notes')",
            [&project, &main, &entity],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!((authored_published, independent_queued), (1, 1));
    db.execute_batch("DROP TRIGGER reject_unrelated_note")
        .unwrap();
    let second = repo
        .flush_entity_embedding(&project, &main, "world_rule", &entity)
        .await;
    let unrelated_after_retry: i64 = db
        .query_row(
            "SELECT COUNT(*) FROM planning_embedding_refresh WHERE project_id = ?1
         AND branch_id = ?2 AND entity_id = ?3 AND entity_table = 'field_notes'",
            [&project, &main, &entity],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(
        (result.is_ok(), second.is_ok(), unrelated_after_retry),
        (true, true, 1),
        "a targeted authored refresh must leave the other table pending: {result:?}, {second:?}",
    );
    repo.queue_planning_embedding(&project, &main, &entity, &rule)
        .await
        .unwrap();
    db.execute_batch(
        "CREATE TRIGGER reject_authored_rule BEFORE INSERT ON search_embedding
         WHEN NEW.entity_table = 'world_rule' BEGIN SELECT RAISE(IGNORE); END;",
    )
    .unwrap();
    assert!(
        repo.flush_entity_embedding(&project, &main, "world_rule", &entity)
            .await
            .is_err(),
        "a refused refresh for the requested table must still report pending work"
    );
    db.execute_batch("DROP TRIGGER reject_authored_rule")
        .unwrap();

    let child = merge_fixture_branch(&svc, &project, &main).await;
    repo.queue_planning_embedding(&project, &child, &entity, &note)
        .await
        .unwrap();
    assert_eq!(
        repo.flush_queued_embeddings(&project, Some(&main), None)
            .await
            .unwrap(),
        0
    );
    let published_notes = || {
        db.prepare(
            "SELECT branch_id FROM search_embedding WHERE project_id = ?1 AND entity_id = ?2
             AND entity_table = 'field_notes' AND source_kind = 'independent'
             ORDER BY branch_id",
        )
        .unwrap()
        .query_map([&project, &entity], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap()
    };
    assert_eq!(published_notes().as_slice(), std::slice::from_ref(&main));
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    let mut both_branches = [main, child];
    both_branches.sort();
    assert_eq!(published_notes(), both_branches);
}
