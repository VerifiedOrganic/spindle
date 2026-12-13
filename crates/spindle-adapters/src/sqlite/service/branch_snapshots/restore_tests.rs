use super::*;

#[tokio::test]
async fn restore_same_save_point_preserves_scene_clock() {
    use spindle_core::models::{
        ContentRating, CreateSavePointInput, RestoreSavePointInput, SaveSceneDraftInput,
        SetSceneClockInput, StoryClock,
    };

    let (_tmp, svc) = fresh_service().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "Clock checkpoint".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "p".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "Sera reaches the market at dawn.".into(),
            summary: "Sera reaches the market.".into(),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let clock = StoryClock {
        day_index: Some(7),
        time_of_day: Some(360),
        ..Default::default()
    };
    svc.set_scene_clock(SetSceneClockInput {
        project_id: project.project_id.clone(),
        scene_id: scene.scene_id.clone(),
        clock: clock.clone(),
        temporal_mode: Some("linear".into()),
        thread_key: Some("market".into()),
    })
    .await
    .unwrap();
    let before = svc
        .repository()
        .get_scene_clock(&scene.scene_id)
        .await
        .unwrap()
        .expect("stored clock after setting it");
    assert_eq!(before.clock, clock);

    let save = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "market morning".into(),
            description: None,
        })
        .await
        .unwrap();
    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.project_id.clone(),
            save_point_id: save.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    assert_eq!(
        svc.repository()
            .get_scene(&scene.scene_id)
            .await
            .unwrap()
            .summary,
        "Sera reaches the market."
    );
    let after = svc
        .repository()
        .get_scene_clock(&scene.scene_id)
        .await
        .unwrap()
        .expect("restoring a save point must retain the scene clock it captured");
    assert_eq!(after.clock, before.clock);
    assert_eq!(after.temporal_mode, before.temporal_mode);
    assert_eq!(after.thread_key, before.thread_key);
}

async fn audit_project_and_scene(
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

#[tokio::test]
async fn parent_restore_preserves_child_state_for_a_retained_character() {
    use spindle_core::models::*;
    let (_tmp, svc) = fresh_service_local().await;
    let (pid, main, _) = audit_project_and_scene(&svc, "The old watch ended.").await;
    let hero = svc
        .create_character(CreateCharacterInput {
            project_id: pid.clone(),
            name: "Kael".into(),
            summary: "Guard captain".into(),
            role: "lead".into(),
            realm: None,
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            aliases: vec![],
            initial_state: None,
        })
        .await
        .unwrap();
    let save = svc
        .create_save_point(CreateSavePointInput {
            project_id: pid.clone(),
            name: "Main".into(),
            description: None,
        })
        .await
        .unwrap();
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: pid.clone(),
            parent_branch_id: Some(main.clone()),
            name: "tide".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    let switch = |branch_id: String| SwitchBranchInput {
        project_id: pid.clone(),
        branch_id,
    };
    svc.switch_branch(switch(child.branch_id.clone()))
        .await
        .unwrap();
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: pid.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: "Kael took the key.".into(),
            summary: "Key".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let commit = svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: hero.character_id.clone(),
            scene_id: Some(scene.scene_id),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: Default::default(),
                goals: None,
                status: None,
                notes: Some(vec!["iron key".into()]),
                source_summary: Some("Key".into()),
            },
        })
        .await
        .unwrap();
    let before = svc
        .repository()
        .get_character_state_by_id(&commit.state_id)
        .await
        .unwrap();
    assert_eq!(before.branch_id, child.branch_id);
    svc.switch_branch(switch(main)).await.unwrap();
    svc.restore_save_point(RestoreSavePointInput {
        project_id: pid,
        save_point_id: save.save_point_id,
    })
    .await
    .unwrap();
    let after = svc
        .repository()
        .get_character_state_by_id(&commit.state_id)
        .await
        .expect("Restoring main must not delete a child's character state");
    assert_eq!(after.notes, before.notes);
}

async fn checkpoint(svc: &SqliteSpindleService, project: &str) -> String {
    svc.create_save_point(spindle_core::models::CreateSavePointInput {
        project_id: project.into(),
        name: "Before".into(),
        description: None,
    })
    .await
    .unwrap()
    .save_point_id
}

fn rewind(project: &str, save_point: String) -> spindle_core::models::RestoreSavePointInput {
    spindle_core::models::RestoreSavePointInput {
        project_id: project.into(),
        save_point_id: save_point,
    }
}

fn restore_fixture_db(tmp: &tempfile::TempDir) -> rusqlite::Connection {
    let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
    conn.pragma_update(None, "foreign_keys", "ON").unwrap();
    conn
}

async fn restore_fixture_character(svc: &SqliteSpindleService, project: &str) -> String {
    restore_fixture_character_named(svc, project, "Keeper").await
}

async fn restore_fixture_character_named(
    svc: &SqliteSpindleService,
    project: &str,
    name: &str,
) -> String {
    svc.create_character(spindle_core::models::CreateCharacterInput {
        project_id: project.into(),
        name: name.into(),
        summary: "Guards the crossing".into(),
        role: "lead".into(),
        realm: None,
        voice_profile: Default::default(),
        emotional_profile: Default::default(),
        aliases: vec![],
        initial_state: None,
    })
    .await
    .unwrap()
    .character_id
}

#[tokio::test]
async fn parent_rewind_rejects_unrestorable_child_dependency() {
    use spindle_core::models::*;
    let (tmp, svc) = fresh_service_local().await;
    let (project, parent, _) = audit_project_and_scene(&svc, "First.").await;
    let save = checkpoint(&svc, &project).await;
    let hero = restore_fixture_character(&svc, &project).await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            parent_branch_id: Some(parent.clone()),
            name: "keep authoring".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    let db = restore_fixture_db(&tmp);
    db.execute(
        "INSERT INTO character_state
         (id, project_id, branch_id, character_id, book_number, chapter_number, scene_order,
          emotional_state, goals, status, notes, created_at)
         VALUES ('character_state:child', ?1, ?2, ?3, 1, 1, 1, '{}', '[]', '[]', '[\"key\"]', 17)",
        (&project, &child.branch_id, &hero),
    )
    .unwrap();
    let err = svc
        .restore_save_point(rewind(&project, save))
        .await
        .expect_err("rewind would erase the child's inherited character state");
    let detail = format!("{err:#}");
    assert!(
        detail.contains("character_state") && detail.contains(&hero),
        "{detail}"
    );
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        reopened
            .query_row(
                "SELECT notes FROM character_state WHERE id = 'character_state:child'",
                [],
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "[\"key\"]",
    );
    assert_eq!(
        svc.repository()
            .get_character(&hero)
            .await
            .unwrap()
            .branch_id,
        parent
    );
    assert_eq!(
        svc.repository()
            .list_all_save_points(&project)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn save_point_restore_rewinds_authored_dependents_and_backup_replays_them() {
    use spindle_core::models::*;
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "Before the flood.").await;
    let hero = restore_fixture_character(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "INSERT INTO timeline_event
         (id, project_id, branch_id, title, event_type, placement, summary, related_entity_ids, created_at, updated_at)
         VALUES ('timeline_event:flood', ?1, ?2, 'Flood', 'incident', '{\"book_number\":1,\"chapter_number\":1}', 'High water', '[]', 1, 1)",
        (&project, &branch),
    )
    .unwrap();
    for (table, key, id, day) in [
        ("scene_clock", "scene_id", scene.as_str(), 7),
        (
            "timeline_event_clock",
            "timeline_event_id",
            "timeline_event:flood",
            8,
        ),
    ] {
        db.execute(
            &format!("INSERT INTO {table} ({key}, project_id, branch_id, day_index, created_at, updated_at)
                      VALUES (?1, ?2, ?3, ?4, 1, 1)"),
            (id, &project, &branch, day),
        ).unwrap();
    }
    svc.repository()
        .upsert_character_birth(
            &hero,
            &project,
            &StoryClock {
                day_index: Some(-11),
                ..Default::default()
            },
        )
        .await
        .unwrap();
    db.execute(
        "INSERT INTO research_usage
         (id, project_id, branch_id, run_id, scene_id, source_ids, note_ids, claim_ids,
          query_pack_input, context_hash, created_at)
         VALUES ('research_usage:crossing', ?1, ?2, 'run:crossing', ?3, '[]', '[]', '[]', '{}', 'research-a', 1)",
        (&project, &branch, &scene),
    ).unwrap();

    db.execute(
        "INSERT INTO scene_source_link
         (id, project_id, scene_id, source_path, content_sha256, linked_at, updated_at)
         VALUES ('scene_source_link:fieldnotes', ?1, ?2, 'fieldnotes.md', 'hash-a', 1, 1)",
        (&project, &scene),
    )
    .unwrap();
    for branch_name in ["child banks", "sibling banks"] {
        let fork = svc
            .create_branch(CreateBranchInput {
                project_id: project.clone(),
                parent_branch_id: Some(branch.clone()),
                name: branch_name.into(),
                branch_type: "feature".into(),
                description: None,
            })
            .await
            .unwrap();
        db.execute(
            "INSERT INTO knowledge_fact
             (id, project_id, branch_id, character_id, fact, normalized_fact, source_summary,
              tags, reader_visible, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, ?5, ?5, 'River', '[]', 1, 17, 17)",
            (
                format!("knowledge_fact:{branch_name}"),
                &project,
                &fork.branch_id,
                &hero,
                branch_name,
            ),
        )
        .unwrap();
        db.execute(
            "INSERT INTO knows (in_id, out_id, project_id, branch_id, reader_visible, created_at, updated_at)
             VALUES (?1, ?2, ?3, ?4, 1, 17, 17)",
            (&hero, format!("knowledge_fact:{branch_name}"), &project, &fork.branch_id),
        ).unwrap();
    }

    let save = checkpoint(&svc, &project).await;
    db.execute_batch(
        "UPDATE scene_clock SET day_index = 27;
         UPDATE timeline_event_clock SET day_index = 28;
         UPDATE character_birth SET birth_day_index = -21;
         UPDATE research_usage SET context_hash = 'research-b';
         UPDATE scene_source_link SET content_sha256 = 'hash-b';",
    )
    .unwrap();
    let restored = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();

    let assert_state = |scene_day, event_day, birth, research, source_hash| {
        let db = restore_fixture_db(&tmp);
        let integer = |query: &str| db.query_row(query, [], |row| row.get::<_, i64>(0)).unwrap();
        assert_eq!(integer("SELECT day_index FROM scene_clock"), scene_day);
        assert_eq!(
            integer("SELECT day_index FROM timeline_event_clock"),
            event_day
        );
        assert_eq!(
            integer("SELECT birth_day_index FROM character_birth"),
            birth
        );
        assert_eq!(
            db.query_row(
                "SELECT context_hash FROM research_usage WHERE id = 'research_usage:crossing'",
                [],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
            research,
        );
        assert_eq!(db.query_row(
            "SELECT content_sha256 FROM scene_source_link WHERE id = 'scene_source_link:fieldnotes'",
            [], |row| row.get::<_, String>(0)
        ).unwrap(), source_hash);
        assert_eq!(
            integer(
                "SELECT COUNT(*) FROM knowledge_fact WHERE fact IN ('child banks', 'sibling banks')"
            ),
            2
        );
        assert_eq!(integer("SELECT COUNT(*) FROM knows"), 2);
        assert_eq!(integer("SELECT COUNT(*) FROM pragma_foreign_key_check"), 0);
    };
    assert_state(7, 8, -11, "research-a", "hash-a");
    svc.restore_save_point(rewind(&project, restored.backup_save_point_id))
        .await
        .unwrap();
    assert_state(27, 28, -21, "research-b", "hash-b");
}

#[tokio::test]
async fn save_point_restore_updates_retained_ids_in_swapped_and_reused_slots() {
    use spindle_core::models::SaveSceneDraftInput;
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, first) = audit_project_and_scene(&svc, "First.").await;
    let make_scene = |order| SaveSceneDraftInput {
        project_id: project.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: order,
        full_text: format!("Scene at {order}."),
        summary: format!("Scene at {order}."),
        ..Default::default()
    };
    let second = svc.save_scene_draft(make_scene(2)).await.unwrap().scene_id;
    let third = svc.save_scene_draft(make_scene(3)).await.unwrap().scene_id;
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    db.execute_batch(
        "CREATE TABLE retained_scene_deletions (id TEXT NOT NULL);
         CREATE TRIGGER witness_scene_delete BEFORE DELETE ON scene
         BEGIN INSERT INTO retained_scene_deletions VALUES (old.id); END;",
    )
    .unwrap();
    db.execute_batch(
        "UPDATE scene SET scene_order = 99 WHERE scene_order = 1;
         UPDATE scene SET scene_order = 1 WHERE scene_order = 2;
         UPDATE scene SET scene_order = 2 WHERE scene_order = 99;
         DELETE FROM scene WHERE scene_order = 3;",
    )
    .unwrap();
    db.execute("DELETE FROM retained_scene_deletions", [])
        .unwrap();
    let replacement = svc.save_scene_draft(make_scene(3)).await.unwrap().scene_id;

    svc.restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    let db = restore_fixture_db(&tmp);
    let mut deleted = db
        .prepare("SELECT id FROM retained_scene_deletions ORDER BY id")
        .unwrap();
    let deleted = deleted
        .query_map([], |row| row.get::<_, String>(0))
        .unwrap()
        .collect::<rusqlite::Result<Vec<_>>>()
        .unwrap();
    assert_eq!(deleted, vec![replacement]);
    for (id, expected) in [(first, 1), (second, 2), (third, 3)] {
        assert_eq!(
            svc.repository().get_scene(&id).await.unwrap().scene_order,
            expected
        );
    }
}

#[tokio::test]
async fn save_point_restore_rejects_inconsistent_row_before_backup() {
    assert_registered_checkpoint_rejected(|payload| {
        payload["tables"]["scene"][0]["project_id"] = serde_json::json!("project:unrelated");
    })
    .await;
}

#[tokio::test]
async fn save_point_retry_rejects_an_attachment_outside_the_snapshot() {
    assert_registered_checkpoint_rejected(|payload| {
        payload["tables"]["scene_clock"][0]["scene_id"] = serde_json::json!("scene:missing");
    })
    .await;
}

async fn assert_registered_checkpoint_rejected(damage: fn(&mut serde_json::Value)) {
    use spindle_core::models::{CreateSavePointInput, SetSceneClockInput, StoryClock};
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "Before.").await;
    svc.set_scene_clock(SetSceneClockInput {
        project_id: project.clone(),
        scene_id: scene.clone(),
        clock: StoryClock {
            day_index: Some(7),
            ..Default::default()
        },
        temporal_mode: Some("linear".into()),
        thread_key: Some("market".into()),
    })
    .await
    .unwrap();
    let save = checkpoint(&svc, &project).await;
    let saved = svc.repository().get_save_point(&save).await.unwrap();
    let path = svc
        .repository()
        .data_dir()
        .join(saved.snapshot_file_path.unwrap());
    let mut payload: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    let request = CreateSavePointInput {
        project_id: project.clone(),
        name: "Before".into(),
        description: None,
    };
    assert_eq!(
        svc.create_save_point_with_id(request.clone(), Some(&branch), &save)
            .await
            .unwrap()
            .save_point_id,
        save
    );
    damage(&mut payload);
    let bytes = serde_json::to_vec_pretty(&payload).unwrap();
    std::fs::write(path, &bytes).unwrap();
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE save_point SET snapshot_sha256 = ?1 WHERE id = ?2",
        (crate::sqlite::import::sha256_hex(&bytes), &save),
    )
    .unwrap();
    db.execute(
        "UPDATE scene SET full_text = 'Current.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    let retry = svc
        .create_save_point_with_id(request, Some(&branch), &save)
        .await;
    assert!(
        svc.restore_save_point(rewind(&project, save))
            .await
            .is_err()
    );
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        reopened
            .query_row(
                "SELECT COUNT(*) FROM save_point WHERE project_id = ?1",
                [&project],
                |row| row.get::<_, i64>(0)
            )
            .unwrap(),
        1,
        "preflight must detect inconsistent rows before creating a backup",
    );
    assert_eq!(
        svc.repository().get_scene(&scene).await.unwrap().full_text,
        "Current."
    );
    assert!(
        retry.is_err(),
        "retry accepted inconsistent snapshot ownership: {retry:?}"
    );
}

