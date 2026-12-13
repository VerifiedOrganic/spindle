use super::*;

fn input(project: &str, chapter: i32) -> ReadEpisodeInput {
    ReadEpisodeInput {
        project_id: project.to_owned(),
        branch_id: None,
        book_number: 1,
        chapter_number: chapter,
        force: false,
    }
}

// Only the reader answer is simulated. Its entire source and its identity
// come from the ordinary read, including the cumulative hash of prior prose.
async fn record_question(
    svc: &SqliteSpindleService,
    project: &str,
    chapter: i32,
    question: &str,
) -> String {
    let read = svc.read_episode(input(project, chapter)).await.unwrap();
    assert!(!read.memory.cached);
    let id = read.memory.stored_memory_id.unwrap();
    let question = question.to_owned();
    svc.repository().pool().write(move |conn| {
        let changed = conn.execute(
            "UPDATE reader_memory SET payload=json_set(payload,'$.open_questions',json_array(?1)) WHERE id=?2",
            rusqlite::params![question,id],
        )?;
        assert_eq!(changed,1);
        Ok(id)
    }).await.unwrap()
}

async fn questions(
    svc: &SqliteSpindleService,
    project: &str,
    branch: &str,
    book: i32,
    chapter: i32,
) -> Vec<String> {
    svc.reader_question_threads(project, branch, book, chapter, Some("general"))
        .await
        .unwrap()
        .into_iter()
        .map(|q| q.statement)
        .collect()
}

const FIRST: &str = "Where did the river go?";
const SECOND: &str = "Who made the map?";
const THIRD: &str = "Where is the crossing?";
const TEXT: &str = "Mara read the names marked on the chart. She wondered who had copied them, and why the river stopped at the edge of the village.";

#[tokio::test]
async fn drafting_questions_use_the_latest_valid_strictly_earlier_read_without_inference() {
    let (_tmp, svc, project) = service().await;
    let main = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    for (chapter, question) in [(1, FIRST), (2, SECOND), (3, THIRD)] {
        if chapter > 1 {
            svc.create_chapter(CreateChapterInput {
                project_id: project.clone(),
                book_number: Some(1),
                book_id: None,
                chapter_number: Some(chapter),
                title: None,
            })
            .await
            .unwrap();
        }
        draft(&svc, &project, chapter, 1, TEXT).await;
        record_question(&svc, &project, chapter, question).await;
    }
    let sibling = svc
        .create_branch(CreateBranchInput {
            project_id: project.clone(),
            name: "Alternate reader".into(),
            branch_type: "draft".into(),
            description: None,
            parent_branch_id: Some(main.clone()),
        })
        .await
        .unwrap();
    let calls = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    assert!(
        questions(&svc, &project, &sibling.branch_id, 1, 4)
            .await
            .is_empty()
    );
    assert!(questions(&svc, &project, &main, 1, 1).await.is_empty());
    assert_eq!(questions(&svc, &project, &main, 1, 2).await, [FIRST]);
    assert_eq!(questions(&svc, &project, &main, 1, 3).await, [SECOND]);
    assert_eq!(questions(&svc, &project, &main, 2, 1).await, [THIRD]);
    assert!(
        svc.read_episode(input(&project, 3))
            .await
            .unwrap()
            .memory
            .cached
    );
    assert!(calls.lock().unwrap().is_empty());

    // Chapter three itself is unchanged, but its reader saw the old map.
    draft(&svc,&project,2,1,"The river ran all the way to the sea. Mara wrote her own name on the map and carried it into town.").await;
    let before = calls.lock().unwrap().len();
    assert_eq!(questions(&svc, &project, &main, 1, 4).await, [FIRST]);
    assert_eq!(questions(&svc, &project, &main, 2, 1).await, [FIRST]);
    assert_eq!(calls.lock().unwrap().len(), before);
    record_question(&svc, &project, 2, "Who lives in town?").await;
    assert_eq!(
        questions(&svc, &project, &main, 1, 4).await,
        ["Who lives in town?"]
    );
    let after = calls.lock().unwrap().len();
    assert!(
        svc.read_episode(input(&project, 2))
            .await
            .unwrap()
            .memory
            .cached
    );
    assert_eq!(calls.lock().unwrap().len(), after);

    svc.update_entity(UpdateEntityInput {
        entity_type: "project".into(),
        entity_id: project.clone(),
        changes: serde_json::json!({"promise":"A comedy of navigation errors"}),
        allow_rename: None,
    })
    .await
    .unwrap();
    assert!(questions(&svc, &project, &main, 1, 4).await.is_empty());
}

