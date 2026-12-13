use super::*;

#[test]
fn session_serialization_is_enabled_for_mutating_tools() {
    assert!(tool_requires_session_serialization("save_scene_draft"));
    assert!(tool_requires_session_serialization("commit_scene_changes"));
    assert!(!tool_requires_session_serialization("get_writer_state"));
    assert!(!tool_requires_session_serialization("get_scene_context"));
    assert!(!tool_requires_session_serialization("list_skills"));
    assert!(!tool_requires_session_serialization("get_skill"));
    assert!(!tool_requires_session_serialization("get_reference"));
}

#[test]
fn serialization_scope_uses_global_only_for_process_wide_tools() {
    assert!(tool_requires_global_serialization("create_project"));
    assert!(tool_requires_global_serialization("configure_agents"));
    assert!(tool_requires_global_serialization("init_grok_skills"));
    assert!(!tool_requires_global_serialization("test_agent"));
    assert!(!tool_requires_global_serialization("continue_generation"));
    assert!(!tool_requires_global_serialization("revise_generation"));
    assert!(!tool_requires_global_serialization("save_scene_draft"));
    assert!(!tool_requires_global_serialization("record_note"));

    for name in static_tool_names() {
        if tool_requires_global_serialization(name) {
            assert!(
                tool_requires_session_serialization(name),
                "global serialization tool `{name}` must not also appear in the no-serialization list"
            );
        }
    }
}

#[tokio::test(flavor = "current_thread")]
async fn project_scoped_serialization_allows_different_projects_to_lock_independently() {
    let router = router().await;

    let first = router
        .lock_tool_scope(ToolSerializationScope::Project("project:first".to_string()))
        .await;
    let second = timeout(
        Duration::from_millis(100),
        router.lock_tool_scope(ToolSerializationScope::Project(
            "project:second".to_string(),
        )),
    )
    .await;
    assert!(
        second.is_ok(),
        "different projects should not share a mutation lock"
    );

    drop(second);
    drop(first);
}

#[tokio::test(flavor = "current_thread")]
async fn project_scoped_serialization_queues_same_project_mutations() {
    let router = router().await;

    let first = router
        .lock_tool_scope(ToolSerializationScope::Project("project:same".to_string()))
        .await;
    let second = timeout(
        Duration::from_millis(50),
        router.lock_tool_scope(ToolSerializationScope::Project("project:same".to_string())),
    )
    .await;
    assert!(
        second.is_err(),
        "same-project mutations must still serialize"
    );

    drop(first);
    let second = timeout(
        Duration::from_millis(100),
        router.lock_tool_scope(ToolSerializationScope::Project("project:same".to_string())),
    )
    .await;
    assert!(second.is_ok(), "same-project lock should release");
}