#[tokio::test]
async fn save_point_restore_preserves_absent_legacy_sections_but_clears_explicit_empty_sections() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "Before.").await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "INSERT INTO scene_clock (scene_id, project_id, branch_id, day_index, created_at, updated_at)
         VALUES (?1, ?2, ?3, 14, 1, 1)",
        (&scene, &project, &branch),
    ).unwrap();
    let mut payload = svc
        .build_project_export_payload(
            &project,
            "spindle-save-point-v1",
            std::collections::BTreeMap::new(),
        )
        .await
        .unwrap()
        .payload;
    payload["tables"]
        .as_object_mut()
        .unwrap()
        .remove("scene_clock");

    let restore = async |snapshot: &serde_json::Value| {
        let snapshot = build_branch_restore_snapshot(&svc.repository, &project, &branch, snapshot)
            .await
            .unwrap();
        svc.repository()
            .restore_branch_snapshot(&project, &branch, &snapshot)
            .await
            .unwrap();
    };
    restore(&payload).await;
    assert_eq!(
        svc.repository()
            .get_scene_clock(&scene)
            .await
            .unwrap()
            .unwrap()
            .clock
            .day_index,
        Some(14),
    );
    payload["tables"]["scene_clock"] = serde_json::json!([]);
    restore(&payload).await;
    assert!(
        svc.repository()
            .get_scene_clock(&scene)
            .await
            .unwrap()
            .is_none()
    );
    assert_eq!(svc.repository().get_scene(&scene).await.unwrap().id, scene);
}

#[tokio::test]
async fn save_point_restore_rejects_branch_switch_between_file_and_database_publication() {
    use spindle_core::models::CreateBranchInput;
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "Current.").await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            parent_branch_id: Some(branch.clone()),
            name: "Child".into(),
            branch_type: "feature".into(),
            description: None,
        })
        .await
        .unwrap();
    let repo = svc.repository();
    let current = repo
        .capture_branch_pre_image(&project, Some(&branch), None)
        .await
        .unwrap();
    let save = format!("save_point:{}", ulid::Ulid::new());
    let publication = svc
        .publish_save_point_file(&current, &save, "Before".into(), None)
        .unwrap();
    repo.switch_active_branch(&project, &child.branch_id)
        .await
        .unwrap();
    let err = repo
        .register_save_point_publication(&current, &publication)
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("active branch changed"));
    let db = restore_fixture_db(&tmp);
    assert_eq!(
        db.query_row(
            "SELECT active_branch_id FROM project WHERE id = ?1",
            [&project],
            |r| r.get::<_, String>(0)
        )
        .unwrap(),
        child.branch_id
    );
    assert_eq!(
        db.query_row("SELECT COUNT(*) FROM save_point", [], |r| r
            .get::<_, i64>(0))
            .unwrap(),
        0
    );
    assert_eq!(
        svc.repository().get_scene(&scene).await.unwrap().full_text,
        "Current."
    );
}

#[tokio::test]
async fn save_point_restore_fences_edit_after_the_backup_is_published() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "First.").await;
    let repo = svc.repository();
    let intended = repo
        .capture_branch_pre_image(&project, Some(&branch), None)
        .await
        .unwrap()
        .snapshot;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE scene SET full_text = 'Second.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    let backup = repo
        .capture_branch_pre_image(&project, Some(&branch), Some(&intended))
        .await
        .unwrap();
    let save = format!("save_point:{}", ulid::Ulid::new());
    let publication = svc
        .publish_save_point_file(&backup, &save, "Before".into(), None)
        .unwrap();
    repo.register_save_point_publication(&backup, &publication)
        .await
        .unwrap();
    db.execute(
        "UPDATE scene SET full_text = 'Third.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    let err = repo
        .apply_branch_restore(&backup, &intended, Some(&publication))
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("changed while preparing"));
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        reopened
            .query_row(
                "SELECT full_text FROM scene WHERE id = ?1",
                [&scene],
                |row| row.get::<_, String>(0)
            )
            .unwrap(),
        "Third."
    );
    let saved = repo.get_save_point(&save).await.unwrap();
    let (_, payload) = svc.read_save_point_file(&saved).unwrap();
    assert_eq!(payload["tables"]["scene"][0]["full_text"], "Second.");
}

#[tokio::test]
async fn save_point_publication_recovers_after_file_only_interruption() {
    use spindle_core::models::CreateSavePointInput;
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "Still here.").await;
    let pre_image = svc
        .repository()
        .capture_branch_pre_image(&project, Some(&branch), None)
        .await
        .unwrap();
    let save = format!("save_point:{}", ulid::Ulid::new());
    let published = svc
        .publish_save_point_file(&pre_image, &save, "Interrupted".into(), None)
        .unwrap();
    let path = svc.repository().data_dir().join(&published.relative_path);
    let bytes = std::fs::read(&path).unwrap();
    assert!(
        svc.repository()
            .find_save_point(&save)
            .await
            .unwrap()
            .is_none()
    );
    drop(svc);

    let pool = crate::sqlite::SqlitePool::open(&tmp.path().join("svc.db"))
        .await
        .unwrap();
    let repo = crate::sqlite::Repository::with_model_router(
        pool,
        tmp.path().join("data"),
        crate::ai::ModelRouter::local_only(),
    );
    let svc = SqliteSpindleService::new(repo);
    let input = CreateSavePointInput {
        project_id: project.clone(),
        name: "Interrupted".into(),
        description: None,
    };
    for _ in 0..2 {
        let saved = svc
            .create_save_point_with_id(input.clone(), Some(&branch), &save)
            .await
            .unwrap();
        assert_eq!(saved.save_point_id, save);
        assert_eq!(saved.branch_id, branch);
    }
    assert_eq!(
        svc.repository()
            .list_all_save_points(&project)
            .await
            .unwrap()
            .len(),
        1
    );
    assert_eq!(
        std::fs::read(path).unwrap(),
        bytes,
        "retry reuses the exact durable file"
    );
    assert_eq!(
        svc.repository().get_scene(&scene).await.unwrap().full_text,
        "Still here."
    );
}

