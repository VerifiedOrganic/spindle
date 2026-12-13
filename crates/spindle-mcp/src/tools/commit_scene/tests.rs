use super::*;
use serde_json::json;
use spindle_core::models::{CommitSceneInput, CommitSceneOutput, PrepareSceneOutput};

async fn invoke_json(router: &ToolRouter, name: &str, args: Value) -> Value {
    let map = args.as_object().cloned().unwrap_or_default();
    let result = router
        .call_tool(name, Some(&map))
        .await
        .unwrap_or_else(|err| panic!("{name} failed: {err:#}"));
    if result.is_error == Some(true) {
        panic!(
            "{name} returned tool error: {}",
            serde_json::to_string_pretty(&result).unwrap_or_default()
        );
    }
    structured_json(result)
}

#[tokio::test(flavor = "current_thread")]
async fn commit_scene_requires_exactly_one_prose_source() {
    let router = router().await;
    let project = invoke_json(
        &router,
        "create_project",
        json!({
            "name": "Prose Source Novel",
            "project_type": "novel",
            "genre": "fantasy",
            "reader_contract": {
                "promise": "A testable commit payload",
                "style_notes": [],
                "boundaries": []
            }
        }),
    )
    .await;
    let project_id = project["project_id"].as_str().unwrap().to_string();
    let base = json!({
        "project_id": project_id,
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "summary": "A scene.",
        "content_rating": "general",
        "authorship": "human"
    });

    let call = |args: Value| {
        let router = router.clone();
        async move {
            let result = router
                .call_tool("commit_scene", args.as_object())
                .await
                .expect("commit_scene call");
            assert_eq!(result.is_error, Some(true));
            let text = format!("{:?}", result.content);
            text
        }
    };

    let neither = call(base.clone()).await;
    assert!(neither.contains("prose_path"), "{neither}");
    let mut both = base;
    both["full_text"] = json!("Inline prose.");
    both["prose_path"] = json!("scenes/ch1.md");
    let both = call(both).await;
    assert!(both.contains("exactly one"), "{both}");
    assert!(both.contains("prose_path"), "{both}");
}

