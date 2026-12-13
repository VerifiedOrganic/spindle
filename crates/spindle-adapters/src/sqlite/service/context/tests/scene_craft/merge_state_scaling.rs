use super::*;
use spindle_core::models::MergeBranchInput;
use std::sync::atomic::{AtomicUsize, Ordering};

#[tokio::test]
async fn t79_merge_state_history_avoids_repeating_donor_queries() {
    static STATE_SELECTS: AtomicUsize = AtomicUsize::new(0);
    fn count_state_select(sql: &str) {
        if sql.starts_with("SELECT") && sql.contains("FROM character_state") {
            STATE_SELECTS.fetch_add(1, Ordering::Relaxed);
        }
    }

    let mut selects = Vec::new();
    for count in [20, 80] {
        let f = CraftFixture::new().await;
        let target = f.save_scene(2, ContentRating::General).await;
        review_commit_marker(&f, target, "The original assignment.").await;
        let child = t54_child_branch(&f, "Many author updates").await;
        t54_switch_branch(&f, &child).await;
        let source = f.save_scene(2, ContentRating::General).await;
        for index in 0..count {
            review_commit_marker(&f, source.clone(), &format!("Inez checks stall {index}.")).await;
        }
        t54_switch_branch(&f, &f.project.branch_id).await;

        let pool = f.svc.repository().pool().clone();
        STATE_SELECTS.store(0, Ordering::Relaxed);
        pool.write(|conn| {
            conn.trace(Some(count_state_select));
            Ok(())
        })
        .await
        .unwrap();
        let start = std::time::Instant::now();
        let merged = f
            .svc
            .merge_branch(MergeBranchInput {
                project_id: f.project.project_id.clone(),
                source_branch_id: child,
                target_branch_id: Some(f.project.branch_id.clone()),
                merge_type: "fast_forward".into(),
            })
            .await;
        let elapsed = start.elapsed();
        pool.write(|conn| {
            conn.trace(None);
            Ok(())
        })
        .await
        .unwrap();

        let queries = STATE_SELECTS.load(Ordering::Relaxed);
        eprintln!("{count} partial updates: {elapsed:?}, {queries} state SELECTs on writer");
        selects.push(queries);
        let merged = merged.unwrap();
        assert!(!merged.has_conflicts);
        assert_eq!(
            (merged.applied_scenes, merged.applied_character_states),
            (1, 1)
        );
        let states = f
            .svc
            .repository()
            .list_character_state_history_for_branch(&f.project.project_id, &f.project.branch_id)
            .await
            .unwrap();
        assert_eq!(
            states.iter().filter(|state| state.scene_order == 2).count(),
            count
        );
        let prepared = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
        let characters = serde_json::to_string(&prepared.scene.characters).unwrap();
        let latest = format!("Inez checks stall {}.", count - 1);
        assert!(characters.contains(&latest), "{characters}");
        assert!(
            !characters.contains("The original assignment."),
            "{characters}"
        );
    }
    assert!(
        selects[0] > 0,
        "trace did not capture the merge transaction"
    );
    assert!(
        selects[1] <= 5 * selects[0],
        "four times as many partial writes repeated donor queries: {selects:?}"
    );
}

#[tokio::test]
async fn t79_failed_state_merge_rechecks_donor_on_retry() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let goal = "Inez aims to verify the rescue report.";
    t73_patch_state(&f, Some(&target), Some(goal), None).await;
    let child = t54_child_branch(&f, "A new ferry assignment").await;
    t54_switch_branch(&f, &child).await;
    let source = f.save_scene(2, ContentRating::General).await;
    t73_patch_state(
        &f,
        Some(&source),
        None,
        Some("Inez checks the departure board."),
    )
    .await;
    let status = "Inez takes over the afternoon shift.";
    t73_patch_state(&f, Some(&source), None, Some(status)).await;
    t54_switch_branch(&f, &f.project.branch_id).await;
    let before = t73_prepared_state(&f, 8).await;
    assert_eq!(before.goals, [goal]);

    let pool = f.svc.repository().pool().clone();
    pool.write(|conn| {
        conn.execute_batch(
            "CREATE TEMP TRIGGER reject_state_merge BEFORE INSERT ON character_state
             BEGIN SELECT RAISE(ABORT, 'forced character state merge failure'); END;",
        )
    })
    .await
    .unwrap();
    let input = MergeBranchInput {
        project_id: f.project.project_id.clone(),
        source_branch_id: child,
        target_branch_id: Some(f.project.branch_id.clone()),
        merge_type: "fast_forward".into(),
    };
    let error = f.svc.merge_branch(input.clone()).await.unwrap_err();
    assert!(format!("{error:#}").contains("forced character state merge failure"));
    let after_failure = t73_prepared_state(&f, 8).await;
    assert_eq!(after_failure.goals, [goal]);
    assert_eq!(after_failure.status, before.status);

    // Preserve the donor's value while making its original authorship
    // unverifiable between merge transactions.
    pool.write(move |conn| {
        conn.execute_batch("DROP TRIGGER reject_state_merge")?;
        assert_eq!(
            conn.execute(
                "UPDATE character_state
                 SET drafting_source = json_object('scene_id', 'scene:missing')
                 WHERE scene_id = ?1",
                [&target],
            )?,
            1
        );
        Ok(())
    })
    .await
    .unwrap();
    let merged = f.svc.merge_branch(input).await.unwrap();
    assert!(!merged.has_conflicts);
    assert_eq!(merged.applied_character_states, 1);

    let accepted = f
        .svc
        .repository()
        .list_character_states_by_project_and_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    let accepted = accepted
        .iter()
        .find(|state| state.scene_order == 2)
        .unwrap();
    assert_eq!(accepted.goals, [goal]);
    let prepared = t73_prepared_state(&f, 8).await;
    assert_eq!(prepared.status, [status]);
    assert_eq!(prepared.goals, ["find the original log"]);
}