#[tokio::test]
async fn save_point_restore_keeps_verified_backup_after_database_rewind_error() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, scene) = audit_project_and_scene(&svc, "Before.").await;
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE scene SET full_text = 'Current.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_rewind BEFORE UPDATE OF full_text ON scene
         BEGIN SELECT RAISE(ABORT, 'injected restore write failure'); END;",
    )
    .unwrap();
    let err = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap_err();
    assert!(format!("{err:#}").contains("injected restore write failure"));
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        reopened
            .query_row("SELECT full_text FROM scene WHERE id = ?1", [&scene], |r| r
                .get::<_, String>(0))
            .unwrap(),
        "Current."
    );
    let backups = svc
        .repository()
        .list_all_save_points(&project)
        .await
        .unwrap();
    assert_eq!(backups.len(), 2);
    let backup = backups
        .iter()
        .find(|point| point.name.starts_with("pre-restore-"))
        .unwrap();
    assert_eq!(
        svc.read_save_point_file(backup).unwrap().1["tables"]["scene"][0]["full_text"],
        "Current."
    );
}

async fn edit_indexed_character(svc: &SqliteSpindleService, db: &rusqlite::Connection, id: &str) {
    db.execute(
        "UPDATE character SET summary = 'New duties.' WHERE id = ?1",
        [id],
    )
    .unwrap();
    let repo = svc.repository();
    let character = repo.get_character(id).await.unwrap();
    repo.refresh_search_embedding_for_entity(
        &character.project_id,
        &character.branch_id,
        id,
        &character_search_document(&character),
    )
    .await
    .unwrap();
}

#[tokio::test]
async fn save_point_restore_reports_search_rebuild_failure_after_commit() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, scene) = audit_project_and_scene(&svc, "Before.").await;
    let hero = restore_fixture_character(&svc, &project).await;
    let stable = restore_fixture_character_named(&svc, &project, "Archivist").await;
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE scene SET full_text = 'Current.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    edit_indexed_character(&svc, &db, &hero).await;
    let index_state = |db: &rusqlite::Connection, entity: &str| {
        use rusqlite::OptionalExtension;
        db.query_row(
            "SELECT id, embedding, updated_at, excerpt FROM search_embedding WHERE entity_id = ?1",
            [entity],
            |r| {
                Ok((
                    r.get::<_, String>(0)?,
                    r.get::<_, Vec<u8>>(1)?,
                    r.get::<_, i64>(2)?,
                    r.get::<_, String>(3)?,
                ))
            },
        )
        .optional()
        .unwrap()
    };
    let stable_before = index_state(&db, &stable).unwrap();
    db.execute_batch(
        "CREATE TRIGGER fail_index_rebuild BEFORE INSERT ON search_embedding
         WHEN NEW.entity_id IN (SELECT id FROM character WHERE name = 'Keeper')
         BEGIN SELECT RAISE(ABORT, 'injected index rebuild failure'); END;",
    )
    .unwrap();
    let restored = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(restored.status, "restored_index_rebuild_failed");
    assert_eq!(
        svc.repository().get_scene(&scene).await.unwrap().full_text,
        "Before."
    );
    assert_eq!(
        svc.repository().get_character(&hero).await.unwrap().name,
        "Keeper"
    );
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(index_state(&reopened, &stable), Some(stable_before.clone()));
    assert_eq!(
        index_state(&reopened, &hero),
        None,
        "failed refresh must not leave a stale document"
    );
    let backup = svc
        .repository()
        .get_save_point(&restored.backup_save_point_id)
        .await
        .unwrap();
    assert_eq!(
        svc.read_save_point_file(&backup).unwrap().1["tables"]["scene"][0]["full_text"],
        "Current."
    );
    db.execute_batch("DROP TRIGGER fail_index_rebuild").unwrap();
    let inverse = svc
        .restore_save_point(rewind(&project, restored.backup_save_point_id))
        .await
        .unwrap();
    assert_eq!(inverse.status, "restored");
    assert_eq!(index_state(&reopened, &hero).unwrap().3, "New duties.");
    assert_eq!(index_state(&reopened, &stable), Some(stable_before));
}

async fn s1_review_create_timeline_event(
    svc: &SqliteSpindleService,
    project: &str,
    related_entity_ids: Vec<String>,
) -> String {
    use spindle_core::models::*;
    svc.create_timeline_event(CreateTimelineEventInput {
        project_id: project.into(),
        title: "A bridge opens".into(),
        event_type: "history".into(),
        placement: StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: None,
            note: None,
        },
        summary: "The early travelers cross the bridge.".into(),
        related_entity_ids,
    })
    .await
    .unwrap()
    .timeline_event_id
}

async fn s1_review_feature_branch(svc: &SqliteSpindleService, project: &str, main: &str) -> String {
    use spindle_core::models::*;
    svc.create_branch(CreateBranchInput {
        project_id: project.into(),
        parent_branch_id: Some(main.into()),
        name: "Secondary".into(),
        branch_type: "feature".into(),
        description: None,
    })
    .await
    .unwrap()
    .branch_id
}

#[tokio::test]
async fn s1_review_merged_event_with_clock_can_be_checkpointed() {
    use spindle_core::models::*;
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = audit_project_and_scene(&svc, "Original.").await;
    let branch = s1_review_feature_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &branch)
        .await
        .unwrap();
    let event = s1_review_create_timeline_event(&svc, &project, vec![]).await;
    let clock = StoryClock {
        day_index: Some(8),
        ..Default::default()
    };
    svc.set_timeline_event_clock(SetTimelineEventClockInput {
        project_id: project.clone(),
        timeline_event_id: event.clone(),
        clock: clock.clone(),
    })
    .await
    .unwrap();
    svc.merge_branch(MergeBranchInput {
        project_id: project.clone(),
        source_branch_id: branch.clone(),
        target_branch_id: Some(main.clone()),
        merge_type: "fast_forward".into(),
    })
    .await
    .unwrap();
    svc.repository()
        .switch_active_branch(&project, &main)
        .await
        .unwrap();
    assert_eq!(
        svc.repository()
            .get_timeline_event(&event)
            .await
            .unwrap()
            .branch_id,
        main
    );
    assert_eq!(
        svc.repository()
            .get_timeline_event_clock(&event)
            .await
            .unwrap()
            .unwrap()
            .clock,
        clock
    );
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE timeline_event_clock SET branch_id = ?1 WHERE timeline_event_id = ?2",
        (&branch, &event),
    )
    .unwrap();
    let saved = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.clone(),
            name: "After direct merge".into(),
            description: None,
        })
        .await;
    let count: i64 = db
        .query_row("SELECT COUNT(*) FROM save_point", [], |row| row.get(0))
        .unwrap();
    assert!(
        saved.is_ok(),
        "clock attached to a directly merged event must allow a target checkpoint, got {} with {count} saved points",
        saved.unwrap_err()
    );
    let saved = saved.unwrap();
    let later = StoryClock {
        day_index: Some(28),
        ..Default::default()
    };
    svc.set_timeline_event_clock(SetTimelineEventClockInput {
        project_id: project.clone(),
        timeline_event_id: event.clone(),
        clock: later.clone(),
    })
    .await
    .unwrap();
    let rewind_out = svc
        .restore_save_point(rewind(&project, saved.save_point_id))
        .await
        .unwrap();
    let recorded = |day, stamp: &str| {
        let db = restore_fixture_db(&tmp);
        assert_eq!(db.query_row(
            "SELECT day_index, branch_id FROM timeline_event_clock WHERE timeline_event_id = ?1",
            [&event], |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?))
        ).unwrap(), (day, stamp.to_owned()));
    };
    recorded(8, &branch);
    svc.restore_save_point(rewind(&project, rewind_out.backup_save_point_id))
        .await
        .unwrap();
    recorded(28, &main);
}

#[tokio::test]
async fn s1_review_v2_missing_required_column_is_rejected_before_backup() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, scene) = audit_project_and_scene(&svc, "Original.").await;
    let save = checkpoint(&svc, &project).await;
    let data_dir = svc.repository().data_dir();
    let saved = svc.repository().get_save_point(&save).await.unwrap();
    let path = data_dir.join(saved.snapshot_file_path.unwrap());
    let mut payload: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    payload["tables"]["scene"][0]
        .as_object_mut()
        .unwrap()
        .remove("full_text")
        .unwrap();
    let bytes = serde_json::to_vec_pretty(&payload).unwrap();
    std::fs::write(path, &bytes).unwrap();
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE save_point SET snapshot_sha256 = ?1 WHERE id = ?2",
        (crate::sqlite::import::sha256_hex(&bytes), &save),
    )
    .unwrap();
    db.execute(
        "UPDATE scene SET full_text = 'Later prose.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    let result = svc.restore_save_point(rewind(&project, save)).await;
    let reopened = restore_fixture_db(&tmp);
    let text: String = reopened
        .query_row(
            "SELECT full_text FROM scene WHERE id = ?1",
            [&scene],
            |row| row.get(0),
        )
        .unwrap();
    let count: i64 = reopened
        .query_row("SELECT COUNT(*) FROM save_point", [], |row| row.get(0))
        .unwrap();
    assert!(
        result.is_err() && count == 1 && text == "Later prose.",
        "incomplete v2 scene row should fail preflight before publishing backup, got {result:?}, prose {text:?}, {count} saved points"
    );
}

#[tokio::test]
async fn s1_review_parent_rewind_rejects_child_timeline_reference_in_json() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = audit_project_and_scene(&svc, "Original.").await;
    let checkpoint = checkpoint(&svc, &project).await;
    let hero = restore_fixture_character(&svc, &project).await;
    let branch = s1_review_feature_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &branch)
        .await
        .unwrap();
    let event = s1_review_create_timeline_event(&svc, &project, vec![hero.clone()]).await;
    svc.repository()
        .switch_active_branch(&project, &main)
        .await
        .unwrap();
    let result = svc.restore_save_point(rewind(&project, checkpoint)).await;
    let reopened = restore_fixture_db(&tmp);
    let character: bool = reopened
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM character WHERE id = ?1)",
            [&hero],
            |row| row.get(0),
        )
        .unwrap();
    let refs: String = reopened
        .query_row(
            "SELECT related_entity_ids FROM timeline_event WHERE id = ?1",
            [&event],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(serde_json::from_str::<Vec<String>>(&refs).unwrap(), [hero]);
    assert!(
        result.is_err() && character,
        "child event {event} should continue to resolve its recorded parent character, got {result:?}, character exists={character}"
    );
}