/// The P4 scene-loop contract: after one session project selection, an ordinary
/// scene with complete supplied continuity is prepared and committed with
/// exactly two calls. Setup happens before selection.
#[tokio::test(flavor = "current_thread")]
async fn scene_loop_contract_uses_prepare_and_commit_only() {
    let router = router().await;
    let project = invoke_json(
        &router,
        "create_project",
        json!({
            "name": "Scene Loop Novel",
            "project_type": "novel",
            "genre": "fantasy",
            "reader_contract": {
                "promise": "Brisk intrigue with sharp banter",
                "style_notes": ["Keep dialogue brisk"],
                "boundaries": ["No modern slang"]
            }
        }),
    )
    .await;
    let project_id = project["project_id"].as_str().unwrap().to_string();
    let character = invoke_json(
        &router,
        "create_character",
        json!({
            "project_id": project_id,
            "name": "Mara",
            "role": "protagonist",
            "summary": "A sharp-eyed courier."
        }),
    )
    .await;
    let character_id = character["character_id"].as_str().unwrap().to_string();
    let location = invoke_json(
        &router,
        "create_location",
        json!({
            "project_id": project_id,
            "name": "Glass Wharf",
            "kind": "harbor",
            "summary": "Lantern-lit canal docks."
        }),
    )
    .await;
    let location_id = location["location_id"].as_str().unwrap().to_string();

    // One session project selection, then the ordinary two-call scene loop.
    invoke_json(
        &router,
        "set_active_project",
        json!({ "project_id": project_id }),
    )
    .await;

    let prepared_val = invoke_json(
        &router,
        "prepare_scene",
        json!({
            "project_id": project_id,
            "intent": "draft",
            "book_number": 1,
            "chapter_number": 1,
            "scene_order": 1,
            "character_ids": [character_id],
            "location_id": location_id,
            "budget_tokens": 8000
        }),
    )
    .await;
    let prepared: PrepareSceneOutput = serde_json::from_value(prepared_val).unwrap();
    assert!(prepared.preparation_id.starts_with("prep:"));

    let prose = "Mara counted the lockhouse lamps twice before she knocked.\n\n\
                 \"You're late,\" the keeper said, and slid the cipher coin across the counter.";
    let committed_val = invoke_json(
        &router,
        "commit_scene",
        json!({
            "project_id": project_id,
            "preparation_id": prepared.preparation_id,
            "context_revision_token": prepared.context_revision_token,
            "scene_id": prepared.scene_id,
            "expected_scene_version": prepared.scene_version,
            "book_number": prepared.placement.book_number,
            "chapter_number": prepared.placement.chapter_number,
            "scene_order": prepared.placement.scene_order,
            "full_text": prose,
            "summary": "Mara trades the cipher coin at the lockhouse.",
            "content_rating": "general",
            "location_id": location_id,
            "tone": "tense",
            "authorship": "assistant",
            "continuity": {
                "character_states": [{
                    "character_id": character_id,
                    "changes": {
                        "status": ["focused"],
                        "notes": ["Keeps the cipher coin hidden."],
                        "source_summary": "the lockhouse exchange"
                    }
                }],
                "canonical_facts": [{
                    "subject_table": "character",
                    "subject_id": character_id,
                    "predicate": "held_item",
                    "value_text": "cipher coin",
                    "value_kind": "string",
                    "scope": "evolving"
                }]
            },
            "beat_annotations": [
                { "beat_type": "approach", "summary": "Mara counts the lamps." },
                { "beat_type": "revelation", "summary": "The keeper recognizes the coin." }
            ],
            "chapter_summary": {
                "summary": "Mara trades the cipher coin and learns the keeper is lying.",
                "key_events": ["the lockhouse bargain"],
                "character_changes": ["Mara commits to the handoff"],
                "relationship_shifts": [],
                "arc_advances": [],
                "promise_events": ["the keeper's lie"]
            }
        }),
    )
    .await;
    let committed: CommitSceneOutput = serde_json::from_value(committed_val).unwrap();
    assert!(!committed.dry_run);
    assert_eq!(committed.blocking_count, 0);
    assert_eq!(committed.applied.character_state_ids.len(), 1);
    assert_eq!(committed.applied.canonical_fact_ids.len(), 1);
    assert_eq!(committed.beat_count, 2);
    assert!(committed.chapter_summary_saved);

    let branch_id = router
        .service
        .repository()
        .active_branch_id_public(&project_id)
        .await
        .unwrap();
    let scene = router
        .service
        .repository()
        .get_scene(&committed.scene_id)
        .await
        .unwrap();
    assert_eq!(scene.full_text, prose);
    assert_eq!(
        scene.summary,
        "Mara trades the cipher coin at the lockhouse."
    );
    let cursor = router
        .service
        .repository()
        .get_writer_position(&project_id, &branch_id)
        .await
        .unwrap()
        .expect("the ordinary scene loop moves the cursor");
    assert_eq!(
        cursor.scene_id.as_deref(),
        Some(committed.scene_id.as_str())
    );
    assert!(
        router
            .service
            .repository()
            .get_scene_beat_annotation(&branch_id, &committed.scene_id)
            .await
            .unwrap()
            .is_some()
    );
    assert!(
        router
            .service
            .repository()
            .get_chapter_summary(&project_id, &branch_id, 1, 1)
            .await
            .unwrap()
            .is_some()
    );
}

fn authoring_scene(
    run_id: &str,
    phase: &str,
) -> (
    spindle_adapters::sqlite::records::AuthoringRunChapter,
    spindle_adapters::sqlite::records::AuthoringRunScene,
) {
    use spindle_adapters::sqlite::records::{AuthoringRunChapter, AuthoringRunScene};
    (
        AuthoringRunChapter {
            authoring_run_id: run_id.to_string(),
            chapter_number: 1,
            planned: true,
            synopsis: "Mara at the lockhouse.".to_string(),
            pov_character_id: None,
            status: "in_progress".to_string(),
            summary_saved: false,
            summary_artifact_path: None,
            replan_status: None,
            replan_detail: None,
        },
        AuthoringRunScene {
            authoring_run_id: run_id.to_string(),
            chapter_number: 1,
            scene_order: 1,
            character_ids: Vec::new(),
            location_id: "location:x".to_string(),
            content_rating: "general".to_string(),
            tone: None,
            source_path: None,
            phase: phase.to_string(),
            scene_id: None,
            scene_artifact_path: None,
            draft_diagnostics: None,
            blocked_reason: None,
            research_required: None,
            research_tags: Vec::new(),
            explicit_query: None,
            mine_status: None,
            mine_detail: None,
            verify_status: None,
            verify_detail: None,
            revise_attempts: 0,
            last_finding_fingerprint: None,
            replacement_for_revision: None,
        },
    )
}