#[tokio::test]
async fn drafting_questions_and_episode_cache_agree_on_mismatched_record_identity() {
    let (_tmp, svc, project) = service().await;
    let main = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    draft(&svc, &project, 1, 1, TEXT).await;
    let id = record_question(&svc, &project, 1, FIRST).await;
    assert_eq!(questions(&svc, &project, &main, 1, 2).await, [FIRST]);
    svc.repository().pool().write(move |conn| {
        conn.execute("UPDATE reader_memory SET payload=json_set(payload,'$.branch_id','another') WHERE id=?1", [id])?;
        Ok(())
    }).await.unwrap();
    assert!(questions(&svc, &project, &main, 1, 2).await.is_empty());
    let refreshed = svc.read_episode(input(&project, 1)).await.unwrap();
    assert!(!refreshed.memory.cached);
    assert_eq!(refreshed.memory.stale_records_ignored, 1);
}

#[tokio::test]
async fn incomplete_reader_payload_does_not_block_drafting_or_hide_earlier_memory() {
    let (_tmp, svc, project) = service().await;
    let main = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    draft(&svc, &project, 1, 1, TEXT).await;
    record_question(&svc, &project, 1, FIRST).await;
    svc.create_chapter(CreateChapterInput {
        project_id: project.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();
    draft(&svc, &project, 2, 1, TEXT).await;
    let id = record_question(&svc, &project, 2, SECOND).await;
    assert_eq!(questions(&svc, &project, &main, 1, 3).await, [SECOND]);
    svc.repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "UPDATE reader_memory SET payload=json_remove(payload,'$.source_hash') WHERE id=?1",
                [id],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    assert_eq!(questions(&svc, &project, &main, 1, 3).await, [FIRST]);
    let refreshed = svc.read_episode(input(&project, 2)).await.unwrap();
    assert_eq!(refreshed.memory.stale_records_ignored, 1);
    assert!(!refreshed.memory.cached);
}

#[tokio::test]
async fn invalid_legacy_reader_cursor_is_omitted() {
    let (_tmp, svc, project) = service().await;
    let main = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    let branch = main.clone();
    let pid = project.clone();
    svc.repository().pool().write(move |conn| {
        conn.execute(
            "INSERT INTO reader_memory (id, project_id, branch_id, book_number, chapter_number, payload)
             VALUES ('reader_memory:invalid-cursor', ?1, ?2, 0, 1, '{}')",
            [pid, branch]
        )?;
        Ok(())
    }).await.unwrap();
    let result = svc
        .reader_question_threads(&project, &main, 1, 1, Some("general"))
        .await;
    assert!(
        matches!(&result, Ok(threads) if threads.is_empty()),
        "optional reader memory must omit invalid cursor, got {result:?}"
    );
}

#[tokio::test]
async fn reader_fallback_rejects_chapter_outside_digest() {
    let (_tmp, svc, project) = service().await;
    let main = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    draft(&svc, &project, 1, 1, TEXT).await;
    let first_id = record_question(&svc, &project, 1, FIRST).await;
    svc.create_chapter(CreateChapterInput {
        project_id: project.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();
    draft(&svc, &project, 2, 1, TEXT).await;
    record_question(&svc, &project, 2, SECOND).await;
    assert_eq!(questions(&svc, &project, &main, 1, 3).await, [SECOND]);
    svc.repository().pool().write(move |conn| {
        conn.execute(
            "UPDATE reader_memory SET payload=json_set(payload,'$.chapters_read',json_array('1:1','1:2')) WHERE id=?1",
            [first_id]
        )?;
        Ok(())
    }).await.unwrap();
    draft(&svc, &project, 2, 1, "Mara burned the only copy of the chart. No one could recover the marks. She followed the stream instead.").await;
    let output = questions(&svc, &project, &main, 1, 3).await;
    assert!(
        output.is_empty(),
        "fallback claims to have read the changed chapter outside its validated digest: {output:?}"
    );
}

#[tokio::test]
async fn drafting_questions_skip_invalid_cache_coordinates_above_and_below_a_good_cursor() {
    let (_tmp, svc, project) = service().await;
    let main = svc
        .repository()
        .get_active_branch(&project)
        .await
        .unwrap()
        .id;
    draft(&svc, &project, 1, 1, TEXT).await;
    record_question(&svc, &project, 1, FIRST).await;
    let branch = main.clone();
    let pid = project.clone();
    svc.repository().pool().write(move |conn| {
        conn.execute(
            "INSERT INTO reader_memory (id, project_id, branch_id, book_number, chapter_number, payload)
             VALUES ('reader_memory:negative', ?1, ?2, 2, -1, '{}'),
                    ('reader_memory:too-large', ?1, ?2, 1, 2147483648, '{}'),
                    ('reader_memory:fractional', ?1, ?2, 1, 1.5, '{}'),
                    ('reader_memory:old', ?1, ?2, -2147483649, 1, '{}')",
            [pid, branch]
        )?;
        Ok(())
    }).await.unwrap();
    assert_eq!(questions(&svc, &project, &main, 2, 1).await, [FIRST]);
    assert_eq!(questions(&svc, &project, &main, 2, 0).await, [FIRST]);
    assert_eq!(questions(&svc, &project, &main, 1, 2).await, [FIRST]);
}