#[tokio::test]
async fn s1_review_cancelled_restore_finishes_derived_index_reconciliation() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, scene) = audit_project_and_scene(&svc, "Original.").await;
    let retained = restore_fixture_character(&svc, &project).await;
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE scene SET full_text = 'Later.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    edit_indexed_character(&svc, &db, &retained).await;
    let hero = restore_fixture_character_named(&svc, &project, "Later arrival").await;
    let before: i64 = db
        .query_row(
            "SELECT count(*) FROM search_embedding WHERE entity_id = ?1",
            [&hero],
            |row| row.get(0),
        )
        .unwrap();
    assert!(before > 0);
    let (entered_tx, entered_rx) = tokio::sync::oneshot::channel();
    let (allow_tx, allow_rx) = std::sync::mpsc::channel();
    let (indexed_tx, indexed_rx) = tokio::sync::oneshot::channel();
    svc.repository()
        .pool()
        .write(move |conn| {
            let mut entered_tx = Some(entered_tx);
            conn.create_scalar_function(
                "s1_review_rewind_barrier",
                0,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                move |_| {
                    if let Some(entered_tx) = entered_tx.take() {
                        let _ = entered_tx.send(());
                        let _ = allow_rx.recv();
                    }
                    Ok(0_i64)
                },
            )?;
            let mut indexed_tx = Some(indexed_tx);
            conn.create_scalar_function(
                "s1_review_rewind_indexed",
                0,
                rusqlite::functions::FunctionFlags::SQLITE_UTF8,
                move |_| {
                    if let Some(tx) = indexed_tx.take() {
                        let _ = tx.send(());
                    }
                    Ok(0_i64)
                },
            )?;
            conn.execute_batch(
                "CREATE TEMP TRIGGER s1_review_rewind_barrier BEFORE UPDATE OF full_text ON scene
             BEGIN SELECT s1_review_rewind_barrier(); END;
             CREATE TEMP TRIGGER s1_review_rewind_indexed AFTER INSERT ON search_embedding
             WHEN NEW.entity_id IN (SELECT id FROM character WHERE name = 'Keeper')
             BEGIN SELECT s1_review_rewind_indexed(); END;",
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let restore = {
        let svc = svc.clone();
        let project = project.clone();
        tokio::spawn(async move { svc.restore_save_point(rewind(&project, save)).await })
    };
    tokio::time::timeout(std::time::Duration::from_secs(10), entered_rx)
        .await
        .expect("restore writer no trigger")
        .unwrap();
    let backups = svc
        .repository()
        .list_all_save_points(&project)
        .await
        .unwrap();
    assert_eq!(backups.len(), 2);
    restore.abort();
    assert!(restore.await.unwrap_err().is_cancelled());
    allow_tx.send(()).unwrap();
    svc.repository().pool().write(|_| Ok(())).await.unwrap();
    let reopened = restore_fixture_db(&tmp);
    let text: String = reopened
        .query_row(
            "SELECT full_text FROM scene WHERE id = ?1",
            [&scene],
            |row| row.get(0),
        )
        .unwrap();
    let count: i64 = reopened
        .query_row(
            "SELECT count(*) FROM search_embedding WHERE entity_id = ?1",
            [&hero],
            |row| row.get(0),
        )
        .unwrap();
    let character: bool = reopened
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM character WHERE id = ?1)",
            [&hero],
            |row| row.get(0),
        )
        .unwrap();
    assert!(
        text != "Original." || count == 0,
        "cancelled restore committed {text:?}, character exists={character}, but left {count} persisted embedding rows for deleted character {hero}"
    );
    assert_eq!(text, "Original.");
    assert!(!character);
    tokio::time::timeout(std::time::Duration::from_secs(10), indexed_rx)
        .await
        .expect("detached restore did not finish rebuilding the retained document")
        .unwrap();
    svc.repository().pool().write(|_| Ok(())).await.unwrap();
    let excerpt: String = reopened
        .query_row(
            "SELECT excerpt FROM search_embedding WHERE entity_id = ?1",
            [&retained],
            |row| row.get(0),
        )
        .unwrap();
    assert_eq!(excerpt, "Guards the crossing");
    assert_eq!(
        svc.repository()
            .list_all_save_points(&project)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn s1_review_v2_wrong_sqlite_type_is_rejected_before_backup() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, scene) = audit_project_and_scene(&svc, "Original.").await;
    let save = checkpoint(&svc, &project).await;
    let saved = svc.repository().get_save_point(&save).await.unwrap();
    let path = svc
        .repository()
        .data_dir()
        .join(saved.snapshot_file_path.unwrap());
    let mut payload: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    payload["tables"]["scene"][0]["scene_order"] = serde_json::json!("not an integer");
    let bytes = serde_json::to_vec_pretty(&payload).unwrap();
    std::fs::write(path, &bytes).unwrap();
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE save_point SET snapshot_sha256 = ?1 WHERE id = ?2",
        (crate::sqlite::import::sha256_hex(&bytes), &save),
    )
    .unwrap();
    let result = svc.restore_save_point(rewind(&project, save)).await;
    let reopened = restore_fixture_db(&tmp);
    let value: String = reopened
        .query_row(
            "SELECT typeof(scene_order) || ':' || scene_order FROM scene WHERE id = ?1",
            [&scene],
            |row| row.get(0),
        )
        .unwrap();
    let count: i64 = reopened
        .query_row("SELECT COUNT(*) FROM save_point", [], |row| row.get(0))
        .unwrap();
    assert!(
        result.is_err() && count == 1 && value == "integer:1",
        "v2 scene order should pass integer validation before changing state, got {result:?}, scene order {value:?}, {count} saved points"
    );
}

#[tokio::test]
async fn s1_review_clock_cannot_use_a_stamp_from_another_project() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = audit_project_and_scene(&svc, "Crossing.").await;
    let (_, other_branch, _) = audit_project_and_scene(&svc, "Unrelated.").await;
    let event = s1_review_create_timeline_event(&svc, &project, vec![]).await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "INSERT INTO timeline_event_clock (timeline_event_id, project_id, branch_id, day_index, created_at, updated_at)
         VALUES (?1, ?2, ?3, 8, 1, 1)", (&event, &project, &other_branch),
    ).unwrap();
    let Err(error) = svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: project.clone(),
            name: "Conflicting clock stamp".into(),
            description: None,
        })
        .await
    else {
        panic!("clock stamp borrowed from another project must refuse checkpoint");
    };
    assert!(format!("{error:#}").contains("timeline_event_clock"));
    assert_eq!(
        svc.repository()
            .get_timeline_event(&event)
            .await
            .unwrap()
            .branch_id,
        main
    );
    assert_eq!(
        svc.repository()
            .get_timeline_event_clock(&event)
            .await
            .unwrap()
            .unwrap()
            .clock
            .day_index,
        Some(8)
    );
    assert!(
        svc.repository()
            .list_all_save_points(&project)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn s1_review_v2_writer_checks_the_restored_values_before_commit() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, _, scene) = audit_project_and_scene(&svc, "Original.").await;
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE scene SET full_text = 'Later.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();
    db.execute_batch(
        "CREATE TRIGGER disturb_rewound_value AFTER UPDATE OF full_text ON scene
         WHEN NEW.full_text = 'Original.'
         BEGIN UPDATE scene SET full_text = 'Unexpected.' WHERE id = NEW.id; END;",
    )
    .unwrap();
    let result = svc.restore_save_point(rewind(&project, save)).await;
    let reopened = restore_fixture_db(&tmp);
    let text: String = reopened
        .query_row("SELECT full_text FROM scene WHERE id = ?1", [&scene], |r| {
            r.get(0)
        })
        .unwrap();
    assert!(
        result.is_err() && text == "Later.",
        "restore writer accepted a mismatched v2 value, got {result:?}, prose {text:?}"
    );
    assert_eq!(
        svc.repository()
            .list_all_save_points(&project)
            .await
            .unwrap()
            .len(),
        2
    );
}

#[tokio::test]
async fn s1_review_rewind_can_remove_an_owned_json_link_and_keeps_historical_dangling_links() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = audit_project_and_scene(&svc, "Original.").await;
    let historical = "character:legacy-reference";
    let event = s1_review_create_timeline_event(&svc, &project, vec![historical.into()]).await;
    let save = checkpoint(&svc, &project).await;
    let hero = restore_fixture_character(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    db.execute(
        "UPDATE timeline_event SET related_entity_ids = ?1 WHERE id = ?2",
        (serde_json::json!([historical, &hero]).to_string(), &event),
    )
    .unwrap();
    let branch = s1_review_feature_branch(&svc, &project, &main).await;
    svc.repository()
        .switch_active_branch(&project, &branch)
        .await
        .unwrap();
    let child = s1_review_create_timeline_event(&svc, &project, vec![historical.into()]).await;
    svc.repository()
        .switch_active_branch(&project, &main)
        .await
        .unwrap();
    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert!(svc.repository().get_character(&hero).await.is_err());
    assert_eq!(
        svc.repository()
            .get_timeline_event(&event)
            .await
            .unwrap()
            .related_entity_ids,
        [historical]
    );
    assert_eq!(
        svc.repository()
            .get_timeline_event(&child)
            .await
            .unwrap()
            .related_entity_ids,
        [historical]
    );
    svc.restore_save_point(rewind(&project, output.backup_save_point_id))
        .await
        .unwrap();
    assert!(svc.repository().get_character(&hero).await.is_ok());
    assert_eq!(
        svc.repository()
            .get_timeline_event(&event)
            .await
            .unwrap()
            .related_entity_ids,
        [historical, &hero]
    );
}

#[tokio::test]
async fn s1_review_parent_rewind_guards_nested_child_outline_scene_link() {
    use spindle_core::models::*;
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = audit_project_and_scene(&svc, "First.").await;
    let save = checkpoint(&svc, &project).await;
    let later = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: "A later crossing.".into(),
            summary: "Later.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    let child = s1_review_feature_branch(&svc, &project, &main).await;
    let db = restore_fixture_db(&tmp);
    let beats = serde_json::json!([{"order": 1, "summary": "The crossing.", "scene_id": later.scene_id, "status": "draft"}]);
    db.execute(
        "INSERT INTO chapter_outline (id, chapter_id, branch_id, format, content, beats, updated_at)
         SELECT 'chapter_outline:child-crossing', chapter_id, ?1, 'markdown', '', ?2, 1
         FROM scene WHERE id = ?3",
        (&child, beats.to_string(), &later.scene_id),
    ).unwrap();
    let error = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap_err();
    let detail = format!("{error:#}");
    assert!(
        detail.contains("chapter_outline:child-crossing") && detail.contains(&later.scene_id),
        "{detail}"
    );
    let reopened = restore_fixture_db(&tmp);
    let recorded: String = reopened
        .query_row(
            "SELECT beats FROM chapter_outline WHERE id = 'chapter_outline:child-crossing'",
            [],
            |r| r.get(0),
        )
        .unwrap();
    assert_eq!(
        serde_json::from_str::<serde_json::Value>(&recorded).unwrap(),
        beats
    );
    assert!(svc.repository().get_scene(&later.scene_id).await.is_ok());
    assert_eq!(
        svc.repository()
            .list_all_save_points(&project)
            .await
            .unwrap()
            .len(),
        1
    );
}

#[tokio::test]
async fn s1_review_delayed_rewind_embedding_cannot_overwrite_a_newer_character_edit() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "First.").await;
    let character = restore_fixture_character(&svc, &project).await;
    let repo = svc.repository();
    let saved = repo
        .capture_branch_pre_image(&project, Some(&branch), None)
        .await
        .unwrap()
        .snapshot;
    let db = restore_fixture_db(&tmp);
    edit_indexed_character(&svc, &db, &character).await;
    let current = repo
        .capture_branch_pre_image(&project, Some(&branch), Some(&saved))
        .await
        .unwrap();
    let refresh = repo
        .apply_branch_restore(&current, &saved, None)
        .await
        .unwrap();
    assert_eq!(refresh.len(), 1);
    let before: bool = db
        .query_row(
            "SELECT EXISTS(SELECT 1 FROM search_embedding WHERE entity_id = ?1)",
            [&character],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        !before,
        "the authoritative commit removes the old search document"
    );

    edit_indexed_character(&svc, &db, &character).await;
    let error = repo
        .refresh_rewound_search(&project, &branch, refresh)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("changed during search refresh"),
        "{error:#}"
    );
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        reopened
            .query_row(
                "SELECT excerpt FROM search_embedding WHERE entity_id = ?1",
                [&character],
                |r| r.get::<_, String>(0)
            )
            .unwrap(),
        "New duties."
    );
}