#[tokio::test(flavor = "current_thread")]
async fn global_serialization_blocks_project_mutations() {
    let router = router().await;

    let global = router.lock_tool_scope(ToolSerializationScope::Global).await;
    let project = timeout(
        Duration::from_millis(50),
        router.lock_tool_scope(ToolSerializationScope::Project("project:first".to_string())),
    )
    .await;
    assert!(project.is_err(), "global lock must block project writes");

    drop(global);
    let project = timeout(
        Duration::from_millis(100),
        router.lock_tool_scope(ToolSerializationScope::Project("project:first".to_string())),
    )
    .await;
    assert!(
        project.is_ok(),
        "project lock should proceed after global release"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn concurrent_save_scene_draft_calls_complete_without_hanging() {
    let router = router().await;
    let project = router
        .service
        .create_project(CreateProjectInput {
            name: "Concurrent Save Scene Draft".to_string(),
            project_type: "novel".to_string(),
            genre: "fantasy".to_string(),
            reader_contract: ReaderContract {
                promise: "Concurrent scene saves should queue, not hang.".to_string(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .expect("project");

    for scene_order in 1..=3 {
        router
            .service
            .save_scene_draft(SaveSceneDraftInput {
                project_id: project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order,
                full_text: format!("Scene {scene_order} baseline."),
                summary: format!("Baseline summary {scene_order}."),
                content_rating: ContentRating::Teen,
                tone: Some("grounded".to_string()),
                source_path: None,
                generation_id: None,
                ..Default::default()
            })
            .await
            .expect("seed scene");
    }

    let temp = tempdir().expect("temp dir");
    let chapter_path = temp.path().join("ch26_signal_and_noise.md");
    std::fs::write(&chapter_path, "placeholder chapter source").expect("write chapter file");
    let chapter_path = chapter_path.display().to_string();

    let save_call = |router: ToolRouter, scene_order: i32| {
        let project_id = project.project_id.clone();
        let chapter_path = chapter_path.clone();
        async move {
            let args = serde_json::to_value(SaveSceneDraftInput {
                project_id,
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order,
                full_text: format!("Scene {scene_order} updated from concurrent tool call."),
                summary: format!("Concurrent summary {scene_order}."),
                content_rating: ContentRating::Teen,
                tone: Some("grounded".to_string()),
                source_path: Some(chapter_path),
                generation_id: None,
                ..Default::default()
            })
            .expect("save args");
            let args = args.as_object().cloned().expect("save args object");
            let result = router
                .call_tool("save_scene_draft", Some(&args))
                .await
                .expect("save scene draft");
            let payload = structured_json(result);
            payload["status"].as_str().expect("save status").to_string()
        }
    };

    let joined = timeout(Duration::from_secs(5), async {
        tokio::join!(
            save_call(router.clone(), 1),
            save_call(router.clone(), 2),
            save_call(router.clone(), 3)
        )
    })
    .await
    .expect("concurrent save_scene_draft calls should not hang");

    assert_eq!(joined.0, "updated");
    assert_eq!(joined.1, "updated");
    assert_eq!(joined.2, "updated");
}

#[tokio::test(flavor = "current_thread")]
async fn transports_share_one_serialization_state_per_workspace() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("spindle.db");
    let pool = SqlitePool::open(&db_path).await.expect("open sqlite pool");
    let service = crate::build_service(pool, dir.path(), None);

    let stdio_server = crate::server::SpindleMcpServer::new(service.clone());
    let http_state = crate::http::HttpState::new(service.clone());
    let console_router = ToolRouter::with_tool_profile_and_serialization(
        service.clone(),
        None,
        Arc::new(ToolSerializationState::default()),
    );

    assert!(
        Arc::ptr_eq(
            stdio_server.serialization_state(),
            http_state.serialization_state()
        ),
        "stdio server and HTTP state must share one ToolSerializationState"
    );
    assert!(
        Arc::ptr_eq(
            stdio_server.serialization_state(),
            console_router.serialization_state()
        ),
        "console router must share the workspace ToolSerializationState"
    );

    let guard = console_router
        .lock_tool_scope(ToolSerializationScope::Project(
            "project:shared".to_string(),
        ))
        .await;
    assert!(
        !console_router
            .scope_is_free(&ToolSerializationScope::Project(
                "project:shared".to_string()
            ))
            .await
    );
    let second_router = ToolRouter::with_tool_profile_and_serialization(
        service,
        None,
        http_state.serialization_state().clone(),
    );
    let blocked = timeout(
        Duration::from_millis(50),
        second_router.lock_tool_scope(ToolSerializationScope::Project(
            "project:shared".to_string(),
        )),
    )
    .await;
    assert!(
        blocked.is_err(),
        "mutation on HTTP transport must contend on lock held by stdio/console transport"
    );
    drop(guard);
}

#[tokio::test(flavor = "current_thread")]
async fn secondary_session_activates_and_reads_approved_scene_while_writer_is_locked() {
    let writer = router().await;
    let project_id = prepare_run_project(&writer, "Draft in flight").await;
    let main_branch_id = writer
        .default_branch_id_for_project(&project_id)
        .await
        .unwrap();
    let other_project_id = prepare_run_project(&writer, "Separate project").await;
    let other_branch_id = writer
        .default_branch_id_for_project(&other_project_id)
        .await
        .unwrap();

    let location = serde_json::json!({
        "project_id": project_id, "name": "Ferry landing", "kind": "exterior",
        "summary": "A tide clock hangs above the ferry landing."
    });
    let location = structured_json(
        writer
            .call_tool("create_location", location.as_object())
            .await
            .unwrap(),
    );

    let incumbent = "Ana hid a brass key inside the tide clock.";
    let save = serde_json::json!({
        "project_id": project_id, "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": incumbent, "summary": "Ana hides a key.", "content_rating": "general",
        "location_id": location["location_id"]
    });
    let incumbent_save = structured_json(
        writer
            .call_tool("save_scene_draft", save.as_object())
            .await
            .expect("seed the incumbent draft"),
    );
    let branch_id = writer
        .service()
        .repository()
        .create_branch(&project_id, &main_branch_id, "Alternate", "revision", None)
        .await
        .expect("create a branch distinct from the project's default")
        .id;

    let mut request = serde_json::json!({
        "project_id": project_id, "branch_id": branch_id, "book_number": 1,
        "chapter_number": 1, "scene_order": 1, "intent": "revise"
    });
    let preflight = writer
        .call_tool("prepare_scene", request.as_object())
        .await
        .expect("prepare the incumbent draft");
    assert_eq!(preflight.is_error, Some(false), "{preflight:?}");
    let preflight = structured_json(preflight);
    assert_eq!(preflight["existing_prose"], incumbent);
    request["approved_context"] = serde_json::json!({
        "expected_preparation_id": preflight["preparation_id"],
        "expected_context_revision_token": preflight["context_revision_token"],
        "max_content_rating": "general"
    });

    let listener = crate::internal_listener::spawn_internal_listener(writer.service().clone())
        .await
        .expect("spawn the writer's workspace listener");
    let secondary = McpHarnessClient::connect(&TransportConfig::Http {
        url: format!("http://{}/mcp?profile=workflow-write", listener.addr()),
    })
    .await
    .expect("connect a separate MCP session without an internal token");

    let guard = writer
        .lock_tool_scope(ToolSerializationScope::Project(project_id.clone()))
        .await;
    let selection = serde_json::json!({"project_id": project_id, "branch_id": branch_id});
    let active: SetActiveProjectOutput = timeout(
        Duration::from_secs(2),
        secondary.call_tool("set_active_project", &selection),
    )
    .await
    .expect("session activation must finish while the writer holds the project lock")
    .expect("activate the requested project and branch");
    assert_eq!(active.project_id, project_id);
    assert_eq!(active.branch_id, branch_id);

    let wrong_branch = serde_json::json!({"project_id": project_id, "branch_id": other_branch_id});
    let denied = timeout(
        Duration::from_secs(2),
        secondary.call_tool::<_, Value>("set_active_project", &wrong_branch),
    )
    .await
    .expect("branch ownership validation must finish while the writer holds the lock")
    .expect_err("another project's branch must be rejected");
    assert!(denied.to_string().contains("branch does not belong"));

    let exact: Value = timeout(
        Duration::from_secs(2),
        secondary.call_tool("prepare_scene", &request),
    )
    .await
    .expect("guarded scene preparation must finish while the writer holds the project lock")
    .expect("read the exact approved scene after activation");
    assert_eq!(exact["preparation_id"], preflight["preparation_id"]);
    assert_eq!(
        exact["context_revision_token"],
        preflight["context_revision_token"]
    );
    assert_eq!(exact["existing_prose"], incumbent);

    // The rejected activation must leave the secondary's defaults intact.
    request.as_object_mut().unwrap().remove("project_id");
    request.as_object_mut().unwrap().remove("branch_id");
    let defaulted: Value = timeout(
        Duration::from_secs(2),
        secondary.call_tool("prepare_scene", &request),
    )
    .await
    .expect("guarded read with session defaults must finish while the writer holds the lock")
    .expect("use the activated project and branch as defaults");
    assert_eq!(defaulted["project_id"], project_id);
    assert_eq!(defaulted["branch_id"], branch_id);
    assert_eq!(defaulted["preparation_id"], preflight["preparation_id"]);
    assert_eq!(
        writer
            .session_context
            .read()
            .await
            .active_project_id
            .as_deref(),
        Some(other_project_id.as_str()),
        "the secondary must leave the writer's session selection unchanged"
    );

    // A tool that writes manuscript data still contends, even when it gets its
    // project from the newly activated session.
    let mutation = serde_json::json!({
        "book_number": 1, "chapter_number": 1, "scene_order": 1,
        "full_text": "Ana kept the brass key.", "summary": "Ana keeps the key.",
        "content_rating": "general"
    });
    let write = secondary.call_tool::<_, Value>("save_scene_draft", &mutation);
    tokio::pin!(write);
    assert!(
        timeout(Duration::from_millis(150), &mut write)
            .await
            .is_err(),
        "the secondary's write must wait for the writer to release the project lock"
    );
    drop(guard);
    let saved = timeout(Duration::from_secs(2), write)
        .await
        .expect("write must proceed after the writer releases the project lock")
        .expect("save the draft in the activated project");
    assert_eq!(saved["scene_id"], incumbent_save["scene_id"]);
    assert_eq!(
        writer
            .default_branch_id_for_project(&project_id)
            .await
            .unwrap(),
        main_branch_id,
        "session activation must leave the project's persisted active branch unchanged"
    );
    listener.shutdown();
}

#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn internal_call_token_allows_reentrant_dispatch_while_blocking_external_callers() {
    let dir = tempdir().expect("tempdir");
    let db_path = dir.path().join("spindle.db");
    let pool = SqlitePool::open(&db_path).await.expect("open sqlite pool");
    let service = crate::build_service(pool, dir.path(), None);
    let router = ToolRouter::with_tool_profile_and_serialization(
        service.clone(),
        None,
        ToolSerializationState::for_service(&service),
    );

    let project_id = prepare_run_project(&router, "Reentrant Lock Test").await;

    let listener = crate::internal_listener::spawn_internal_listener(service.clone())
        .await
        .expect("spawn internal listener");
    let addr = listener.addr();

    // Hold the outer project lock (as `authoring_execute_next` does) and
    // issue an internal call token for `project_id`.
    let outer_guard = router
        .lock_tool_scope(ToolSerializationScope::Project(project_id.clone()))
        .await;
    let token_guard = router
        .serialization_state()
        .issue_internal_token(ToolSerializationScope::Project(project_id.clone()));

    // (1) Internal dispatch carrying `?internal_token=...` succeeds without deadlocking!
    let internal_url = format!("http://{addr}/mcp?internal_token={}", token_guard.token());
    let internal_client = McpHarnessClient::connect(&TransportConfig::Http { url: internal_url })
        .await
        .expect("connect internal client");
    let reentrant_res = timeout(
        Duration::from_secs(2),
        internal_client.create_save_point(&CreateSavePointInput {
            project_id: project_id.clone(),
            name: "reentrant-checkpoint".to_string(),
            description: Some(
                "Dispatched over internal listener while project lock held".to_string(),
            ),
        }),
    )
    .await
    .expect("internal dispatch with valid token must not deadlock")
    .expect("create_save_point via internal token must succeed");
    assert!(!reentrant_res.save_point_id.is_empty());

    // (2) A tokenless HTTP caller gets the model-facing startup profile: it
    // cannot discover or call the out-of-profile create_save_point tool.
    let external_url = format!("http://{addr}/mcp");
    let external_client = McpHarnessClient::connect(&TransportConfig::Http { url: external_url })
        .await
        .expect("connect external client");
    let external_tools = timeout(Duration::from_secs(20), external_client.list_all_tools())
        .await
        .unwrap()
        .unwrap();
    let external_names: std::collections::BTreeSet<_> = external_tools
        .iter()
        .map(|tool| tool.name.as_ref())
        .collect();
    let workflow = spindle_adapters::guidance::list_profiles()
        .iter()
        .find(|profile| profile.name == "workflow-write")
        .unwrap();
    assert_eq!(
        external_names,
        workflow.tools.iter().copied().collect(),
        "tokenless HTTP client must see the startup workflow-write profile"
    );
    assert!(!external_names.contains("create_save_point"));
    let denied = timeout(
        Duration::from_millis(150),
        external_client.call_tool::<_, serde_json::Value>(
            "create_save_point",
            &serde_json::json!({
                "project_id": project_id.clone(),
                "name": "external-checkpoint",
                "description": "External call without token"
            }),
        ),
    )
    .await
    .expect("out-of-profile call must be denied, not blocked");
    let denied = denied.expect_err("tokenless caller is denied");
    assert!(
        format!("{denied:#}").contains("unknown tool"),
        "tokenless out-of-profile call must be an unknown tool: {denied:#}"
    );

    // A profile-visible mutation still contends on the held project lock.
    let blocked_external = timeout(
        Duration::from_millis(150),
        external_client.call_tool::<_, serde_json::Value>(
            "save_scene_draft",
            &serde_json::json!({
                "project_id": project_id.clone(),
                "book_number": 1,
                "chapter_number": 1,
                "scene_order": 1,
                "full_text": "The lock must hold.",
                "summary": "Lock check."
            }),
        ),
    )
    .await;
    assert!(
        blocked_external.is_err(),
        "external HTTP caller must block on the held project lock for an in-profile mutation"
    );

    // (3) Dropping the token guard invalidates the token immediately.
    let expired_token = token_guard.token().to_string();
    drop(token_guard);
    let expired_call = timeout(
        Duration::from_millis(100),
        router.call_tool_with_internal_token(
            "create_save_point",
            Some(
                serde_json::json!({
                    "project_id": project_id,
                    "name": "expired-token-checkpoint",
                    "description": "Call with expired token"
                })
                .as_object()
                .unwrap(),
            ),
            Some(&expired_token),
        ),
    )
    .await;
    assert!(
        expired_call.is_err(),
        "dropped internal token must no longer bypass project lock"
    );

    drop(outer_guard);
    listener.shutdown();
}

#[tokio::test(flavor = "current_thread")]
async fn history_tools_dispatch_and_reject_checkpoint_undo() {
    let router = router().await;
    let project = structured_json(
        router
            .call_tool(
                "create_project",
                Some(
                    serde_json::json!({
                        "name": "History Router",
                        "project_type": "novel",
                        "genre": "fantasy",
                        "reader_contract": {"promise": "History test"}
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    let project_id = project["project_id"].as_str().unwrap().to_string();
    let save_point = structured_json(
        router
            .call_tool(
                "create_save_point",
                Some(
                    serde_json::json!({
                        "project_id": project_id,
                        "name": "history snapshot"
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    let save_point_id = save_point["save_point_id"].as_str().unwrap().to_string();

    let changes = structured_json(
        router
            .call_tool(
                "list_changes",
                Some(
                    serde_json::json!({
                        "project_id": project_id,
                        "kind": "branch_checkpoint"
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    assert!(!changes["changes"].as_array().unwrap().is_empty());

    let undo = router
        .call_tool(
            "undo_change",
            Some(
                serde_json::json!({
                    "project_id": project_id,
                    "operation_id": format!("save_point:{save_point_id}"),
                    "expected_head": save_point_id,
                    "dry_run": true
                })
                .as_object()
                .unwrap(),
            ),
        )
        .await
        .unwrap();
    assert_eq!(undo.is_error, Some(true));
    assert!(
        format!("{:?}", undo.content).contains("checkpoint_only"),
        "unexpected undo response: {undo:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn canonical_batch_creates_dispatch_and_alias_still_works() {
    let router = router().await;
    let project_id = prepare_run_project(&router, "Batch Router").await;

    let created = structured_json(
        router
            .call_tool(
                "create_terms",
                Some(
                    serde_json::json!({
                        "project_id": project_id,
                        "items": [
                            {"term_text": "Aether", "definition": "The upper air."},
                            {"term_text": "Ley line", "definition": "A current of power."}
                        ]
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    assert_eq!(created["created"], 2);
    assert_eq!(created["term_ids"].as_array().unwrap().len(), 2);

    let dry = structured_json(
        router
            .call_tool(
                "create_terms",
                Some(
                    serde_json::json!({
                        "project_id": project_id,
                        "items": [{"term_text": "Dry", "definition": "Not written."}],
                        "dry_run": true
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    assert_eq!(dry["created"], 0);
    assert_eq!(dry["dry_run"], true);

    let alias = structured_json(
        router
            .call_tool(
                "batch_create_terms",
                Some(
                    serde_json::json!({
                        "project_id": project_id,
                        "items": [{"term_text": "Alias", "definition": "Via the old name."}]
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    assert_eq!(alias["created"], 1);
}

#[tokio::test(flavor = "current_thread")]
async fn typed_updates_resolve_target_project_and_lock_without_project_id() {
    let router = router().await;
    let p1 = prepare_run_project(&router, "Typed Target One").await;
    let _p2 = prepare_run_project(&router, "Typed Target Two").await;

    let character = structured_json(
        router
            .call_tool(
                "create_character",
                Some(
                    serde_json::json!({
                        "project_id": p1,
                        "name": "Mira",
                        "summary": "A courier.",
                        "role": "supporting"
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    let location = structured_json(
        router
            .call_tool(
                "create_location",
                Some(
                    serde_json::json!({
                        "project_id": p1,
                        "name": "Old Harbor",
                        "kind": "port",
                        "summary": "A working harbor."
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    let conflict = structured_json(
        router
            .call_tool(
                "create_conflict",
                Some(
                    serde_json::json!({
                        "project_id": p1,
                        "name": "The blocked ford",
                        "conflict_type": "external",
                        "stakes": "The company cannot cross."
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    let arc = structured_json(
        router
            .call_tool(
                "create_character_arc",
                Some(
                    serde_json::json!({
                        "project_id": p1,
                        "character_id": character["character_id"],
                        "arc_type": "positive",
                        "starting_state": "Cautious",
                        "ending_state": "Trusting",
                        "thematic_purpose": "Trust is earned."
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );

    let cases = [
        (
            "update_character",
            serde_json::json!({"character_id": character["character_id"], "summary": "Updated."}),
        ),
        (
            "update_location",
            serde_json::json!({"location_id": location["location_id"], "kind": "ruined port"}),
        ),
        (
            "update_conflict",
            serde_json::json!({"conflict_id": conflict["conflict_id"], "stakes": "Higher stakes."}),
        ),
        (
            "update_character_arc",
            serde_json::json!({"character_arc_id": arc["character_arc_id"], "status": "active"}),
        ),
    ];
    for (tool, args) in cases {
        let scope = router
            .tool_serialization_scope(tool, args.as_object().unwrap())
            .await
            .unwrap();
        assert!(
            matches!(scope, Some(ToolSerializationScope::Project(ref project)) if project == &p1),
            "{tool} must lock the target project, got {scope:?}"
        );
        let updated = router
            .call_tool(tool, args.as_object())
            .await
            .unwrap_or_else(|error| panic!("{tool} failed: {error:#}"));
        assert_ne!(updated.is_error, Some(true), "{tool}: {updated:?}");
    }

    let entity = structured_json(
        router
            .call_tool(
                "get_entity",
                Some(
                    serde_json::json!({
                        "project_id": p1,
                        "table": "character",
                        "entity_id": character["character_id"]
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .unwrap(),
    );
    assert!(
        serde_json::to_string(&entity).unwrap().contains("Updated."),
        "typed character update did not persist: {entity:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn update_entity_locks_resolved_project_id_when_project_id_omitted() {
    let router = router().await;
    let p1 = prepare_run_project(&router, "Project One").await;

    let character = structured_json(
        router
            .call_tool(
                "create_character",
                Some(
                    serde_json::json!({
                        "project_id": p1,
                        "name": "Mira",
                        "summary": "Protagonist of Project One",
                        "role": "protagonist"
                    })
                    .as_object()
                    .unwrap(),
                ),
            )
            .await
            .expect("create character"),
    );
    let character_id = character["character_id"].as_str().unwrap().to_string();

    // Create a second project so it becomes the active session project.
    let p2 = prepare_run_project(&router, "Project Two").await;
    assert_ne!(p1, p2);

    // Resolve arguments + serialization scope for `update_entity` with only `entity_id`.
    let raw_args = serde_json::json!({
        "entity_id": character_id,
        "updates": { "summary": "Updated bio" }
    });
    let resolved = router
        .resolve_arguments("update_entity", Some(raw_args.as_object().unwrap()))
        .await
        .expect("resolve_arguments for update_entity");
    let scope = router
        .tool_serialization_scope("update_entity", &resolved)
        .await
        .expect("tool_serialization_scope for update_entity");
    assert_eq!(
        scope,
        Some(ToolSerializationScope::Project(p1.clone())),
        "update_entity must lock the entity's owning project ({p1}), not the entity_id ({character_id}) or active session project ({p2})"
    );
}
