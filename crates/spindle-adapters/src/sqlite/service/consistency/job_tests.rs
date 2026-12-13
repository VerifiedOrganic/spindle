//! Regression coverage for detached deep `check_consistency` jobs.
//!
//! The bug: a deep audit can run for tens of minutes without any MCP progress,
//! so a client timeout discarded a result the server had already paid for.
//! These tests prove the start/join/collect contract, the per-stage progress
//! stream, and the documented restart behaviour (a new service instance has an
//! empty registry and starts a fresh job).

use super::*;
use crate::ai::ModelRouter;
use crate::sqlite::{Repository, SqlitePool};
use spindle_core::models::{
    CheckConsistencyInput, ConsistencyScopeInput, ConsistencyStatus, ContentRating,
    CreateBranchInput, CreateProjectInput, PlanChapterInput, PlanChapterSceneInput, ReaderContract,
    SaveSceneDraftInput, SwitchBranchInput,
};
use std::time::{Duration, Instant};
use tempfile::TempDir;

const DEEP_PROSE: &str = "He sat at the long table and turned the matter over and over in his \
                          mind, the figures refusing to balance. MOCK_TEMPORAL_JUMP. The lamps were \
                          lit and the room had gone cold around him, the cup at his elbow holding \
                          nothing but a skin of dregs.";