#[tokio::test]
async fn s1_review_old_authoring_document_cannot_repopulate_search_after_rewind() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "First.").await;
    let id = restore_fixture_character(&svc, &project).await;
    let save = checkpoint(&svc, &project).await;
    let repo = svc.repository();
    let db = restore_fixture_db(&tmp);
    let target = character_search_document(&repo.get_character(&id).await.unwrap());
    let child = s1_review_feature_branch(&svc, &project, &branch).await;
    repo.queue_planning_embedding(&project, &child, &id, &target)
        .await
        .unwrap();
    edit_indexed_character(&svc, &db, &id).await;
    let pending = character_search_document(&repo.get_character(&id).await.unwrap());
    repo.queue_planning_embedding(&project, &branch, &id, &pending)
        .await
        .unwrap();
    let sibling = restore_fixture_named_branch(&svc, &project, &branch, "Other saved search").await;
    let separate =
        SearchDocument::from_entity("character", "Child index", "Distinct archived note", &[]);
    db.execute(
        "INSERT INTO planning_embedding_refresh
           (project_id, branch_id, entity_id, entity_table, title, excerpt, content)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
        (
            &project,
            &sibling,
            &id,
            &separate.entity_table,
            &separate.title,
            &separate.excerpt,
            &separate.content,
        ),
    )
    .unwrap();
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM planning_embedding_refresh WHERE entity_id = ?1",
            [&id],
            |r| r.get::<_, i64>(0)
        )
        .unwrap(),
        3,
    );
    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");

    let result = repo
        .refresh_search_embedding_for_entity(&project, &branch, &id, &pending)
        .await;
    let reopened = restore_fixture_db(&tmp);
    let stored: String = reopened
        .query_row(
            "SELECT excerpt FROM search_embedding WHERE entity_id = ?1",
            [&id],
            |r| r.get(0),
        )
        .unwrap();
    assert!(
        result.is_err() && stored == "Guards the crossing",
        "an older authoring refresh wrote a stale document: {result:?}, {stored:?}"
    );
    let mut queued = reopened
        .prepare("SELECT branch_id, content FROM planning_embedding_refresh WHERE entity_id = ?1")
        .unwrap();
    let queued = queued
        .query_map([&id], |r| {
            Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?))
        })
        .unwrap()
        .collect::<rusqlite::Result<std::collections::BTreeMap<_, _>>>()
        .unwrap();
    assert_eq!(
        queued,
        std::collections::BTreeMap::from([
            (child.clone(), target.content),
            (sibling, separate.content)
        ])
    );

    let current = character_search_document(&repo.get_character(&id).await.unwrap());
    repo.refresh_search_embedding_for_entity(&project, &child, &id, &current)
        .await
        .unwrap();
    assert_eq!(
        reopened
            .query_row(
                "SELECT excerpt FROM search_embedding WHERE branch_id = ?1 AND entity_id = ?2",
                (&child, &id),
                |row| row.get::<_, String>(0),
            )
            .unwrap(),
        "Guards the crossing"
    );
}

type IndexedBytes = (String, String, String, String, i64, Vec<u8>, Vec<u8>);

fn indexed_bytes(db: &rusqlite::Connection, branch: &str, id: &str) -> IndexedBytes {
    indexed_generation_bytes(
        db,
        branch,
        id,
        "token-hash-v1:64",
        "vec_embedding_gen_token_hash_v1_64",
    )
}

fn indexed_generation_bytes(
    db: &rusqlite::Connection,
    branch: &str,
    id: &str,
    generation: &str,
    vector_table: &str,
) -> IndexedBytes {
    db.query_row(
        &format!(
            "SELECT stored.id, stored.title, stored.excerpt, stored.content, stored.updated_at,
                    stored.embedding, mirror.embedding
             FROM search_embedding stored
             JOIN {vector_table} mirror ON mirror.se_id = stored.id
             WHERE stored.branch_id = ?1 AND stored.entity_id = ?2
               AND stored.generation_id = ?3"
        ),
        (branch, id, generation),
        |row| {
            Ok((
                row.get(0)?,
                row.get(1)?,
                row.get(2)?,
                row.get(3)?,
                row.get(4)?,
                row.get(5)?,
                row.get(6)?,
            ))
        },
    )
    .expect("read the document and paired vector")
}

fn seed_orphan_embedding(db: &rusqlite::Connection, branch: &str, entity: &str, id: &str) {
    assert_eq!(
        db.execute(
            "INSERT INTO search_embedding
           (id, project_id, branch_id, entity_table, entity_id, title, excerpt, content,
            generation_id, embedding_version, dimension, embedding, updated_at)
         SELECT ?1, project_id, branch_id, entity_table, entity_id, title, excerpt, content,
            'missing-generation:64', embedding_version, dimension, embedding, updated_at
         FROM search_embedding
         WHERE branch_id = ?2 AND entity_id = ?3 AND generation_id = 'token-hash-v1:64'",
            (id, branch, entity),
        )
        .unwrap(),
        1
    );
}

#[tokio::test]
async fn s1_round2_unregistered_embedding_generation_does_not_block_rewind() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "Before.").await;
    let entity = restore_fixture_character(&svc, &project).await;
    let other_branch = s1_review_feature_branch(&svc, &project, &branch).await;
    let repo = svc.repository();
    let document = character_search_document(&repo.get_character(&entity).await.unwrap());
    repo.refresh_search_embedding_for_entity(&project, &other_branch, &entity, &document)
        .await
        .unwrap();
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    let before = indexed_bytes(&db, &branch, &entity);
    let child_before = indexed_bytes(&db, &other_branch, &entity);
    seed_orphan_embedding(&db, &branch, &entity, "search_embedding:orphan-main");
    seed_orphan_embedding(&db, &other_branch, &entity, "search_embedding:orphan-child");
    db.execute(
        "UPDATE scene SET full_text = 'Later.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();

    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
    assert_eq!(repo.get_scene(&scene).await.unwrap().full_text, "Before.");
    let reopened = restore_fixture_db(&tmp);
    let mut ids = reopened.prepare(
        "SELECT id FROM search_embedding WHERE generation_id = 'missing-generation:64' ORDER BY id"
    ).unwrap();
    assert_eq!(
        ids.query_map([], |r| r.get::<_, String>(0))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap(),
        ["search_embedding:orphan-child"]
    );
    assert_eq!(indexed_bytes(&reopened, &branch, &entity), before);
    assert_eq!(
        indexed_bytes(&reopened, &other_branch, &entity),
        child_before
    );
    let inverse = svc
        .restore_save_point(rewind(&project, output.backup_save_point_id))
        .await
        .unwrap();
    assert_eq!(inverse.status, "restored");
    assert_eq!(repo.get_scene(&scene).await.unwrap().full_text, "Later.");
    assert_eq!(indexed_bytes(&reopened, &branch, &entity), before);
}

#[tokio::test]
async fn s1_round2_parent_prose_rewind_retains_an_independent_child_document() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, scene) = audit_project_and_scene(&svc, "Before.").await;
    let entity = restore_fixture_character(&svc, &project).await;
    let child = s1_review_feature_branch(&svc, &project, &branch).await;
    let repo = svc.repository();
    let independent = SearchDocument::from_entity(
        "character",
        "Child witness",
        "Independently published companion notes.",
        &[],
    );
    repo.upsert_search_embedding_document(&project, &child, &entity, &independent)
        .await
        .unwrap();
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    let before = indexed_bytes(&db, &child, &entity);
    db.execute(
        "UPDATE scene SET full_text = 'Later.' WHERE id = ?1",
        [&scene],
    )
    .unwrap();

    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
    assert_eq!(repo.get_scene(&scene).await.unwrap().full_text, "Before.");
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(indexed_bytes(&reopened, &child, &entity), before);
    svc.restore_save_point(rewind(&project, output.backup_save_point_id))
        .await
        .unwrap();
    assert_eq!(repo.get_scene(&scene).await.unwrap().full_text, "Later.");
    assert_eq!(indexed_bytes(&reopened, &child, &entity), before);
}

async fn restore_fixture_named_branch(
    svc: &SqliteSpindleService,
    project: &str,
    parent: &str,
    name: &str,
) -> String {
    svc.create_branch(spindle_core::models::CreateBranchInput {
        project_id: project.into(),
        parent_branch_id: Some(parent.into()),
        name: name.into(),
        branch_type: "feature".into(),
        description: None,
    })
    .await
    .unwrap()
    .branch_id
}

