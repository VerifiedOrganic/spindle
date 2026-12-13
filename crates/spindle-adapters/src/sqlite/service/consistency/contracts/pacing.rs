use super::*;
use spindle_core::models::{
    CharacterArcMilestone, ConsistencyIssue, ContextFormat, CreateBranchInput,
    CreateCharacterArcInput, CreateCharacterArcOutput, CreateCharacterInput, CreateLocationInput,
    GetSceneContextInput, PacingDirectiveSummary, SaveSummaryInput, SetArcPacingConstraintsInput,
    SwitchBranchInput, UpdateArcMilestoneInput, UpdateEntityInput,
};
use std::collections::BTreeMap;

struct PacingFixture {
    project_id: String,
    character_id: String,
    location_id: String,
}

impl PacingFixture {
    async fn create(svc: &SqliteSpindleService) -> Self {
        let project_id = svc
            .create_project(CreateProjectInput {
                name: "Pacing evidence".into(),
                project_type: "novel".into(),
                genre: "fantasy".into(),
                reader_contract: ReaderContract {
                    promise: "A careful reckoning".into(),
                    style_notes: Vec::new(),
                    boundaries: Vec::new(),
                },
            })
            .await
            .unwrap()
            .project_id;
        let character_id = svc
            .create_character(CreateCharacterInput {
                aliases: Vec::new(),
                project_id: project_id.clone(),
                name: "Mara".into(),
                summary: "A warden".into(),
                role: "protagonist".into(),
                realm: None,
                voice_profile: Default::default(),
                emotional_profile: Default::default(),
                initial_state: None,
            })
            .await
            .unwrap()
            .character_id;
        let location_id = svc
            .create_location(CreateLocationInput {
                project_id: project_id.clone(),
                name: "Gatehouse".into(),
                kind: "building".into(),
                realm: None,
                summary: "The gate is guarded.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap()
            .location_id;
        Self {
            project_id,
            character_id,
            location_id,
        }
    }

    async fn arc(
        &self,
        svc: &SqliteSpindleService,
        arc_type: &str,
        milestones: Vec<CharacterArcMilestone>,
        budgets: BTreeMap<String, f64>,
    ) -> CreateCharacterArcOutput {
        let arc = svc
            .create_character_arc(CreateCharacterArcInput {
                project_id: self.project_id.clone(),
                character_id: self.character_id.clone(),
                arc_type: arc_type.into(),
                starting_state: "Reluctant".into(),
                ending_state: "Committed".into(),
                milestones,
                thematic_purpose: "Commitment".into(),
                connected_theme_ids: Vec::new(),
            })
            .await
            .unwrap();
        svc.set_arc_pacing_constraints(SetArcPacingConstraintsInput {
            project_id: self.project_id.clone(),
            character_arc_id: arc.character_arc_id.clone(),
            per_book_budget: budgets,
            max_progress_per_chapter: Some(0.125),
            milestone_spacing: None,
            sprint_allowance: None,
            regression_budget: None,
        })
        .await
        .unwrap();
        arc
    }

    async fn summary(
        &self,
        svc: &SqliteSpindleService,
        book: i32,
        chapter: i32,
        arc_advances: Vec<String>,
    ) {
        svc.save_summary(SaveSummaryInput {
            generated_for_branch: None,
            project_id: self.project_id.clone(),
            book_number: book,
            chapter_number: chapter,
            entity_type: None,
            entity_id: None,
            summary: "Mara appeared at the gatehouse.".into(),
            key_events: Vec::new(),
            character_changes: Vec::new(),
            relationship_shifts: Vec::new(),
            arc_advances,
            promise_events: Vec::new(),
        })
        .await
        .unwrap();
    }

    async fn directive(
        &self,
        svc: &SqliteSpindleService,
        arc: &CreateCharacterArcOutput,
        book: i32,
        chapter: i32,
        scene: i32,
    ) -> PacingDirectiveSummary {
        svc.get_scene_context(GetSceneContextInput {
            project_id: self.project_id.clone(),
            book_number: book,
            chapter_number: chapter,
            chapter_id: None,
            scene_order: scene,
            character_ids: vec![self.character_id.clone()],
            max_character_count: None,
            location_id: self.location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: Some(vec!["pacing_directives".into()]),
        })
        .await
        .unwrap()
        .novel
        .pacing_directives
        .into_iter()
        .find(|directive| directive.character_arc_id == arc.character_arc_id)
        .expect("requested character's pacing directive")
    }
}

fn placement(book: i32, chapter: i32, scene: Option<i32>) -> StoryPlacement {
    StoryPlacement {
        book_number: book,
        chapter_number: chapter,
        scene_order: scene,
        note: None,
    }
}

#[tokio::test]
async fn pacing_counts_only_explicit_advances_for_the_matching_arc_and_branch() {
    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let budgets = BTreeMap::from([("1".into(), 0.25)]);
    let primary = fixture
        .arc(&svc, "growth", Vec::new(), budgets.clone())
        .await;
    let unrelated = fixture.arc(&svc, "fall", Vec::new(), budgets).await;

    for chapter in 1..=4 {
        fixture
            .summary(
                &svc,
                1,
                chapter,
                vec![format!(
                    "Mara thinks about arc {}.",
                    primary.character_arc_id
                )],
            )
            .await;
    }
    for (arc, progress, remaining) in [(&primary, 0.0, 0.25), (&unrelated, 0.0, 0.25)] {
        let tracker = svc
            .repository()
            .get_pacing_tracker(&arc.pacing_tracker_id)
            .await
            .unwrap();
        assert_eq!(tracker.current_progress, progress);
        assert_eq!(tracker.budget_remaining, remaining);
        assert_eq!(tracker.status, "on_track");
    }

    let advance = vec![primary.character_arc_id.clone(); 2];
    fixture.summary(&svc, 1, 4, advance.clone()).await;
    fixture.summary(&svc, 1, 4, advance).await;
    let primary_tracker = svc
        .repository()
        .get_pacing_tracker(&primary.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(primary_tracker.current_progress, 0.125);
    assert_eq!(primary_tracker.budget_remaining, 0.125);
    let unrelated_tracker = svc
        .repository()
        .get_pacing_tracker(&unrelated.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(unrelated_tracker.current_progress, 0.0);

    let child = svc
        .create_branch(CreateBranchInput {
            project_id: fixture.project_id.clone(),
            name: "Alternate commitment".into(),
            branch_type: "alternative".into(),
            description: None,
            parent_branch_id: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: fixture.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    let child_tracker = svc
        .repository()
        .create_pacing_tracker_on_branch(
            &child.branch_id,
            &fixture.project_id,
            &unrelated.character_arc_id,
        )
        .await
        .unwrap();
    svc.repository()
        .set_arc_pacing_constraints(
            &child_tracker.id,
            BTreeMap::from([("1".into(), 0.25)]),
            Some(0.125),
            None,
            None,
            None,
        )
        .await
        .unwrap();
    fixture
        .summary(&svc, 1, 4, vec![unrelated.character_arc_id.clone()])
        .await;

    assert_eq!(
        fixture
            .directive(&svc, &primary, 1, 5, 1)
            .await
            .current_progress,
        0.0
    );
    assert_eq!(
        fixture
            .directive(&svc, &unrelated, 1, 5, 1)
            .await
            .current_progress,
        0.125
    );
    let local = svc
        .repository()
        .get_pacing_tracker(&child_tracker.id)
        .await
        .unwrap();
    assert_eq!(
        local.current_progress, 0.125,
        "write the child-owned tracker"
    );
    let inherited = svc
        .repository()
        .get_pacing_tracker(&unrelated.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(
        inherited.current_progress, 0.0,
        "preserve the ancestor's tracker"
    );
    let parent = svc
        .repository()
        .get_pacing_tracker(&primary.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(
        parent.current_progress, 0.125,
        "child cannot write the inherited tracker"
    );
}

#[tokio::test]
async fn pacing_uses_actual_milestones_and_ignores_later_evidence_at_historical_cursors() {
    use crate::sqlite::SqlitePool;

    let (tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let planned = CharacterArcMilestone {
        label: "Admit the error".into(),
        placement: Some(placement(1, 2, Some(1))),
        description: "Mara speaks up.".into(),
        unlocks: Vec::new(),
        reached_at: None,
    };
    let next = CharacterArcMilestone {
        label: "Make restitution".into(),
        placement: Some(placement(2, 4, None)),
        description: "Mara repairs the damage.".into(),
        unlocks: Vec::new(),
        reached_at: None,
    };
    let arc = fixture
        .arc(
            &svc,
            "growth",
            vec![planned.clone(), next.clone()],
            BTreeMap::from([("1".into(), 0.25), ("2".into(), 0.5)]),
        )
        .await;

    // Simulate a database last written by the previous summary-counting implementation.
    svc.repository()
        .update_pacing_tracker_progress(&arc.pacing_tracker_id, 0.75, -0.5, "ahead")
        .await
        .unwrap();
    let historical = fixture.directive(&svc, &arc, 1, 3, 1).await;
    assert_eq!(historical.current_progress, 0.0);
    assert_eq!(historical.budget_remaining, 0.25);
    assert_eq!(
        historical.next_milestone.as_deref(),
        Some("Admit the error")
    );

    for _ in 0..2 {
        svc.update_arc_milestone(UpdateArcMilestoneInput {
            arc_id: arc.character_arc_id.clone(),
            label: planned.label.clone(),
            placement: None,
            reached_at: Some(placement(2, 3, Some(2))),
        })
        .await
        .unwrap();
    }
    let stored = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(
        stored.current_progress, 0.125,
        "the author write immediately refreshes pacing"
    );

    fixture
        .summary(&svc, 2, 3, vec![arc.character_arc_id.clone()])
        .await;
    fixture
        .summary(&svc, 2, 4, vec![arc.character_arc_id.clone()])
        .await;
    let stored = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(
        stored.current_progress, 0.25,
        "milestone and summary count once per chapter"
    );

    let old_book = fixture.directive(&svc, &arc, 1, 9, 1).await;
    assert_eq!(old_book.current_progress, 0.0);
    assert_eq!(old_book.budget_remaining, 0.25);
    assert_eq!(old_book.next_milestone.as_deref(), Some("Admit the error"));

    let before = fixture.directive(&svc, &arc, 2, 3, 2).await;
    assert_eq!(before.current_progress, 0.0);
    assert_eq!(before.next_milestone.as_deref(), Some("Admit the error"));
    let after = fixture.directive(&svc, &arc, 2, 3, 3).await;
    assert_eq!(after.current_progress, 0.125);
    assert_eq!(after.budget_remaining, 0.375);
    assert_eq!(after.next_milestone.as_deref(), Some("Make restitution"));
    assert_eq!(
        fixture
            .directive(&svc, &arc, 2, 5, 1)
            .await
            .current_progress,
        0.25
    );

    fixture.summary(&svc, 2, 4, Vec::new()).await;
    fixture.summary(&svc, 2, 3, Vec::new()).await;
    svc.update_entity(UpdateEntityInput {
        allow_rename: None,
        entity_type: "character_arc".into(),
        entity_id: arc.character_arc_id.clone(),
        changes: serde_json::json!({"milestones": [planned, next]}),
    })
    .await
    .unwrap();
    let tracker = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(
        tracker.current_progress, 0.0,
        "reopening removes the milestone evidence"
    );
    drop(svc);

    let pool = SqlitePool::open(&tmp.path().join("svc.db")).await.unwrap();
    let reopened = SqliteSpindleService::new(Repository::new(pool, tmp.path().join("data")));
    let directive = fixture.directive(&reopened, &arc, 2, 5, 1).await;
    assert_eq!(directive.current_progress, 0.0);
    assert_eq!(directive.budget_remaining, 0.5);
    assert_eq!(directive.next_milestone.as_deref(), Some("Admit the error"));
}

async fn over_budget_issues(
    svc: &SqliteSpindleService,
    project_id: &str,
    scope: spindle_core::models::ConsistencyScopeInput,
) -> Vec<ConsistencyIssue> {
    svc.check_consistency(spindle_core::models::CheckConsistencyInput {
        deep_scan_offset: None,
        project_id: project_id.into(),
        scope,
        checks: vec!["pacing_budget_audit".into()],
        severity_filter: Vec::new(),
        deep_check: Some(false),
        semantic_mode: None,
        semantic_host_reports: Vec::new(),
        subjects: Vec::new(),
        format: None,
        budget_tokens: None,
    })
    .await
    .unwrap()
    .issues
    .into_iter()
    .filter(|issue| issue.message.contains("over budget"))
    .collect()
}

#[tokio::test]
async fn pacing_audit_rederives_each_book_budget_after_reopening() {
    use crate::sqlite::SqlitePool;
    use spindle_core::models::ConsistencyScopeInput;

    let (tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let arc = fixture
        .arc(
            &svc,
            "growth",
            Vec::new(),
            BTreeMap::from([("1".into(), 0.125), ("2".into(), 0.5)]),
        )
        .await;
    for chapter in 1..=2 {
        fixture
            .summary(&svc, 1, chapter, vec![arc.character_arc_id.clone()])
            .await;
    }
    fixture
        .summary(&svc, 2, 1, vec![arc.character_arc_id.clone()])
        .await;
    svc.repository()
        .update_pacing_tracker_progress(&arc.pacing_tracker_id, 0.75, -0.25, "ahead")
        .await
        .unwrap();
    drop(svc);

    let pool = SqlitePool::open(&tmp.path().join("svc.db")).await.unwrap();
    let reopened = SqliteSpindleService::new(Repository::new(pool, tmp.path().join("data")));
    assert!(
        over_budget_issues(
            &reopened,
            &fixture.project_id,
            ConsistencyScopeInput::book(2)
        )
        .await
        .is_empty()
    );
    assert!(
        over_budget_issues(
            &reopened,
            &fixture.project_id,
            ConsistencyScopeInput::chapter_range(1, 1, 1, 1)
        )
        .await
        .is_empty()
    );
    let issues = over_budget_issues(
        &reopened,
        &fixture.project_id,
        ConsistencyScopeInput::full(),
    )
    .await;
    assert_eq!(issues.len(), 1);
    assert!(issues[0].message.contains("book 1"), "{issues:?}");
}

#[tokio::test]
async fn review_pacing_constraint_edit_targets_active_branch_tracker() {
    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let arc = fixture
        .arc(
            &svc,
            "growth",
            Vec::new(),
            BTreeMap::from([("1".into(), 0.25)]),
        )
        .await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: fixture.project_id.clone(),
            name: "Alternate commitment".into(),
            branch_type: "alternative".into(),
            description: None,
            parent_branch_id: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: fixture.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    let child_tracker = svc
        .repository()
        .create_pacing_tracker_on_branch(
            &child.branch_id,
            &fixture.project_id,
            &arc.character_arc_id,
        )
        .await
        .unwrap();
    let result = svc
        .set_arc_pacing_constraints(SetArcPacingConstraintsInput {
            project_id: fixture.project_id.clone(),
            character_arc_id: arc.character_arc_id.clone(),
            per_book_budget: BTreeMap::from([("1".into(), 0.4)]),
            max_progress_per_chapter: Some(0.25),
            milestone_spacing: None,
            sprint_allowance: None,
            regression_budget: None,
        })
        .await
        .unwrap();
    fixture
        .summary(&svc, 1, 1, vec![arc.character_arc_id.clone()])
        .await;
    let directive = fixture.directive(&svc, &arc, 1, 2, 1).await;
    let parent = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(result.pacing_tracker_id, child_tracker.id);
    assert_eq!(parent.per_book_budget["1"], 0.25);
    assert_eq!(directive.current_progress, 0.25);
}

#[tokio::test]
async fn review_pacing_overview_reconciles_new_constraints_with_existing_evidence() {
    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let arc = fixture
        .arc(
            &svc,
            "growth",
            Vec::new(),
            BTreeMap::from([("1".into(), 0.25)]),
        )
        .await;
    fixture
        .summary(&svc, 1, 1, vec![arc.character_arc_id.clone()])
        .await;
    let before = svc
        .read_project_resource(&fixture.project_id, "pacing/overview")
        .await
        .unwrap();
    assert_eq!(before[0]["current_progress"], 0.125);
    svc.set_arc_pacing_constraints(SetArcPacingConstraintsInput {
        project_id: fixture.project_id.clone(),
        character_arc_id: arc.character_arc_id.clone(),
        per_book_budget: BTreeMap::from([("1".into(), 0.2)]),
        max_progress_per_chapter: Some(0.25),
        milestone_spacing: None,
        sprint_allowance: None,
        regression_budget: None,
    })
    .await
    .unwrap();
    let directive = fixture.directive(&svc, &arc, 1, 2, 1).await;
    assert_eq!(directive.current_progress, 0.25);
    assert_eq!(directive.status, "ahead");
    let after = svc
        .read_project_resource(&fixture.project_id, "pacing/overview")
        .await
        .unwrap();
    assert_eq!(after[0]["current_progress"], directive.current_progress);
    assert_eq!(after[0]["status"], directive.status);
}

#[tokio::test]
async fn review_pacing_child_milestone_write_preserves_parent_canon() {
    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let milestone = CharacterArcMilestone {
        label: "Admit the error".into(),
        placement: None,
        description: "Mara speaks up.".into(),
        unlocks: Vec::new(),
        reached_at: None,
    };
    let arc = fixture
        .arc(
            &svc,
            "growth",
            vec![milestone.clone()],
            BTreeMap::from([("1".into(), 0.25)]),
        )
        .await;
    let parent = svc
        .repository()
        .get_active_branch(&fixture.project_id)
        .await
        .unwrap();
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: fixture.project_id.clone(),
            name: "Alternate commitment".into(),
            branch_type: "alternative".into(),
            description: None,
            parent_branch_id: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: fixture.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    let rejected = svc
        .update_arc_milestone(UpdateArcMilestoneInput {
            arc_id: arc.character_arc_id.clone(),
            label: milestone.label.clone(),
            placement: None,
            reached_at: Some(placement(1, 1, Some(1))),
        })
        .await;
    let generic = svc
        .update_entity(UpdateEntityInput {
            allow_rename: None,
            entity_type: "character_arc".into(),
            entity_id: arc.character_arc_id.clone(),
            changes: serde_json::json!({"milestones": [{
                "label": milestone.label.clone(),
                "description": "Replaced by a child edit",
                "reached_at": placement(1, 1, Some(1)),
            }]}),
        })
        .await;
    svc.switch_branch(SwitchBranchInput {
        project_id: fixture.project_id.clone(),
        branch_id: parent.id,
    })
    .await
    .unwrap();
    let directive = fixture.directive(&svc, &arc, 1, 2, 1).await;
    assert_eq!(directive.current_progress, 0.0);
    assert_eq!(
        directive.next_milestone.as_deref(),
        Some(milestone.label.as_str())
    );
    assert!(
        rejected.is_err(),
        "the inherited milestone is read-only on this branch"
    );
    assert!(
        generic.is_err(),
        "generic edits have the same ownership rule"
    );
}

#[tokio::test]
async fn review_pacing_checkpoint_uses_only_its_book_through_its_end_chapter() {
    use spindle_core::models::{CreateSavePointInput, StandaloneCheckpoint};

    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let arc = fixture
        .arc(
            &svc,
            "growth",
            vec![CharacterArcMilestone {
                label: "Make amends".into(),
                placement: None,
                description: "She comes back to repair the damage.".into(),
                unlocks: Vec::new(),
                reached_at: Some(placement(1, 2, Some(1))),
            }],
            BTreeMap::from([("1".into(), 0.5), ("2".into(), 0.75)]),
        )
        .await;
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: fixture.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "Mara opened the shutters and looked out at the road.".into(),
            summary: "Mara goes to the gatehouse.".into(),
            ..Default::default()
        })
        .await
        .unwrap();

    fixture
        .summary(&svc, 1, 1, vec![arc.character_arc_id.clone()])
        .await;
    fixture
        .summary(&svc, 2, 1, vec![arc.character_arc_id.clone()])
        .await;
    fixture
        .summary(&svc, 2, 2, vec![arc.character_arc_id.clone()])
        .await;
    let branch = svc
        .repository()
        .get_active_branch(&fixture.project_id)
        .await
        .unwrap();
    let report = svc
        .create_standalone_checkpoint(
            CreateSavePointInput {
                project_id: fixture.project_id.clone(),
                name: "Book 1 chapter 1 checkpoint".into(),
                description: None,
            },
            StandaloneCheckpoint {
                run_id: "pacing-history".into(),
                branch_id: branch.id,
                book_number: 1,
                start_chapter: 1,
                end_chapter: 1,
                sampled_scene_ids: Some(vec![scene.scene_id]),
            },
        )
        .await
        .unwrap()
        .checkpoint_report
        .unwrap();
    assert_eq!(report.pacing_overview[0]["current_progress"], 0.125);
    assert_eq!(report.pacing_overview[0]["budget_remaining"], 0.375);
    assert_eq!(report.pacing_overview[0]["next_milestone"], "Make amends");
}

#[tokio::test]
async fn review_pacing_overview_projects_the_writer_cursor_without_rewriting_legacy_rows() {
    use spindle_core::models::{CreateChapterInput, UpdateWriterPositionInput};

    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let arc = fixture
        .arc(
            &svc,
            "growth",
            vec![CharacterArcMilestone {
                label: "Make amends".into(),
                placement: None,
                description: "She repairs the damage.".into(),
                unlocks: Vec::new(),
                reached_at: Some(placement(1, 2, Some(2))),
            }],
            BTreeMap::from([("1".into(), 0.5), ("2".into(), 0.75)]),
        )
        .await;
    svc.create_chapter(CreateChapterInput {
        project_id: fixture.project_id.clone(),
        book_number: Some(1),
        book_id: None,
        chapter_number: Some(2),
        title: None,
    })
    .await
    .unwrap();
    let scene = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: fixture.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            scene_order: 1,
            full_text: "Mara stood in the doorway.".into(),
            summary: "Mara returns.".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    fixture
        .summary(&svc, 1, 1, vec![arc.character_arc_id.clone()])
        .await;
    fixture
        .summary(&svc, 1, 2, vec![arc.character_arc_id.clone()])
        .await;
    fixture
        .summary(&svc, 2, 1, vec![arc.character_arc_id.clone()])
        .await;
    fixture
        .summary(&svc, 2, 2, vec![arc.character_arc_id.clone()])
        .await;
    let branch = svc
        .repository()
        .get_active_branch(&fixture.project_id)
        .await
        .unwrap();
    svc.repository()
        .update_pacing_tracker_progress(&arc.pacing_tracker_id, 0.875, -0.5, "ahead")
        .await
        .unwrap();

    let latest = svc
        .read_project_resource(&fixture.project_id, "pacing/overview")
        .await
        .unwrap();
    assert_eq!(latest[0]["current_progress"], 0.25);
    assert_eq!(latest[0]["budget_remaining"], 0.5);
    svc.update_writer_position(UpdateWriterPositionInput {
        project_id: fixture.project_id.clone(),
        branch_id: branch.id,
        book_id: None,
        chapter_id: None,
        scene_id: Some(scene.scene_id),
        intent: "drafting".into(),
        next_focus: None,
    })
    .await
    .unwrap();
    let writer = svc
        .read_project_resource(&fixture.project_id, "pacing/overview")
        .await
        .unwrap();
    assert_eq!(writer[0]["current_progress"], 0.125);
    assert_eq!(writer[0]["budget_remaining"], 0.375);
    assert_eq!(writer[0]["next_milestone"], "Make amends");
    let stored = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(stored.current_progress, 0.875);
    assert_eq!(stored.budget_remaining, -0.5);
}

#[tokio::test]
async fn review_pacing_constraints_create_a_local_override_when_only_the_parent_has_a_tracker() {
    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let arc = fixture
        .arc(
            &svc,
            "growth",
            Vec::new(),
            BTreeMap::from([("1".into(), 0.25)]),
        )
        .await;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: fixture.project_id.clone(),
            name: "Separate budget".into(),
            branch_type: "alternative".into(),
            description: None,
            parent_branch_id: None,
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: fixture.project_id.clone(),
        branch_id: child.branch_id.clone(),
    })
    .await
    .unwrap();
    let input = SetArcPacingConstraintsInput {
        project_id: fixture.project_id.clone(),
        character_arc_id: arc.character_arc_id.clone(),
        per_book_budget: BTreeMap::from([("1".into(), 0.5)]),
        max_progress_per_chapter: Some(0.25),
        milestone_spacing: None,
        sprint_allowance: None,
        regression_budget: None,
    };
    let local = svc.set_arc_pacing_constraints(input.clone()).await.unwrap();
    let retry = svc.set_arc_pacing_constraints(input).await.unwrap();
    assert_eq!(local.pacing_tracker_id, retry.pacing_tracker_id);
    let local = svc
        .repository()
        .get_pacing_tracker(&local.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(local.branch_id, child.branch_id);
    fixture
        .summary(&svc, 1, 1, vec![arc.character_arc_id.clone()])
        .await;
    let child_view = fixture.directive(&svc, &arc, 1, 2, 1).await;
    assert_eq!(child_view.current_progress, 0.25);
    assert_eq!(child_view.budget_remaining, 0.25);
    let parent = svc
        .repository()
        .get_pacing_tracker(&arc.pacing_tracker_id)
        .await
        .unwrap();
    assert_eq!(parent.per_book_budget["1"], 0.25);
    assert_eq!(parent.current_progress, 0.0);
}

#[tokio::test]
async fn pacing_generated_summary_retains_only_recorded_advances_in_the_effective_chapter() {
    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let budgets = BTreeMap::from([("1".into(), 0.25)]);
    let chosen = fixture
        .arc(&svc, "growth", Vec::new(), budgets.clone())
        .await;
    let other = fixture.arc(&svc, "fall", Vec::new(), budgets).await;
    let selected = &chosen.character_arc_id;
    let proposed = &other.character_arc_id;
    let old = vec![
        selected.clone(),
        "Rough note only.".into(),
        selected.clone(),
    ];
    fixture.summary(&svc, 1, 2, old.clone()).await;
    fixture.summary(&svc, 2, 2, vec![proposed.clone()]).await;
    let repo = svc.repository();
    let parent = repo
        .get_active_branch(&fixture.project_id)
        .await
        .unwrap()
        .id;
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: fixture.project_id.clone(),
            name: "Alternate crossing".into(),
            branch_type: "alternative".into(),
            description: None,
            parent_branch_id: None,
        })
        .await
        .unwrap()
        .branch_id;
    svc.switch_branch(SwitchBranchInput {
        project_id: fixture.project_id.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();

    let note = format!("Mara almost managed {proposed}");
    let generated = || {
        serde_json::from_value::<SaveSummaryInput>(serde_json::json!({
            "project_id": fixture.project_id, "book_number":1, "chapter_number":2,
            "summary":"She stays on duty.", "generated_for_branch":child,
            "arc_advances":[note,proposed]
        }))
        .unwrap()
    };
    for _ in 0..2 {
        let saved = svc.save_summary(generated()).await.unwrap();
        let current = repo
            .get_chapter_summary(&fixture.project_id, &child, 1, 2)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(current.id, saved.chapter_summary_id);
        assert_eq!(current.summary, "She stays on duty.");
        assert_eq!(
            current
                .arc_advances
                .iter()
                .filter(|value| *value == selected)
                .count(),
            1
        );
        assert!(current.arc_advances.contains(&note));
        assert!(!current.arc_advances.contains(proposed));
        assert!(
            !current
                .arc_advances
                .contains(&"Rough note only.".to_string())
        );
        assert_eq!(
            fixture
                .directive(&svc, &chosen, 1, 3, 1)
                .await
                .current_progress,
            0.125
        );
        assert_eq!(
            fixture
                .directive(&svc, &other, 1, 3, 1)
                .await
                .current_progress,
            0.0
        );
    }
    // A deliberate replacement removes a previously recorded ID. A later
    // regeneration must not resurrect the parent's value or a machine proposal.
    fixture.summary(&svc, 1, 2, Vec::new()).await;
    svc.save_summary(generated()).await.unwrap();
    assert_eq!(
        fixture
            .directive(&svc, &chosen, 1, 3, 1)
            .await
            .current_progress,
        0.0
    );
    assert_eq!(
        fixture
            .directive(&svc, &other, 1, 3, 1)
            .await
            .current_progress,
        0.0
    );
    assert_eq!(
        repo.get_chapter_summary(&fixture.project_id, &parent, 1, 2)
            .await
            .unwrap()
            .unwrap()
            .arc_advances,
        old
    );
}

#[tokio::test]
async fn pacing_generated_summary_for_an_inactive_branch_cannot_replace_the_current_summary() {
    let (_tmp, svc) = fresh_service().await;
    let fixture = PacingFixture::create(&svc).await;
    let repo = svc.repository();
    let parent = repo
        .get_active_branch(&fixture.project_id)
        .await
        .unwrap()
        .id;
    fixture.summary(&svc, 1, 1, Vec::new()).await;
    let prior = repo
        .get_chapter_summary(&fixture.project_id, &parent, 1, 1)
        .await
        .unwrap()
        .unwrap();
    let input = serde_json::from_value(serde_json::json!({
        "project_id":fixture.project_id,"book_number":1,"chapter_number":1,
        "summary":"Detached generated text.","generated_for_branch":"branch:inactive"
    }))
    .unwrap();
    let result = svc.save_summary(input).await;
    let after = repo
        .get_chapter_summary(&fixture.project_id, &parent, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        after.id, prior.id,
        "a stale run overwrote the active branch"
    );
    assert!(result.is_err());
}