async fn service_with_scene(name: &str) -> (TempDir, SqliteSpindleService, String) {
    let tmp = TempDir::new().unwrap();
    let pool = SqlitePool::open(&tmp.path().join("deep-job.db"))
        .await
        .unwrap();
    let data_dir = tmp.path().join("data");
    std::fs::create_dir_all(&data_dir).unwrap();
    let repo = Repository::with_model_router(pool, data_dir, ModelRouter::local_only());
    let svc = SqliteSpindleService::new(repo);
    let project = svc
        .create_project(CreateProjectInput {
            name: name.to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "clean continuity".to_string(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: DEEP_PROSE.to_string(),
        summary: "a quiet accounting".to_string(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    (tmp, svc, project.project_id)
}

fn deep_input(project_id: &str) -> CheckConsistencyInput {
    CheckConsistencyInput {
        deep_scan_offset: None,
        project_id: project_id.to_string(),
        scope: ConsistencyScopeInput::full(),
        checks: vec!["temporal_coherence".to_string()],
        severity_filter: Vec::new(),
        deep_check: Some(true),
        semantic_mode: None,
        semantic_host_reports: Vec::new(),
        subjects: Vec::new(),
        format: None,
        budget_tokens: None,
    }
}

#[tokio::test]
async fn deep_check_starts_joins_and_collects_one_detached_job() {
    let (_tmp, mut svc, project_id) = service_with_scene("deep-job").await;
    svc.set_consistency_job_join_wait(Duration::from_millis(50));
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    svc.set_consistency_job_gate(Some(gate.clone()));

    // Start: the job is blocked before its first check, so the caller gets a
    // prompt in-progress response instead of silence.
    let first = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(first.status, ConsistencyStatus::InProgress);
    let job_id = first.job_id.clone().expect("in-progress job id");
    assert!(job_id.starts_with("consistency-"));
    assert!(first.checks_completed.is_empty());
    assert_eq!(first.checks_pending, vec!["temporal_coherence.deep"]);
    assert!(first.issues.is_empty());

    // Join: a second call over the same scope and text returns the SAME job,
    // not a duplicate run.
    let second = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(second.status, ConsistencyStatus::InProgress);
    assert_eq!(second.job_id.as_deref(), Some(job_id.as_str()));

    // Release the job and collect its finished audit.
    gate.add_permits(1);
    let deadline = Instant::now() + Duration::from_secs(10);
    let collected = loop {
        let output = svc
            .check_consistency(deep_input(&project_id))
            .await
            .unwrap();
        if output.status == ConsistencyStatus::Complete {
            break output;
        }
        assert!(
            Instant::now() < deadline,
            "detached job did not finish: {output:?}"
        );
        tokio::time::sleep(Duration::from_millis(20)).await;
    };
    assert_eq!(collected.job_id.as_deref(), Some(job_id.as_str()));
    assert!(
        collected
            .checks_completed
            .iter()
            .any(|check| check == "temporal_coherence.deep")
    );
    assert!(collected.checks_pending.is_empty());
    assert!(
        collected
            .issues
            .iter()
            .any(|issue| issue.check_type == "temporal_coherence"),
        "the finished audit must carry the deep-tier finding: {:?}",
        collected.issues
    );

    // Collect: a later retry returns the finished result without re-running.
    let again = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(again.status, ConsistencyStatus::Complete);
    assert_eq!(again.job_id.as_deref(), Some(job_id.as_str()));
    assert_eq!(again.issues.len(), collected.issues.len());
}

#[tokio::test]
async fn progress_sink_receives_a_completion_event_per_deep_check() {
    let (_tmp, svc, project_id) = service_with_scene("deep-progress").await;
    let (sink, mut events) = tokio::sync::mpsc::unbounded_channel();

    let output = svc
        .check_consistency_with_progress(deep_input(&project_id), Some(sink))
        .await
        .unwrap();
    assert_eq!(output.status, ConsistencyStatus::Complete);
    let job_id = output.job_id.clone().expect("job id");

    let mut seen = Vec::new();
    while let Ok(event) = events.try_recv() {
        assert_eq!(event.job_id, job_id);
        seen.push(event);
    }
    assert!(
        !seen.is_empty(),
        "a deep check with a progress token must emit progress events"
    );
    let last = seen.last().unwrap();
    assert!(
        last.checks_completed
            .iter()
            .any(|check| check == "temporal_coherence.deep"),
        "progress must name the finished deep check: {seen:?}"
    );
    assert!(last.checks_pending.is_empty());
    assert!(last.issue_count >= 1);
}

#[tokio::test]
async fn fast_checks_and_deep_checks_without_deep_tiers_stay_synchronous() {
    let (_tmp, svc, project_id) = service_with_scene("fast-job").await;

    let mut fast = deep_input(&project_id);
    fast.deep_check = Some(false);
    let output = svc.check_consistency(fast).await.unwrap();
    assert_eq!(output.status, ConsistencyStatus::Complete);
    assert!(output.job_id.is_none());
    assert!(output.checks_completed.is_empty());
    assert!(output.checks_pending.is_empty());

    let mut no_deep_tier = deep_input(&project_id);
    no_deep_tier.deep_check = Some(true);
    no_deep_tier.checks = vec!["scene_spine_integrity".to_string()];
    let output = svc.check_consistency(no_deep_tier).await.unwrap();
    assert_eq!(output.status, ConsistencyStatus::Complete);
    assert!(
        output.job_id.is_none(),
        "no detached job exists when the request asks for no deep-tier check"
    );
}

async fn plan_chapter_with_purpose(svc: &SqliteSpindleService, project_id: &str, purpose: &str) {
    svc.plan_chapter(PlanChapterInput {
        project_id: project_id.to_string(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: None,
        synopsis: "a quiet accounting".to_string(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "a quiet accounting".to_string(),
            beat_structure: Vec::new(),
            character_ids: Vec::new(),
            location_id: None,
            content_rating: None,
            purpose: purpose.to_string(),
            research_required: None,
            research_tags: Vec::new(),
            explicit_query: None,
        }],
    })
    .await
    .unwrap();
}

#[tokio::test]
async fn non_prose_audit_input_edit_starts_a_fresh_job() {
    let (_tmp, mut svc, project_id) = service_with_scene("dependency-job").await;
    svc.set_consistency_job_join_wait(Duration::from_secs(10));

    plan_chapter_with_purpose(&svc, &project_id, "old purpose").await;

    let mut input = deep_input(&project_id);
    input.checks = vec!["scene_purpose_fulfillment".to_string()];
    let first = svc.check_consistency(input.clone()).await.unwrap();
    assert_eq!(first.status, ConsistencyStatus::Complete);
    let old_job_id = first.job_id.expect("old job id");

    // Change only the plan, not the prose. Repeating the same request must not
    // collect the completed audit for the old purpose.
    plan_chapter_with_purpose(&svc, &project_id, "new purpose").await;

    let second = svc.check_consistency(input).await.unwrap();
    assert_eq!(second.status, ConsistencyStatus::Complete);
    assert_ne!(
        second.job_id.as_deref(),
        Some(old_job_id.as_str()),
        "a non-prose audit-input edit must start a fresh job"
    );
}

#[tokio::test]
async fn old_failed_job_reaper_does_not_evict_a_replacement() {
    let (_tmp, mut svc, project_id) = service_with_scene("reaper-job").await;
    svc.set_consistency_job_join_wait(Duration::ZERO);
    let (key, _) = svc
        .consistency_job_key(&deep_input(&project_id))
        .await
        .unwrap();
    let retention = Duration::from_secs(3600);
    svc.set_consistency_job_retention(retention);
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    svc.set_consistency_job_gate(Some(gate.clone()));
    svc.fail_next_consistency_job();
    let first = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(first.status, ConsistencyStatus::InProgress);
    let mut old = svc.lookup_consistency_job(&key).unwrap().unwrap();
    assert_eq!(first.job_id.as_deref(), Some(old.job_id.as_str()));
    gate.add_permits(1);
    let failure = tokio::time::timeout(
        Duration::from_secs(10),
        old.state
            .wait_for(|s| !matches!(s, ConsistencyJobState::Running)),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    assert!(matches!(failure, ConsistencyJobState::Failed(_)));
    let failed = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap_err();
    assert!(
        failed
            .to_string()
            .contains("injected deep consistency failure")
    );
    assert!(svc.lookup_consistency_job(&key).unwrap().is_none());

    svc.set_consistency_job_retention(retention * 2);
    svc.set_consistency_job_gate(None);
    let replacement = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    let replacement_id = replacement.job_id.expect("replacement job id");
    assert_ne!(old.job_id, replacement_id);
    let mut current = svc.lookup_consistency_job(&key).unwrap().unwrap();
    assert_eq!(current.job_id, replacement_id);
    let done = tokio::time::timeout(
        Duration::from_secs(10),
        current
            .state
            .wait_for(|s| !matches!(s, ConsistencyJobState::Running)),
    )
    .await
    .unwrap()
    .unwrap()
    .clone();
    assert!(matches!(done, ConsistencyJobState::Done));
    let replacement = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(replacement.status, ConsistencyStatus::Complete);
    assert_eq!(replacement.job_id.as_deref(), Some(replacement_id.as_str()));

    // Advance only the failed job past its retention window, then prove
    // the reaper actually ran by observing its watch sender close.
    tokio::time::pause();
    tokio::time::advance(retention + Duration::from_secs(1)).await;
    tokio::time::timeout(Duration::from_secs(1), old.state.changed())
        .await
        .expect("failed-job reaper did not run")
        .expect_err("unexpected second terminal event");
    tokio::time::resume();

    let collected = svc
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(collected.status, ConsistencyStatus::Complete);
    assert_eq!(
        collected.job_id.as_deref(),
        Some(replacement_id.as_str()),
        "the old failed job's reaper must not evict its replacement"
    );
}

#[tokio::test]
async fn inherited_parent_scene_edit_starts_a_fresh_child_branch_job() {
    let (_tmp, svc, project_id) = service_with_scene("inherited-job").await;
    let main_branch_id = svc
        .repository()
        .get_active_branch(&project_id)
        .await
        .unwrap()
        .id;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project_id.clone(),
            name: "child".to_string(),
            branch_type: "alternate".to_string(),
            description: None,
            parent_branch_id: Some(main_branch_id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();

    let mut input = deep_input(&project_id);
    input.checks = vec![
        "temporal_coherence".to_string(),
        "retcon_reachability".to_string(),
    ];
    let first = svc.check_consistency(input.clone()).await.unwrap();
    assert_eq!(first.status, ConsistencyStatus::Complete);
    let old_job_id = first.job_id.expect("child-branch job id");

    // Edit the inherited parent scene. The child branch has no scene row of
    // its own, so only the resolved spine sees this change.
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: main_branch_id,
    })
    .await
    .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: format!("{DEEP_PROSE} The door had moved since the last telling."),
        summary: "a revised accounting".to_string(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project_id.clone(),
        branch_id: child.branch_id,
    })
    .await
    .unwrap();

    let second = svc.check_consistency(input).await.unwrap();
    assert_eq!(second.status, ConsistencyStatus::Complete);
    assert_ne!(
        second.job_id.as_deref(),
        Some(old_job_id.as_str()),
        "an inherited parent-scene edit must start a fresh child-branch audit"
    );
}

#[tokio::test]
async fn a_new_service_instance_does_not_join_the_old_job() {
    let (_tmp, mut first, project_id) = service_with_scene("restart-job").await;
    first.set_consistency_job_join_wait(Duration::from_millis(50));
    let gate = std::sync::Arc::new(tokio::sync::Semaphore::new(0));
    first.set_consistency_job_gate(Some(gate.clone()));

    let before_restart = first
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(before_restart.status, ConsistencyStatus::InProgress);
    let old_job_id = before_restart.job_id.clone().expect("old job id");

    // A fresh service over the same repository models a server restart: the
    // in-memory registry is empty, so the retry starts its own job.
    let mut restarted = SqliteSpindleService::new(first.repository().clone());
    restarted.set_consistency_job_join_wait(Duration::from_secs(10));
    let after_restart = restarted
        .check_consistency(deep_input(&project_id))
        .await
        .unwrap();
    assert_eq!(after_restart.status, ConsistencyStatus::Complete);
    let new_job_id = after_restart.job_id.clone().expect("new job id");
    assert_ne!(
        new_job_id, old_job_id,
        "a restart must not resurrect the in-memory job"
    );

    // Release the old job so the test leaves no task blocked on the gate.
    gate.add_permits(1);
}