#[tokio::test]
async fn s1_round2_source_changes_and_removals_invalidate_only_inherited_documents() {
    use spindle_core::embeddings::*;
    let (tmp, svc) = fresh_service_local().await;
    let (project, main, _) = audit_project_and_scene(&svc, "Main branch.").await;
    let branch = restore_fixture_named_branch(&svc, &project, &main, "Rewind scope").await;
    let child = restore_fixture_named_branch(&svc, &project, &branch, "Inherits source").await;
    let independent =
        restore_fixture_named_branch(&svc, &project, &branch, "Independent notes").await;
    let sibling = restore_fixture_named_branch(&svc, &project, &main, "Unrelated branch").await;
    let repo = svc.repository();
    repo.switch_active_branch(&project, &branch).await.unwrap();
    let retained = restore_fixture_character(&svc, &project).await;
    let save = checkpoint(&svc, &project).await;
    let removed = restore_fixture_character_named(&svc, &project, "Temporary archivist").await;
    let db = restore_fixture_db(&tmp);
    edit_indexed_character(&svc, &db, &retained).await;
    let additional = repo
        .create_embedding_generation(EmbeddingGenerationSpecV1 {
            provider: EmbeddingProviderKindV1::TokenHash,
            model: "rewind-fixture".into(),
            dimension: 64,
            metric: EmbeddingMetricV1::Cosine,
            normalization: EmbeddingNormalizationV1::L2,
            version: "rewind-fixture-v1".into(),
        })
        .await
        .unwrap();
    let mut vector = vec![0.0; 64];
    vector[0] = 1.0;
    for id in [&retained, &removed] {
        let authored = character_search_document(&repo.get_character(id).await.unwrap());
        repo.refresh_search_embedding_for_entity(&project, &child, id, &authored)
            .await
            .unwrap();
        // The sibling's independent document intentionally matches the old
        // bytes. It inherited no source from the branch being rewound.
        repo.upsert_search_embedding_document(&project, &sibling, id, &authored)
            .await
            .unwrap();
        for owner in [&child, &sibling] {
            let original = repo
                .list_sourced_embeddings_for_generation(&project, LEGACY_TOKEN_HASH_GENERATION_ID)
                .await
                .unwrap()
                .into_iter()
                .find(|row| {
                    row.record.branch_id.as_ref() == Some(owner) && row.record.entity_id == *id
                })
                .unwrap();
            repo.copy_embedding_document_for_generation(&original, &additional, &vector)
                .await
                .unwrap();
        }
    }
    let custom = SearchDocument::from_entity(
        "character",
        "Private notes",
        "Independent editorial index.",
        &[],
    );
    repo.upsert_search_embedding_document(&project, &independent, &retained, &custom)
        .await
        .unwrap();
    let old_inherited = [
        indexed_bytes(&db, &child, &retained).0,
        indexed_bytes(&db, &child, &removed).0,
    ];
    let sibling_docs = [
        indexed_bytes(&db, &sibling, &retained),
        indexed_bytes(&db, &sibling, &removed),
    ];
    let custom_before = indexed_bytes(&db, &independent, &retained);
    let in_other_generation = |db: &rusqlite::Connection, branch, entity| {
        indexed_generation_bytes(
            db,
            branch,
            entity,
            &additional.generation_id,
            &additional.table_name,
        )
    };
    let inherited_additional = [
        in_other_generation(&db, &child, &retained).0,
        in_other_generation(&db, &child, &removed).0,
    ];
    let unrelated_additional = [
        in_other_generation(&db, &sibling, &retained),
        in_other_generation(&db, &sibling, &removed),
    ];
    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
    let reopened = restore_fixture_db(&tmp);
    for (ids, vector_table) in [
        (old_inherited, "vec_embedding_gen_token_hash_v1_64"),
        (inherited_additional, additional.table_name.as_str()),
    ] {
        for id in ids {
            let counts: (i64, i64) = reopened
                .query_row(
                    &format!(
                        "SELECT (SELECT COUNT(*) FROM search_embedding WHERE id = ?1),
                            (SELECT COUNT(*) FROM {vector_table} WHERE se_id = ?1)"
                    ),
                    [&id],
                    |r| Ok((r.get(0)?, r.get(1)?)),
                )
                .unwrap();
            assert_eq!(counts, (0, 0), "obsolete inherited document {id}");
        }
    }
    assert_eq!(
        in_other_generation(&reopened, &sibling, &retained),
        unrelated_additional[0]
    );
    assert_eq!(
        in_other_generation(&reopened, &sibling, &removed),
        unrelated_additional[1]
    );
    assert_eq!(
        repo.get_character(&retained).await.unwrap().summary,
        "Guards the crossing"
    );
    assert!(repo.get_character(&removed).await.is_err());
    assert_eq!(
        indexed_bytes(&reopened, &sibling, &retained),
        sibling_docs[0]
    );
    assert_eq!(
        indexed_bytes(&reopened, &sibling, &removed),
        sibling_docs[1]
    );
    assert_eq!(
        indexed_bytes(&reopened, &independent, &retained),
        custom_before
    );
    let inverse = svc
        .restore_save_point(rewind(&project, output.backup_save_point_id))
        .await
        .unwrap();
    assert_eq!(inverse.status, "restored");
    assert_eq!(
        repo.get_character(&retained).await.unwrap().summary,
        "New duties."
    );
    assert!(repo.get_character(&removed).await.is_ok());
    assert_eq!(
        indexed_bytes(&reopened, &sibling, &retained),
        sibling_docs[0]
    );
    assert_eq!(
        indexed_bytes(&reopened, &independent, &retained),
        custom_before
    );
    assert_eq!(
        in_other_generation(&reopened, &sibling, &retained),
        unrelated_additional[0]
    );
    assert_eq!(
        in_other_generation(&reopened, &sibling, &removed),
        unrelated_additional[1]
    );
}

#[tokio::test]
async fn s1_round3_older_inherited_vectors_follow_a_changed_source() {
    use spindle_core::embeddings::*;
    let (tmp, svc) = fresh_service_local().await;
    let (project, parent, _) = audit_project_and_scene(&svc, "First.").await;
    let child = s1_review_feature_branch(&svc, &project, &parent).await;
    let independent =
        restore_fixture_named_branch(&svc, &project, &parent, "Independent exact copy").await;
    let entity = restore_fixture_character(&svc, &project).await;
    let repo = svc.repository();
    let db = restore_fixture_db(&tmp);
    let inherited = character_search_document(&repo.get_character(&entity).await.unwrap());
    repo.refresh_search_embedding_for_entity(&project, &child, &entity, &inherited)
        .await
        .unwrap();
    repo.queue_planning_embedding(&project, &child, &entity, &inherited)
        .await
        .unwrap();
    assert_eq!(db.query_row(
        "SELECT source_kind, source_branch_id FROM planning_embedding_refresh WHERE branch_id = ?1 AND entity_id = ?2",
        (&child, &entity), |r| Ok((r.get::<_, String>(0)?, r.get::<_, String>(1)?)),
    ).unwrap(), ("authored".into(), parent.clone()));
    let before = indexed_bytes(&db, &child, &entity);
    assert_eq!(before.2, "Guards the crossing");
    assert_eq!(before.5, before.6);

    edit_indexed_character(&svc, &db, &entity).await;
    let save = checkpoint(&svc, &project).await;
    db.execute(
        "UPDATE character SET summary = 'Latest duties.' WHERE id = ?1",
        [&entity],
    )
    .unwrap();
    let live = character_search_document(&repo.get_character(&entity).await.unwrap());
    repo.refresh_search_embedding_for_entity(&project, &parent, &entity, &live)
        .await
        .unwrap();
    assert_eq!(indexed_bytes(&db, &parent, &entity).2, "Latest duties.");
    assert_eq!(indexed_bytes(&db, &child, &entity), before);

    repo.upsert_search_embedding_document(&project, &independent, &entity, &live)
        .await
        .unwrap();
    let raw = indexed_bytes(&db, &independent, &entity);
    assert_eq!(raw.3, indexed_bytes(&db, &parent, &entity).3);
    let generation = repo
        .create_embedding_generation(EmbeddingGenerationSpecV1 {
            provider: EmbeddingProviderKindV1::TokenHash,
            model: "lagged-source-fixture".into(),
            dimension: 64,
            metric: EmbeddingMetricV1::Cosine,
            normalization: EmbeddingNormalizationV1::L2,
            version: "lagged-source-v1".into(),
        })
        .await
        .unwrap();
    let source = repo
        .list_sourced_embeddings_for_generation(&project, LEGACY_TOKEN_HASH_GENERATION_ID)
        .await
        .unwrap()
        .into_iter()
        .find(|row| row.record.branch_id.as_ref() == Some(&child) && row.record.entity_id == entity)
        .unwrap();
    let raw_source = repo
        .list_sourced_embeddings_for_generation(&project, LEGACY_TOKEN_HASH_GENERATION_ID)
        .await
        .unwrap()
        .into_iter()
        .find(|row| {
            row.record.branch_id.as_ref() == Some(&independent) && row.record.entity_id == entity
        })
        .unwrap();
    for publication in [&source, &raw_source] {
        repo.copy_embedding_document_for_generation(
            publication,
            &generation,
            &publication.record.embedding,
        )
        .await
        .unwrap();
    }
    let copied = indexed_generation_bytes(
        &db,
        &child,
        &entity,
        &generation.generation_id,
        &generation.table_name,
    );
    let raw_copy = indexed_generation_bytes(
        &db,
        &independent,
        &entity,
        &generation.generation_id,
        &generation.table_name,
    );
    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        repo.get_character(&entity).await.unwrap().summary,
        "New duties."
    );
    assert_eq!(indexed_bytes(&reopened, &parent, &entity).2, "New duties.");
    let obsolete: (i64, i64) = reopened
        .query_row(
            "SELECT (SELECT COUNT(*) FROM search_embedding WHERE id = ?1),
             (SELECT COUNT(*) FROM vec_embedding_gen_token_hash_v1_64 WHERE se_id = ?1)",
            [&before.0],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(
        obsolete,
        (0, 0),
        "authored publication still serves a superseded inherited source"
    );
    assert_eq!(reopened.query_row(
        "SELECT COUNT(*) FROM planning_embedding_refresh WHERE branch_id = ?1 AND entity_id = ?2",
        (&child, &entity), |r| r.get::<_, i64>(0),
    ).unwrap(), 0);
    assert_eq!(indexed_bytes(&reopened, &independent, &entity), raw);
    assert_eq!(
        reopened
            .query_row(
                &format!(
                    "SELECT (SELECT COUNT(*) FROM search_embedding WHERE id = ?1),
                  (SELECT COUNT(*) FROM {} WHERE se_id = ?1)",
                    generation.table_name
                ),
                [&copied.0],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, i64>(1)?)),
            )
            .unwrap(),
        (0, 0)
    );
    assert_eq!(
        indexed_generation_bytes(
            &reopened,
            &independent,
            &entity,
            &generation.generation_id,
            &generation.table_name
        ),
        raw_copy
    );
    let copy_error = repo
        .copy_embedding_document_for_generation(&source, &generation, &source.record.embedding)
        .await
        .unwrap_err();
    assert!(format!("{copy_error:#}").contains(EMBEDDING_WRITE_CONFLICT));
    let inverse = svc
        .restore_save_point(rewind(&project, output.backup_save_point_id))
        .await
        .unwrap();
    assert_eq!(inverse.status, "restored");
    assert_eq!(
        repo.get_character(&entity).await.unwrap().summary,
        "Latest duties."
    );
    assert_eq!(indexed_bytes(&reopened, &independent, &entity), raw);
}