async fn install_run(router: &ToolRouter, project_id: &str, phase: &str) -> String {
    use spindle_adapters::sqlite::records::AuthoringRun;
    let run_id = format!(
        "authoring_run:{}",
        ulid::Ulid::new().to_string().to_lowercase()
    );
    let now = chrono::Utc::now();
    let branch_id = router
        .service
        .repository()
        .active_branch_id_public(project_id)
        .await
        .unwrap();
    let run = AuthoringRun {
        id: run_id.clone(),
        project_id: project_id.to_string(),
        active_branch_id: branch_id,
        book_number: 1,
        start_chapter: 1,
        end_chapter: 1,
        checkpoint_interval: 1,
        last_checkpoint_end_chapter: 0,
        artifacts_dir: "../artifacts".to_string(),
        editorial_directives: Vec::new(),
        status: "active".to_string(),
        created_at: now,
        updated_at: now,
        mining_policy: None,
        max_revise_attempts: None,
        checkpoint_policy: None,
        replan_policy: None,
        draft_mode: None,
    };
    let (chapter, scene) = authoring_scene(&run_id, phase);
    router
        .service
        .repository()
        .save_authoring_run(run, vec![chapter], vec![scene], Vec::new())
        .await
        .unwrap();
    run_id
}

#[tokio::test(flavor = "current_thread")]
async fn commit_scene_advances_the_authoring_run_phase_only_on_success() {
    let router = router().await;
    let project = invoke_json(
        &router,
        "create_project",
        json!({
            "name": "Run Phase Novel",
            "project_type": "novel",
            "genre": "fantasy",
            "reader_contract": {
                "promise": "Brisk intrigue",
                "style_notes": [],
                "boundaries": []
            }
        }),
    )
    .await;
    let project_id = project["project_id"].as_str().unwrap().to_string();
    let run_id = install_run(&router, &project_id, "pending").await;

    let committed = invoke_json(
        &router,
        "commit_scene",
        json!({
            "project_id": project_id,
            "run_id": run_id,
            "expected_phase": "pending",
            "idempotency_key": "run-phase-1",
            "book_number": 1,
            "chapter_number": 1,
            "scene_order": 1,
            "full_text": "The lockhouse door opened before Mara knocked.",
            "summary": "Mara enters the lockhouse.",
            "content_rating": "general",
            "continuity": {
                "canonical_facts": [{
                    "subject_table": "project",
                    "predicate": "lockhouse_door",
                    "value_text": "unlatched",
                    "value_kind": "string"
                }]
            }
        }),
    )
    .await;
    let commit: CommitSceneOutput = serde_json::from_value(committed).unwrap();
    assert_eq!(commit.blocking_count, 0);
    assert!(commit.follow_ups.iter().any(|follow_up| {
        serde_json::to_value(follow_up.kind).unwrap().as_str() == Some("authoring_run")
    }));

    let (_, _, scenes, _) = router
        .service
        .repository()
        .get_authoring_run(&run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "beats_annotated");
    assert_eq!(
        scenes[0].scene_id.as_deref(),
        Some(commit.scene_id.as_str())
    );

    // A lost-response retry with the same key/payload must return the stored
    // receipt even though the run phase has already advanced.
    let retried_val = invoke_json(
        &router,
        "commit_scene",
        json!({
            "project_id": project_id,
            "run_id": run_id,
            "expected_phase": "pending",
            "idempotency_key": "run-phase-1",
            "book_number": 1,
            "chapter_number": 1,
            "scene_order": 1,
            "full_text": "The lockhouse door opened before Mara knocked.",
            "summary": "Mara enters the lockhouse.",
            "content_rating": "general",
            "continuity": {
                "canonical_facts": [{
                    "subject_table": "project",
                    "predicate": "lockhouse_door",
                    "value_text": "unlatched",
                    "value_kind": "string"
                }]
            }
        }),
    )
    .await;
    let retried: CommitSceneOutput = serde_json::from_value(retried_val).unwrap();
    assert!(retried.idempotent_replay);
    assert_eq!(retried.operation_id, commit.operation_id);
    let (_, _, scenes, _) = router
        .service
        .repository()
        .get_authoring_run(&run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "beats_annotated");

    // A mismatched expected phase is rejected before any prose is written.
    let other_run = install_run(&router, &project_id, "pending").await;
    let result = router
        .call_tool(
            "commit_scene",
            json!({
                "project_id": project_id,
                "run_id": other_run,
                "expected_phase": "beats_annotated",
                "book_number": 1,
                "chapter_number": 1,
                "scene_order": 1,
                "full_text": "A second draft that must not land.",
                "summary": "rejected",
                "content_rating": "general"
            })
            .as_object(),
        )
        .await
        .unwrap();
    assert_eq!(
        result.is_error,
        Some(true),
        "stale phase must be a tool error"
    );
    assert!(
        serde_json::to_string(&result)
            .unwrap()
            .contains("expected_phase"),
        "phase mismatch message must name expected_phase"
    );
    let branch_id = router
        .service
        .repository()
        .active_branch_id_public(&project_id)
        .await
        .unwrap();
    let unchanged = router
        .service
        .repository()
        .find_scene_by_natural_key(&project_id, &branch_id, 1, 1, 1)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(
        unchanged.full_text,
        "The lockhouse door opened before Mara knocked."
    );

    // Run target ownership: project, branch, and book must all match the run.
    let other_project = invoke_json(
        &router,
        "create_project",
        json!({
            "name": "Other Project",
            "project_type": "novel",
            "genre": "fantasy",
            "reader_contract": { "promise": "p", "style_notes": [], "boundaries": [] }
        }),
    )
    .await;
    let other_project_id = other_project["project_id"].as_str().unwrap().to_string();
    let wrong_project = router
        .call_tool(
            "commit_scene",
            json!({
                "project_id": other_project_id,
                "run_id": run_id,
                "book_number": 1,
                "chapter_number": 1,
                "scene_order": 1,
                "full_text": "This must not write anywhere.",
                "summary": "wrong project",
                "content_rating": "general"
            })
            .as_object(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_project.is_error, Some(true));
    assert!(
        serde_json::to_string(&wrong_project)
            .unwrap()
            .contains("requires project"),
        "project mismatch must name the run project"
    );

    let branch = invoke_json(
        &router,
        "create_branch",
        json!({
            "project_id": project_id,
            "name": "run-child",
            "branch_type": "alternate",
            "parent_branch_id": branch_id
        }),
    )
    .await;
    let child_branch_id = branch["branch_id"].as_str().unwrap().to_string();
    let wrong_branch = router
        .call_tool(
            "commit_scene",
            json!({
                "project_id": project_id,
                "branch_id": child_branch_id,
                "run_id": run_id,
                "book_number": 1,
                "chapter_number": 1,
                "scene_order": 1,
                "full_text": "This must not write to the child branch.",
                "summary": "wrong branch",
                "content_rating": "general"
            })
            .as_object(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_branch.is_error, Some(true));
    assert!(
        serde_json::to_string(&wrong_branch)
            .unwrap()
            .contains("requires branch"),
        "branch mismatch must name the run branch"
    );
    assert!(
        router
            .service
            .repository()
            .find_scene_by_natural_key(&project_id, &child_branch_id, 1, 1, 1)
            .await
            .unwrap()
            .is_none(),
        "rejected branch target must not create a scene"
    );

    // A scene_id target must also belong to the run's project and branch.
    let child_scene = invoke_json(
        &router,
        "commit_scene",
        json!({
            "project_id": project_id,
            "branch_id": child_branch_id,
            "book_number": 1,
            "chapter_number": 1,
            "scene_order": 1,
            "full_text": "A child-branch scene for target validation.",
            "summary": "child scene",
            "content_rating": "general"
        }),
    )
    .await;
    let child_scene_id = child_scene["scene_id"].as_str().unwrap().to_string();
    let wrong_scene_branch = router
        .call_tool(
            "commit_scene",
            json!({
                "project_id": project_id,
                "run_id": run_id,
                "scene_id": child_scene_id,
                "full_text": "This must not overwrite the child-branch scene.",
                "summary": "wrong scene branch",
                "content_rating": "general"
            })
            .as_object(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_scene_branch.is_error, Some(true));
    assert!(
        serde_json::to_string(&wrong_scene_branch)
            .unwrap()
            .contains("does not belong to authoring run"),
        "scene_id branch mismatch must be rejected"
    );

    let wrong_book = router
        .call_tool(
            "commit_scene",
            json!({
                "project_id": project_id,
                "run_id": run_id,
                "book_number": 2,
                "chapter_number": 1,
                "scene_order": 1,
                "full_text": "This must not write into book two.",
                "summary": "wrong book",
                "content_rating": "general"
            })
            .as_object(),
        )
        .await
        .unwrap();
    assert_eq!(wrong_book.is_error, Some(true));
    assert!(
        serde_json::to_string(&wrong_book)
            .unwrap()
            .contains("requires book"),
        "book mismatch must name the run book"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn commit_scene_replay_reconciles_a_pending_run_scene() {
    let router = router().await;
    let project = invoke_json(
        &router,
        "create_project",
        json!({
            "name": "Replay Reconcile Novel",
            "project_type": "novel",
            "genre": "fantasy",
            "reader_contract": { "promise": "p", "style_notes": [], "boundaries": [] }
        }),
    )
    .await;
    let project_id = project["project_id"].as_str().unwrap().to_string();
    let run_id = install_run(&router, &project_id, "pending").await;

    let payload = json!({
        "project_id": project_id,
        "run_id": run_id,
        "expected_phase": "pending",
        "idempotency_key": "replay-reconcile",
        "book_number": 1,
        "chapter_number": 1,
        "scene_order": 1,
        "full_text": "The replay path still reconciles the run.",
        "summary": "replay reconciliation",
        "content_rating": "general"
    });

    // Commit through the service only: the scene and receipt persist, but the
    // harness phase advancement (a later write) never runs.
    let input: CommitSceneInput = serde_json::from_value(payload.clone()).unwrap();
    let committed = router.service.commit_scene(input).await.unwrap();
    let (_, _, scenes, _) = router
        .service
        .repository()
        .get_authoring_run(&run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "pending");

    // A retry now returns the stored receipt AND repairs the pending run scene.
    let replay_val = invoke_json(&router, "commit_scene", payload.clone()).await;
    let replay: CommitSceneOutput = serde_json::from_value(replay_val).unwrap();
    assert!(replay.idempotent_replay);
    assert_eq!(replay.operation_id, committed.operation_id);
    let (_, _, scenes, _) = router
        .service
        .repository()
        .get_authoring_run(&run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "beats_annotated");
    assert_eq!(
        scenes[0].scene_id.as_deref(),
        Some(replay.scene_id.as_str())
    );

    // A further replay must not regress an already-advanced run.
    invoke_json(&router, "commit_scene", payload).await;
    let (_, _, scenes, _) = router
        .service
        .repository()
        .get_authoring_run(&run_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(scenes[0].phase, "beats_annotated");
}

mod generation_run_scope {
    use super::*;

    const ORIGINAL_PROSE: &str = "Mara saw the bridge.";
    const COMMITTED_PROSE: &str = "Mara paused at the bridge.";
    const PARENT_GENERATION_ID: &str = "model_generation:bridge_parent";
    const GENERATION_ID: &str = "model_generation:bridge_continuation";
    const KEY: &str = "commit-run-generation";

    fn padded_run(run: &str) -> String {
        format!(" \t{run}\n ")
    }

    async fn commit_fixture(legacy_padding: bool) -> (ToolRouter, Value, String) {
        let router = router().await;
        let project_id = prepare_run_project(&router, "Scoped generation commit").await;
        let saved = invoke_json(
            &router,
            "save_scene_draft",
            json!({
                "project_id": project_id,
                "book_number": 1,
                "chapter_number": 1,
                "scene_order": 1,
                "full_text": ORIGINAL_PROSE,
                "summary": "Mara sees the bridge.",
                "content_rating": "general"
            }),
        )
        .await;
        let scene_id = saved["scene_id"].as_str().unwrap().to_owned();
        let owner_run = install_run(&router, &project_id, "draft_saved").await;
        let other_run = install_run(&router, &project_id, "draft_saved").await;
        let repo = router.service.repository();
        let scene = repo.get_scene(&scene_id).await.unwrap();
        let model_run_id = if legacy_padding {
            padded_run(&owner_run)
        } else {
            owner_run.clone()
        };
        let (owner, other) = (owner_run.clone(), other_run.clone());

        // Attach both run slots to the existing scene and seed the linked
        // provider outputs. Publication still goes through the MCP tool.
        repo.pool()
            .write(move |conn| {
                let tx = conn.transaction()?;
                tx.execute(
                    "UPDATE authoring_run_scene SET scene_id = ?1 WHERE authoring_run_id IN (?2, ?3)",
                    [&scene.id, &owner, &other],
                )?;
                let now = chrono::Utc::now();
                let created_at = now.timestamp_micros().to_string();
                let expires_at = (now + chrono::Duration::hours(1)).timestamp_micros().to_string();
                for (generation, parent, call, tokens, prose, hash) in [
                    (
                        PARENT_GENERATION_ID,
                        None,
                        "model_call:bridge_parent",
                        17,
                        "Mara paused.",
                        "ceb8993e86e3216b8e07081ecf415c25ddbd743b407b01d510165d42427c87f2",
                    ),
                    (
                        GENERATION_ID,
                        Some(PARENT_GENERATION_ID),
                        "model_call:bridge_continuation",
                        23,
                        COMMITTED_PROSE,
                        "544cfdbf64a050b4189651452f51532c749c36984bde9dd8a910463089080171",
                    ),
                ] {
                    let call_payload = json!({
                        "id": call,
                        "project_id": scene.project_id,
                        "run_id": model_run_id,
                        "route": "draft",
                        "model_name": "fixture-agent",
                        "outcome": "complete",
                        "usage": {"input_tokens": tokens, "output_tokens": 5},
                        "elapsed_ms": 1,
                        "recorded_at": now.to_rfc3339()
                    });
                    tx.execute(
                        "INSERT INTO model_call (id, project_id, run_id, route, recorded_at, payload)
                         VALUES (?1, ?2, ?3, 'draft', ?4, ?5)",
                        [call, &scene.project_id, &model_run_id, &created_at, &call_payload.to_string()],
                    )?;
                    let calls = json!([call]).to_string();
                    tx.execute(
                        "INSERT INTO generation_receipt
                         (id, project_id, branch_id, run_id, scene_id, route, agent_id, rating,
                          output_text, output_sha256, created_at, expires_at, parent_generation_id,
                          model_call_ids)
                         VALUES (?1, ?2, ?3, ?4, ?5, 'draft', 'fixture-agent', 'general',
                                 ?6, ?7, ?8, ?9, ?10, ?11)",
                        [
                            Some(generation), Some(&scene.project_id), Some(&scene.branch_id),
                            Some(&model_run_id), Some(&scene.id), Some(prose), Some(hash), Some(&created_at),
                            Some(&expires_at), parent, Some(&calls),
                        ],
                    )?;
                }
                tx.commit()
            })
            .await
            .unwrap();

        let payload = json!({
            "project_id": project_id,
            "scene_id": scene_id,
            "expected_scene_version": 1,
            "run_id": owner_run,
            "expected_phase": "draft_saved",
            "idempotency_key": KEY,
            "generation_receipt": GENERATION_ID,
            "full_text": COMMITTED_PROSE,
            "summary": "Mara pauses at the bridge.",
            "content_rating": "general",
            "authorship": "assistant",
            "continuity": {
                "canonical_facts": [{
                    "subject_table": "project",
                    "predicate": "bridge_gate",
                    "value_text": "open",
                    "value_kind": "string"
                }]
            },
            "beat_annotations": [{"beat_type": "approach", "summary": "Mara pauses."}],
            "chapter_summary": {
                "summary": "Mara approaches the bridge.",
                "key_events": [],
                "character_changes": [],
                "relationship_shifts": [],
                "arc_advances": [],
                "promise_events": []
            }
        });
        (router, payload, other_run)
    }

    async fn commit_state(router: &ToolRouter) -> Vec<(&'static str, Vec<Vec<String>>)> {
        let path = router.service.repository().pool().db_path();
        SqlitePool::open(path)
            .await
            .unwrap()
            .read(|conn| {
                // Include row contents to catch replacements, alongside insertions
                // and deletions, in this otherwise empty disposable workspace.
                [
                    "scene",
                    "scene_version",
                    "canonical_fact",
                    "scene_beat_annotation",
                    "chapter_summary",
                    "writer_position",
                    "scene_commit_receipt",
                    "scene_commit_handoff",
                    "generation_receipt",
                    "model_call",
                    "authoring_run",
                    "authoring_run_chapter",
                    "authoring_run_scene",
                    "authoring_scene_revision",
                    "authoring_scene_replacement_clock",
                    "session_activity",
                ]
                .into_iter()
                .map(|table| {
                    let mut statement =
                        conn.prepare(&format!("SELECT * FROM {table} ORDER BY rowid"))?;
                    let column_count = statement.column_count();
                    let rows = statement
                        .query_map([], |row| {
                            (0..column_count)
                                .map(|column| Ok(format!("{:?}", row.get_ref(column)?)))
                                .collect()
                        })?
                        .collect::<Result<_, _>>()?;
                    Ok((table, rows))
                })
                .collect()
            })
            .await
            .unwrap()
    }

    async fn assert_commit_and_replay(
        router: &ToolRouter,
        payload: &Value,
        owner: &str,
        other: &str,
        model_run_id: &str,
    ) {
        let committed = invoke_json(router, "commit_scene", payload.clone()).await;
        let output: CommitSceneOutput = serde_json::from_value(committed.clone()).unwrap();
        let scene_id = payload["scene_id"].as_str().unwrap();
        assert_eq!(output.scene_id, scene_id);
        assert_eq!((output.blocking_count, output.version_number), (0, 2));
        assert!(!output.dry_run && !output.idempotent_replay);
        assert_eq!(output.applied.canonical_fact_ids.len(), 1);
        assert_eq!(output.beat_count, 1);
        assert!(output.chapter_summary_saved);

        let repo = router.service.repository();
        let scene = repo.get_scene(scene_id).await.unwrap();
        assert_eq!(scene.full_text, COMMITTED_PROSE);
        assert_eq!(scene.draft_origin.as_deref(), Some("agent:fixture-agent"));
        let versions = repo.list_scene_versions(scene_id).await.unwrap();
        assert_eq!(versions.len(), 1);
        assert_eq!(versions[0].full_text, ORIGINAL_PROSE);
        let (_, receipt) = repo.find_scene_commit_receipt(KEY).await.unwrap().unwrap();
        assert_eq!(serde_json::from_str::<Value>(&receipt).unwrap(), committed);

        for (run_id, phase) in [(owner, "beats_annotated"), (other, "draft_saved")] {
            let (_, _, scenes, _) = repo.get_authoring_run(run_id).await.unwrap().unwrap();
            assert_eq!(scenes[0].phase, phase);
            assert_eq!(scenes[0].scene_id.as_deref(), Some(scene_id));
        }
        let usage = invoke_json(
            router,
            "get_model_usage",
            json!({"project_id": scene.project_id, "scene_id": scene_id, "run_id": model_run_id}),
        )
        .await;
        assert_eq!(usage["total_calls"], 2);
        assert_eq!(usage["known_input_tokens"], 40);
        let mut calls: Vec<_> = usage["calls"]
            .as_array()
            .unwrap()
            .iter()
            .map(|call| {
                assert_eq!(call["scene_id"], scene_id);
                assert_eq!(call["run_id"], model_run_id);
                call["id"].as_str().unwrap()
            })
            .collect();
        calls.sort_unstable();
        assert_eq!(
            calls,
            ["model_call:bridge_continuation", "model_call:bridge_parent"]
        );

        for generation in [GENERATION_ID, PARENT_GENERATION_ID] {
            let receipt = repo
                .get_generation_receipt(generation)
                .await
                .unwrap()
                .unwrap();
            assert_eq!(receipt.run_id.as_deref(), Some(model_run_id));
            assert_eq!(receipt.scene_id.as_deref(), Some(scene_id));
            assert_eq!(
                receipt.claimed_scene_key,
                Some(format!("{}|1|1|1", scene.project_id))
            );
        }

        let after_commit = commit_state(router).await;
        let replay = invoke_json(router, "commit_scene", payload.clone()).await;
        let mut expected_replay = committed;
        expected_replay["idempotent_replay"] = json!(true);
        assert_eq!(replay, expected_replay);
        assert_eq!(commit_state(router).await, after_commit);
    }

    async fn assert_commit_refused(router: &ToolRouter, payload: &Value, message: &str) {
        let before = commit_state(router).await;
        let refusal = router
            .call_tool("commit_scene", payload.as_object())
            .await
            .unwrap();
        assert_eq!(refusal.is_error, Some(true));
        assert!(
            format!("{:?}", refusal.content).contains(message),
            "{refusal:?}"
        );
        assert_eq!(commit_state(router).await, before);
    }

    #[tokio::test(flavor = "current_thread")]
    async fn commit_claims_linked_generation_for_a_padded_run_id() {
        let (router, mut payload, other) = commit_fixture(false).await;
        let owner = payload["run_id"].as_str().unwrap().to_owned();
        payload["run_id"] = json!(padded_run(&owner));
        assert_commit_and_replay(&router, &payload, &owner, &other, &owner).await;

        payload["run_id"] = json!(owner);
        assert_commit_refused(&router, &payload, "different commit payload").await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn commit_accepts_an_exact_legacy_padded_generation_run_scope() {
        let (router, mut payload, other) = commit_fixture(true).await;
        let owner = payload["run_id"].as_str().unwrap().to_owned();
        assert_commit_refused(&router, &payload, "different scene scope").await;

        let padded = padded_run(&owner);
        payload["run_id"] = json!(padded);
        assert_commit_and_replay(&router, &payload, &owner, &other, &padded).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn commit_rejects_a_different_run_and_releases_the_key() {
        let (router, mut payload, other) = commit_fixture(false).await;
        let owner = payload["run_id"].as_str().unwrap().to_owned();
        payload["run_id"] = json!(padded_run(&other));
        for _ in 0..2 {
            assert_commit_refused(&router, &payload, "different scene scope").await;
        }

        let mut blank = payload.clone();
        blank["run_id"] = json!(" \t ");
        blank.as_object_mut().unwrap().remove("expected_phase");
        assert_commit_refused(&router, &blank, "different scene scope").await;

        payload["run_id"] = json!(owner);
        assert_commit_and_replay(&router, &payload, &owner, &other, &owner).await;
    }

    #[tokio::test(flavor = "current_thread")]
    async fn commit_rejects_mixed_generation_run_owners() {
        let (router, mut payload, other) = commit_fixture(false).await;
        let owner = payload["run_id"].as_str().unwrap().to_owned();
        payload["run_id"] = json!(padded_run(&owner));
        router
            .service
            .repository()
            .pool()
            .write(move |conn| {
                conn.execute(
                    "UPDATE generation_receipt SET run_id = ?1 WHERE id = ?2",
                    [&other, PARENT_GENERATION_ID],
                )
            })
            .await
            .unwrap();

        assert_commit_refused(&router, &payload, "different generation scope").await;
    }
}