#[tokio::test]
async fn s1_round3_removed_character_never_serves_from_child() {
    use spindle_core::models::{SearchBibleInput, SearchBibleMode, UpdateCharacterInput};
    let (tmp, svc) = fresh_service_local().await;
    let (project, parent, _) = audit_project_and_scene(&svc, "First.").await;
    let child = s1_review_feature_branch(&svc, &project, &parent).await;
    let save = checkpoint(&svc, &project).await;
    let entity = restore_fixture_character(&svc, &project).await;
    let repo = svc.repository();
    let db = restore_fixture_db(&tmp);
    let inherited = character_search_document(&repo.get_character(&entity).await.unwrap());
    repo.refresh_search_embedding_for_entity(&project, &child, &entity, &inherited)
        .await
        .unwrap();
    let before = indexed_bytes(&db, &child, &entity);
    svc.update_character(UpdateCharacterInput {
        character_id: entity.clone(),
        name: Some("Later Keeper".into()),
        summary: None,
        role: None,
        realm: None,
        appearance: None,
        aliases: None,
        allow_rename: Some(true),
    })
    .await
    .unwrap();
    assert_eq!(indexed_bytes(&db, &parent, &entity).1, "Later Keeper");
    assert_eq!(indexed_bytes(&db, &child, &entity), before);

    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
    assert!(repo.get_character(&entity).await.is_err());
    repo.switch_active_branch(&project, &child).await.unwrap();
    let results = svc
        .search_bible(SearchBibleInput {
            project_id: project,
            query: "Keeper Guards the crossing".into(),
            limit: Some(10),
            mode: Some(SearchBibleMode::Semantic),
            field: None,
            subject_table: None,
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(
        results
            .results
            .iter()
            .all(|result| result.entity_id != entity),
        "semantic search returned the deleted inherited character: {:?}",
        results.results
    );
}

#[tokio::test]
async fn s1_round3_legacy_provenance_migration_preserves_stored_documents() {
    use crate::sqlite::records::SearchDocumentSource;
    use crate::sqlite::{Repository, SqlitePool};
    let (tmp, _warm) = fresh_service_local().await;
    let path = tmp.path().join("legacy-search.db");
    let project = "project:legacy-search";
    let branch = "bible_branch:legacy-search";
    let mut vector = vec![0_u8; 64 * 4];
    vector[..4].copy_from_slice(&1.0_f32.to_le_bytes());
    {
        let mut conn = rusqlite::Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(61))
            .run(&mut conn)
            .unwrap();
        conn.execute(
            "INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at)
             VALUES (?1, 'Legacy search', 'novel', 'fantasy', '{}', 1, 1)", [project],
        ).unwrap();
        conn.execute(
            "INSERT INTO bible_branch (id, project_id, name, status, created_at)
             VALUES (?1, ?2, 'main', 'active', 1)",
            (branch, project),
        )
        .unwrap();
        conn.execute(
            "INSERT INTO search_embedding (id, project_id, branch_id, entity_table, entity_id, title,
             excerpt, content, generation_id, embedding_version, dimension, embedding, updated_at)
             VALUES ('search_embedding:legacy', ?1, ?2, 'character', 'character:archived', 'Legacy entry',
             'Original excerpt', 'Original content', 'token-hash-v1:64', 'token-hash-v1', 64, ?3, 1)",
            (project, branch, &vector),
        ).unwrap();
        conn.execute(
            "INSERT INTO vec_embedding_gen_token_hash_v1_64 (se_id, embedding)
             VALUES ('search_embedding:legacy', ?1)",
            [&vector],
        )
        .unwrap();
        conn.execute(
            "INSERT INTO planning_embedding_refresh
             (project_id, branch_id, entity_id, entity_table, title, excerpt, content)
             VALUES (?1, ?2, 'character:archived', 'character', 'Queued', 'Pending', 'Old payload')",
            (project, branch),
        ).unwrap();
    }
    let pool = SqlitePool::open(&path).await.unwrap();
    let repo = Repository::with_model_router(
        pool,
        tmp.path().join("legacy-data"),
        crate::ai::ModelRouter::local_only(),
    );
    let rows = repo
        .list_search_embeddings_by_project_and_branch(project, branch)
        .await
        .unwrap();
    assert_eq!(rows.len(), 1);
    let stored = repo
        .list_sourced_embeddings_for_generation(project, "token-hash-v1:64")
        .await
        .unwrap();
    assert_eq!(stored[0].source, SearchDocumentSource::Legacy);
    assert_eq!(rows[0].excerpt, "Original excerpt");
    assert!(
        serde_json::to_value(&rows[0])
            .unwrap()
            .get("source")
            .is_none()
    );
    let reopened = rusqlite::Connection::open(&path).unwrap();
    assert_eq!(
        indexed_bytes(&reopened, branch, "character:archived").5,
        vector
    );
    let queued: (String, String, Option<String>) = reopened
        .query_row(
            "SELECT content, source_kind, source_branch_id FROM planning_embedding_refresh",
            [],
            |r| Ok((r.get(0)?, r.get(1)?, r.get(2)?)),
        )
        .unwrap();
    assert_eq!(queued, ("Old payload".into(), "legacy".into(), None));
}

#[tokio::test]
async fn upgraded_workspace_rewind_retires_legacy_inherited_results() {
    use crate::sqlite::SqlitePool;
    use spindle_core::embeddings::*;
    use spindle_core::models::{SearchBibleInput, SearchBibleMode};

    // Opening the warm fixture registers sqlite-vec before running the historical migrations.
    let (tmp, _warm) = fresh_service_local().await;
    let path = tmp.path().join("rewind-v61.db");
    let data = tmp.path().join("rewind-v61-data");
    let project = "project:upgrade-rewind";
    let parent = "bible_branch:parent";
    let child = "bible_branch:child";
    let separate = "bible_branch:independent";
    let raw_child = "bible_branch:raw-child";
    let lagged_child = "bible_branch:lagged-child";
    let entity = "character:keeper";
    let archived = "character:archived";
    let save = "save_point:before-keeper";
    let indexed = "search_embedding:inherited";
    let content = "Keeper\n\nGuards the crossing";
    let lagged_content = "Ferryman\n\nTends the wharf\n\nAlso known as: Finn, Ferrier";
    let vector = crate::ai::embed_text(content);
    let blob: Vec<u8> = vector
        .iter()
        .flat_map(|value| (*value as f32).to_le_bytes())
        .collect();
    let file = "before-keeper.json";
    let bytes = serde_json::to_vec(&serde_json::json!({
        "format": "spindle-save-point-v1",
        "project_id": project,
        "save_point_id": save,
        "tables": {
            "save_point": [{"id": save, "branch_id": parent}],
            "character": []
        }
    }))
    .unwrap();
    std::fs::create_dir(&data).unwrap();
    std::fs::write(data.join(file), &bytes).unwrap();
    {
        let mut db = rusqlite::Connection::open(&path).unwrap();
        crate::sqlite::migrations::runner()
            .set_target(refinery::Target::Version(61))
            .run(&mut db)
            .unwrap();
        db.execute(
            "INSERT INTO project
             (id, name, project_type, genre, reader_contract, active_branch_id, created_at, updated_at)
             VALUES (?1, 'Upgrade rewind', 'novel', 'fantasy', ?3, ?2, 1, 1)",
            (project, parent, r#"{"promise":"Continuity","style_notes":[],"boundaries":[]}"#),
        )
        .unwrap();
        db.execute(
            "INSERT INTO bible_branch (id, project_id, parent_branch_id, name, status, created_at)
             VALUES (?1, ?4, NULL, 'main', 'active', 1),
                    (?2, ?4, ?1, 'Child', 'active', 1),
                    (?3, ?4, ?1, 'Independent', 'active', 1),
                    (?5, ?4, ?1, 'Raw child', 'active', 1),
                    (?6, ?4, ?1, 'Lagged child', 'active', 1)",
            (parent, child, separate, project, raw_child, lagged_child),
        )
        .unwrap();
        db.execute(
            "INSERT INTO save_point (id, project_id, branch_id, name, snapshot_file_path,
                snapshot_format, snapshot_record_count, snapshot_created_at, snapshot_sha256, created_at)
             VALUES (?1, ?2, ?3, 'Before Keeper', ?4, 'spindle-save-point-v1', 0, 1, ?5, 1)",
            (save, project, parent, file, crate::sqlite::import::sha256_hex(&bytes)),
        )
        .unwrap();
        db.execute(
            "INSERT INTO character (id, project_id, branch_id, name, normalized_name, summary, role,
                created_at, updated_at)
             VALUES (?1, ?2, ?3, 'Keeper', 'keeper', 'Guards the crossing', 'lead', 2, 2)",
            (entity, project, parent),
        )
        .unwrap();
        for (row_id, branch, entity_id, title, excerpt, content) in [
            (
                indexed,
                child,
                entity,
                "Keeper",
                "Guards the crossing",
                content,
            ),
            (
                "search_embedding:raw",
                child,
                archived,
                "Archive",
                "Raw excerpt",
                "Raw content",
            ),
            (
                "search_embedding:legacy-raw-child",
                raw_child,
                entity,
                "Branch memo",
                "Raw note",
                "A free-form memo unrelated to the canonical fields",
            ),
            (
                "search_embedding:legacy-lagged",
                lagged_child,
                entity,
                "Ferryman",
                "Tends the wharf",
                lagged_content,
            ),
        ] {
            db.execute(
                "INSERT INTO search_embedding (id, project_id, branch_id, entity_table, entity_id, title,
                  excerpt, content, generation_id, embedding_version, dimension, embedding, updated_at)
                 VALUES (?1, ?2, ?3, 'character', ?4, ?5, ?6, ?7, 'token-hash-v1:64',
                         'token-hash-v1', 64, ?8, 2)",
                (row_id, project, branch, entity_id, title, excerpt, content, &blob),
            )
            .unwrap();
            db.execute(
                "INSERT INTO vec_embedding_gen_token_hash_v1_64 (se_id, embedding) VALUES (?1, ?2)",
                (row_id, &blob),
            )
            .unwrap();
        }
    }

    let pool = SqlitePool::open(&path).await.unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        pool,
        data.clone(),
        crate::ai::ModelRouter::local_only(),
    ));
    let repo = svc.repository();
    let inherited = character_search_document(&repo.get_character(entity).await.unwrap());
    assert_eq!(inherited.content, content);
    repo.upsert_search_embedding_document(project, separate, entity, &inherited)
        .await
        .unwrap();
    let db = rusqlite::Connection::open(&path).unwrap();
    let inherited_before = indexed_bytes(&db, child, entity);
    let ambiguous_before = indexed_bytes(&db, child, archived);
    let independent_before = indexed_bytes(&db, separate, entity);
    let raw_child_before = indexed_bytes(&db, raw_child, entity);
    let lagged_before = indexed_bytes(&db, lagged_child, entity);
    assert_eq!(inherited_before.5, blob);
    assert_eq!(inherited_before.5, inherited_before.6);

    let search = SearchBibleInput {
        project_id: project.into(),
        query: "Keeper Guards the crossing".into(),
        limit: Some(10),
        mode: Some(SearchBibleMode::Semantic),
        field: None,
        subject_table: None,
        format: None,
        budget_tokens: None,
    };
    repo.switch_active_branch(project, child).await.unwrap();
    assert!(
        svc.search_bible(search.clone())
            .await
            .unwrap()
            .results
            .iter()
            .any(|result| result.entity_id == entity)
    );
    repo.switch_active_branch(project, raw_child).await.unwrap();
    assert!(
        svc.search_bible(search.clone())
            .await
            .unwrap()
            .results
            .iter()
            .any(|result| result.entity_id == entity && result.title == "Branch memo")
    );
    repo.switch_active_branch(project, lagged_child)
        .await
        .unwrap();
    assert!(
        svc.search_bible(search.clone())
            .await
            .unwrap()
            .results
            .iter()
            .any(|result| result.entity_id == entity && result.title == "Ferryman")
    );
    repo.switch_active_branch(project, parent).await.unwrap();
    let output = svc
        .restore_save_point(rewind(project, save.into()))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
    drop(svc);

    let reopened = SqlitePool::open(&path).await.unwrap();
    let svc = SqliteSpindleService::new(Repository::with_model_router(
        reopened,
        data,
        crate::ai::ModelRouter::local_only(),
    ));
    let repo = svc.repository();
    assert!(repo.get_character(entity).await.is_err());
    repo.switch_active_branch(project, child).await.unwrap();
    let results = svc.search_bible(search.clone()).await.unwrap().results;
    assert!(
        results.iter().all(|result| result.entity_id != entity),
        "first rewind after upgrade serves the deleted inherited character: {results:?}"
    );
    assert!(results.iter().any(|result| result.entity_id == archived));
    let mut retired = repo
        .list_retired_legacy_search_embeddings(project, child)
        .await
        .unwrap();
    assert_eq!(retired.len(), 1);
    let raw = retired.pop().unwrap();
    assert_eq!(raw.id, indexed);
    assert_eq!(raw.title, inherited_before.1);
    assert_eq!(raw.excerpt, inherited_before.2);
    assert_eq!(raw.updated_at.timestamp_micros(), inherited_before.4);
    assert!(
        repo.list_search_embeddings_by_project_and_branch(project, child)
            .await
            .unwrap()
            .iter()
            .all(|row| row.entity_id != entity)
    );
    assert_eq!(
        db.query_row(
            "SELECT COUNT(*) FROM vec_embedding_gen_token_hash_v1_64 WHERE se_id = ?1",
            [indexed],
            |row| row.get::<_, i64>(0),
        )
        .unwrap(),
        0
    );
    assert_eq!(raw.content, content);
    assert_eq!(
        raw.embedding,
        inherited_before
            .5
            .as_chunks::<4>()
            .0
            .iter()
            .map(|bytes| f64::from(f32::from_le_bytes(*bytes)))
            .collect::<Vec<_>>()
    );
    assert_eq!(indexed_bytes(&db, child, archived), ambiguous_before);
    assert_eq!(indexed_bytes(&db, separate, entity), independent_before);
    repo.switch_active_branch(project, raw_child).await.unwrap();
    let results = svc.search_bible(search.clone()).await.unwrap().results;
    assert!(
        results
            .iter()
            .any(|result| result.entity_id == entity && result.title == "Branch memo"),
        "rewind hid an independent legacy publication: {results:?}"
    );
    assert_eq!(indexed_bytes(&db, raw_child, entity), raw_child_before);
    assert!(
        repo.list_retired_legacy_search_embeddings(project, raw_child)
            .await
            .unwrap()
            .is_empty()
    );
    repo.switch_active_branch(project, lagged_child)
        .await
        .unwrap();
    assert!(
        svc.search_bible(search.clone())
            .await
            .unwrap()
            .results
            .iter()
            .all(|result| result.entity_id != entity)
    );
    let lagged = repo
        .list_retired_legacy_search_embeddings(project, lagged_child)
        .await
        .unwrap();
    assert_eq!(lagged.len(), 1);
    assert_eq!(lagged[0].id, lagged_before.0);
    assert_eq!(lagged[0].content, lagged_content);
    let lagged_blobs: (Vec<u8>, i64) = db
        .query_row(
            "SELECT embedding, (SELECT count(*) FROM vec_embedding_gen_token_hash_v1_64
                                WHERE se_id = archival.id)
             FROM retired_legacy_search_embedding archival WHERE id = ?1",
            [&lagged[0].id],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )
        .unwrap();
    assert_eq!(lagged_blobs, (lagged_before.5, 0));

    repo.switch_active_branch(project, parent).await.unwrap();
    let repeated = svc
        .restore_save_point(rewind(project, save.into()))
        .await
        .unwrap();
    assert_eq!(repeated.status, "restored");
    assert_eq!(
        repo.list_retired_legacy_search_embeddings(project, child)
            .await
            .unwrap()
            .len(),
        1
    );
    repo.switch_active_branch(project, child).await.unwrap();
    let generation = svc
        .rebuild_embedding_generation(RebuildEmbeddingGenerationInputV1 {
            project_id: project.into(),
            spec: EmbeddingGenerationSpecV1 {
                provider: EmbeddingProviderKindV1::TokenHash,
                model: "post-upgrade-rewind-fixture".into(),
                dimension: 64,
                metric: EmbeddingMetricV1::Cosine,
                normalization: EmbeddingNormalizationV1::L2,
                version: "post-upgrade-rewind-v1".into(),
            },
            quality_probe: None,
            rollback_window_seconds: 60,
        })
        .await
        .unwrap();
    assert!(generation.activated);
    assert_eq!(generation.expected_records, 3);
    let results = svc.search_bible(search.clone()).await.unwrap().results;
    assert!(results.iter().all(|result| result.entity_id != entity));
    assert!(results.iter().any(|result| result.entity_id == archived));
    repo.switch_active_branch(project, separate).await.unwrap();
    assert!(
        svc.search_bible(search.clone())
            .await
            .unwrap()
            .results
            .iter()
            .any(|result| result.entity_id == entity)
    );
    repo.switch_active_branch(project, raw_child).await.unwrap();
    assert!(
        svc.search_bible(search.clone())
            .await
            .unwrap()
            .results
            .iter()
            .any(|result| result.entity_id == entity && result.title == "Branch memo")
    );

    repo.switch_active_branch(project, parent).await.unwrap();
    let inverse = svc
        .restore_save_point(rewind(project, output.backup_save_point_id))
        .await
        .unwrap();
    assert_eq!(inverse.status, "restored");
    assert_eq!(indexed_bytes(&db, raw_child, entity), raw_child_before);
    let current = character_search_document(&repo.get_character(entity).await.unwrap());
    assert_eq!(current.content, content);
    repo.refresh_search_embedding_for_entity(project, child, entity, &current)
        .await
        .unwrap();
    repo.switch_active_branch(project, child).await.unwrap();
    let result_count = svc
        .search_bible(search)
        .await
        .unwrap()
        .results
        .iter()
        .filter(|result| result.entity_id == entity)
        .count();
    assert_eq!(result_count, 1);
    let retired = repo
        .list_retired_legacy_search_embeddings(project, child)
        .await
        .unwrap();
    assert_eq!(retired.len(), 1);
    assert_eq!(retired[0].id, raw.id);
    assert_eq!(retired[0].embedding, raw.embedding);
}

#[tokio::test]
async fn rewind_preserves_independent_legacy_publication_on_the_selected_branch() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "First.").await;
    let id = restore_fixture_character(&svc, &project).await;
    let save = checkpoint(&svc, &project).await;
    let db = restore_fixture_db(&tmp);
    edit_indexed_character(&svc, &db, &id).await;
    let raw = SearchDocument {
        entity_table: "character".into(),
        title: "Branch memo".into(),
        excerpt: "Raw note".into(),
        content: "Branch memo\n\nRaw note\n\nEditorial comment.".into(),
    };
    let repo = svc.repository();
    repo.upsert_search_embedding_document(&project, &branch, &id, &raw)
        .await
        .unwrap();
    db.execute(
        "UPDATE search_embedding SET source_kind = 'legacy'
         WHERE branch_id = ?1 AND entity_id = ?2",
        (&branch, &id),
    )
    .unwrap();
    let before = indexed_bytes(&db, &branch, &id);

    let output = svc
        .restore_save_point(rewind(&project, save))
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
    assert_eq!(
        repo.get_character(&id).await.unwrap().summary,
        "Guards the crossing"
    );
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        indexed_bytes(&reopened, &branch, &id),
        before,
        "rewind replaced the selected branch's independent legacy publication"
    );
    assert!(
        repo.list_retired_legacy_search_embeddings(&project, &branch)
            .await
            .unwrap()
            .is_empty()
    );
}

#[tokio::test]
async fn rewind_refresh_preserves_legacy_raw_slot_after_generation_rollback() {
    use spindle_core::embeddings::*;

    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "First.").await;
    let id = restore_fixture_character(&svc, &project).await;
    let repo = svc.repository();
    let desired = repo
        .capture_branch_pre_image(&project, Some(&branch), None)
        .await
        .unwrap()
        .snapshot;
    let db = restore_fixture_db(&tmp);
    let memo = SearchDocument {
        entity_table: "character".into(),
        title: "Branch memo".into(),
        excerpt: "Raw note".into(),
        content: "Editorial history of the crossing.".into(),
    };
    repo.upsert_search_embedding_document(&project, &branch, &id, &memo)
        .await
        .unwrap();
    db.execute(
        "UPDATE search_embedding SET source_kind = 'legacy'
         WHERE branch_id = ?1 AND entity_id = ?2",
        (&branch, &id),
    )
    .unwrap();
    let raw_before = indexed_bytes(&db, &branch, &id);
    let generation = svc
        .rebuild_embedding_generation(RebuildEmbeddingGenerationInputV1 {
            project_id: project.clone(),
            spec: EmbeddingGenerationSpecV1 {
                provider: EmbeddingProviderKindV1::TokenHash,
                model: "rewind-generation-rollback-fixture".into(),
                dimension: 64,
                metric: EmbeddingMetricV1::Cosine,
                normalization: EmbeddingNormalizationV1::L2,
                version: "rewind-generation-rollback-v1".into(),
            },
            quality_probe: None,
            rollback_window_seconds: 60,
        })
        .await
        .unwrap();
    assert!(generation.activated);
    edit_indexed_character(&svc, &db, &id).await;
    let current = repo
        .capture_branch_pre_image(&project, Some(&branch), Some(&desired))
        .await
        .unwrap();
    let delayed = repo
        .apply_branch_restore(&current, &desired, None)
        .await
        .unwrap();
    assert_eq!(delayed.len(), 1);
    assert_eq!(indexed_bytes(&db, &branch, &id), raw_before);

    let rolled_back = repo.rollback_embedding_generation(&project).await.unwrap();
    assert_eq!(rolled_back.active_generation_id, "token-hash-v1:64");
    repo.refresh_rewound_search(&project, &branch, delayed)
        .await
        .unwrap();
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(
        indexed_bytes(&reopened, &branch, &id),
        raw_before,
        "delayed rewind refresh replaced the raw document in the reactivated generation"
    );
}

#[tokio::test]
async fn s1_round3_delayed_rewind_refresh_preserves_new_independent_publication() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, branch, _) = audit_project_and_scene(&svc, "First.").await;
    let id = restore_fixture_character(&svc, &project).await;
    let repo = svc.repository();
    let desired = repo
        .capture_branch_pre_image(&project, Some(&branch), None)
        .await
        .unwrap()
        .snapshot;
    let db = restore_fixture_db(&tmp);
    edit_indexed_character(&svc, &db, &id).await;
    let current = repo
        .capture_branch_pre_image(&project, Some(&branch), Some(&desired))
        .await
        .unwrap();
    let delayed = repo
        .apply_branch_restore(&current, &desired, None)
        .await
        .unwrap();
    assert_eq!(delayed.len(), 1);

    let raw = SearchDocument::from_entity(
        "character",
        "Independent notes",
        "New editorial publication.",
        &[],
    );
    repo.upsert_search_embedding_document(&project, &branch, &id, &raw)
        .await
        .unwrap();
    let independent = indexed_bytes(&db, &branch, &id);
    repo.refresh_rewound_search(&project, &branch, delayed)
        .await
        .unwrap();
    let reopened = restore_fixture_db(&tmp);
    assert_eq!(indexed_bytes(&reopened, &branch, &id), independent);
}

#[tokio::test]
async fn queued_inherited_refresh_tracks_a_later_author_edit_and_its_owner() {
    let (tmp, svc) = fresh_service_local().await;
    let (project, parent, _) = audit_project_and_scene(&svc, "First.").await;
    let child = s1_review_feature_branch(&svc, &project, &parent).await;
    let entity = restore_fixture_character(&svc, &project).await;
    let repo = svc.repository();
    let db = restore_fixture_db(&tmp);
    let inherited = character_search_document(&repo.get_character(&entity).await.unwrap());
    repo.queue_planning_embedding(&project, &child, &entity, &inherited)
        .await
        .unwrap();
    db.execute(
        "UPDATE character SET summary = 'An author edit during publication.' WHERE id = ?1 AND branch_id = ?2",
        (&entity, &parent),
    ).unwrap();
    assert_eq!(repo.flush_planning_embeddings(&project).await.unwrap(), 0);
    let (summary, kind, owner): (String, String, String) = db
        .query_row(
            "SELECT excerpt, source_kind, source_branch_id FROM search_embedding
         WHERE branch_id = ?1 AND entity_id = ?2",
            (&child, &entity),
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .unwrap();
    assert_eq!(summary, "An author edit during publication.");
    assert_eq!(kind, "authored");
    assert_eq!(owner, parent);
    let bytes = indexed_bytes(&db, &child, &entity);
    assert_eq!(bytes.5, bytes.6);
}
