use super::*;

#[tokio::test]
async fn compile_manuscript_tool_reads_chapters_and_flags_undrafted_scenes() {
    let router = router().await;

    let create_project_args = serde_json::to_value(CreateProjectInput {
        name: "Compile MCP".to_string(),
        project_type: "novel".to_string(),
        genre: "fantasy".to_string(),
        reader_contract: ReaderContract {
            promise: "read so far".to_string(),
            style_notes: vec![],
            boundaries: vec![],
        },
    })
    .expect("create project args");
    let create_project_args = create_project_args
        .as_object()
        .cloned()
        .expect("create project object");
    let project: CreateProjectOutput = serde_json::from_value(structured_json(
        router
            .call_tool("create_project", Some(&create_project_args))
            .await
            .expect("create project"),
    ))
    .expect("project output");

    // One committed scene in chapter 1.
    let save_args = serde_json::to_value(SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "The tool assembles this prose.".to_string(),
        summary: "s".to_string(),
        content_rating: ContentRating::General,
        tone: None,
        source_path: None,
        generation_id: None,
        ..Default::default()
    })
    .expect("save args");
    let save_args = save_args.as_object().cloned().expect("save args object");
    router
        .call_tool("save_scene_draft", Some(&save_args))
        .await
        .expect("save scene draft");

    // Chapter 2 has a plan with an undrafted second scene.
    let plan_args = serde_json::to_value(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 2,
        pov_character_id: None,
        synopsis: "planned".to_string(),
        target_theme_ids: vec![],
        target_conflict_ids: vec![],
        target_plot_line_ids: vec![],
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "undrafted".to_string(),
            purpose: "establishing".to_string(),
            ..Default::default()
        }],
    })
    .expect("plan args");
    let plan_args = plan_args.as_object().cloned().expect("plan args object");
    router
        .call_tool("plan_chapter", Some(&plan_args))
        .await
        .expect("plan chapter");

    let compile_args = serde_json::to_value(CompileManuscriptInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        start_chapter: None,
        end_chapter: None,
        write_to_workspace: false,
    })
    .expect("compile args");
    let compile_args = compile_args
        .as_object()
        .cloned()
        .expect("compile args object");
    let out: CompileManuscriptOutput = serde_json::from_value(structured_json(
        router
            .call_tool("compile_manuscript", Some(&compile_args))
            .await
            .expect("compile manuscript"),
    ))
    .expect("compile output");

    assert_eq!(out.scene_count, 1);
    assert!(out.markdown.contains("The tool assembles this prose."));
    assert!(out.markdown.contains("> [scene 2.1 not yet drafted]"));
    assert_eq!(out.missing_scenes, vec!["2.1".to_string()]);
}

#[tokio::test]
async fn export_recap_tool_folds_summary_end_to_end() {
    let router = router().await;

    let create_project_args = serde_json::to_value(CreateProjectInput {
        name: "Recap MCP".to_string(),
        project_type: "novel".to_string(),
        genre: "fantasy".to_string(),
        reader_contract: ReaderContract {
            promise: "read so far".to_string(),
            style_notes: vec![],
            boundaries: vec![],
        },
    })
    .expect("create project args");
    let create_project_args = create_project_args
        .as_object()
        .cloned()
        .expect("create project object");
    let project: CreateProjectOutput = serde_json::from_value(structured_json(
        router
            .call_tool("create_project", Some(&create_project_args))
            .await
            .expect("create project"),
    ))
    .expect("project output");

    let save_summary_args = serde_json::to_value(SaveSummaryInput {
        generated_for_branch: None,
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        entity_type: None,
        entity_id: None,
        summary: "The recap tool folds this chapter.".to_string(),
        key_events: vec![],
        character_changes: vec![],
        relationship_shifts: vec![],
        arc_advances: vec![],
        promise_events: vec![],
    })
    .expect("save summary args");
    let save_summary_args = save_summary_args
        .as_object()
        .cloned()
        .expect("save summary object");
    router
        .call_tool("save_summary", Some(&save_summary_args))
        .await
        .expect("save summary");

    let recap_args = serde_json::to_value(ExportRecapInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        through_chapter: 1,
        write_to_workspace: false,
    })
    .expect("recap args");
    let recap_args = recap_args.as_object().cloned().expect("recap args object");
    let out: ExportRecapOutput = serde_json::from_value(structured_json(
        router
            .call_tool("export_recap", Some(&recap_args))
            .await
            .expect("export recap"),
    ))
    .expect("recap output");

    assert_eq!(out.chapter_count, 1);
    assert!(out.markdown.contains("The recap tool folds this chapter."));
    assert!(out.word_count > 0);
}

#[tokio::test]
async fn export_series_bible_tool_lists_character_end_to_end() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterStatePatch, CharacterVoiceProfileData,
        CreateCharacterInput,
    };
    let router = router().await;

    let create_project_args = serde_json::to_value(CreateProjectInput {
        name: "Bible MCP".to_string(),
        project_type: "novel".to_string(),
        genre: "fantasy".to_string(),
        reader_contract: ReaderContract {
            promise: "series bible".to_string(),
            style_notes: vec![],
            boundaries: vec![],
        },
    })
    .expect("create project args");
    let create_project_args = create_project_args
        .as_object()
        .cloned()
        .expect("create project object");
    let project: CreateProjectOutput = serde_json::from_value(structured_json(
        router
            .call_tool("create_project", Some(&create_project_args))
            .await
            .expect("create project"),
    ))
    .expect("project output");

    let char_args = serde_json::to_value(CreateCharacterInput {
        aliases: Vec::new(),
        project_id: project.project_id.clone(),
        name: "Bellwether".to_string(),
        summary: "The bell-ringer of the keep.".to_string(),
        role: "protagonist".to_string(),
        realm: None,
        voice_profile: CharacterVoiceProfileData {
            tone: None,
            vocabulary: vec![],
            sentence_structure: vec![],
            tics: vec![],
            forbidden_words: vec![],
            example_lines: vec![],
            established_in_scene_id: None,
            updated_at: None,
        },
        emotional_profile: CharacterEmotionalProfileData {
            base_emotions: std::collections::BTreeMap::new(),
            suppressed: vec![],
            triggers: vec![],
            defense_mechanisms: vec![],
            flex_range: None,
        },
        initial_state: Some(CharacterStatePatch {
            emotional_state: std::collections::BTreeMap::new(),
            goals: None,
            status: None,
            notes: None,
            source_summary: None,
        }),
    })
    .expect("char args");
    let char_args = char_args.as_object().cloned().expect("char args object");
    router
        .call_tool("create_character", Some(&char_args))
        .await
        .expect("create character");

    let bible_args = serde_json::to_value(ExportSeriesBibleInput {
        project_id: project.project_id.clone(),
        through: None,
        write_to_workspace: false,
    })
    .expect("bible args");
    let bible_args = bible_args.as_object().cloned().expect("bible args object");
    let out: ExportSeriesBibleOutput = serde_json::from_value(structured_json(
        router
            .call_tool("export_series_bible", Some(&bible_args))
            .await
            .expect("export series bible"),
    ))
    .expect("bible output");

    assert_eq!(out.chapter_count, 1);
    assert!(out.markdown.contains("Bellwether"));
    assert!(out.word_count > 0);
}

#[tokio::test]
async fn book_review_is_limited_to_the_editor_profiles() {
    let mut router = router().await;
    for profile in spindle_adapters::guidance::list_profiles() {
        let allowed = matches!(profile.name, "release" | "full");
        router.tool_profile = Some(profile.name.to_owned());
        assert_eq!(
            router
                .list_tools()
                .iter()
                .any(|tool| tool.name == "prepare_book_review"),
            allowed,
            "{}",
            profile.name,
        );
        assert_eq!(router.has_tool("prepare_book_review"), allowed);
        if !allowed {
            assert_eq!(
                router
                    .call_tool("prepare_book_review", None)
                    .await
                    .unwrap()
                    .is_error,
                Some(true),
            );
        }
    }
}

#[tokio::test]
async fn book_review_pages_bind_real_dispatch_to_one_revision() {
    use serde_json::json;
    let mut router = router().await;
    let project = structured_json(
        router
            .call_tool(
                "create_project",
                json!({
                    "name": "The Crossing", "project_type": "novel", "genre": "mystery",
                    "reader_contract": {"promise": "An earned discovery."},
                })
                .as_object(),
            )
            .await
            .unwrap(),
    );
    let project_id = project["project_id"].as_str().unwrap();
    let scene = |order| {
        json!({
            "project_id": project_id, "book_number": 1, "chapter_number": 1,
            "scene_order": order, "content_rating": "general", "authorship": "assistant",
            "summary": "The ferry returned.",
            "full_text": "Once the ferry came back across the lake, they all stood up at once to get a clearer view of who was on board.",
        })
    };
    structured_json(
        router
            .call_tool("save_scene_draft", scene(1).as_object())
            .await
            .unwrap(),
    );
    let mut input = json!({"project_id":project_id, "book_number":1, "page_size":1});
    router.tool_profile = Some("release".into());
    let review = structured_json(
        router
            .call_tool("prepare_book_review", input.as_object())
            .await
            .unwrap(),
    );
    assert_eq!(review["schema_version"], "spindle.book_review.v1");
    assert_eq!(review["project_id"], project_id);
    assert_eq!(review["book_number"], 1);
    assert_eq!(review["coverage"]["readable_scenes"], 1);
    assert_eq!(review["coverage"]["model_read_chapters"], 0);
    assert_eq!(review["entries"].as_array().unwrap().len(), 1);
    assert!(review["next_continuation"].is_object());
    input["branch_id"] = review["branch_id"].clone();
    input["continuation"] = review["next_continuation"].clone();
    router.tool_profile = Some("full".into());
    let page = structured_json(
        router
            .call_tool("prepare_book_review", input.as_object())
            .await
            .unwrap(),
    );
    assert_eq!(page["source_snapshot_hash"], review["source_snapshot_hash"]);
    assert_ne!(page["entries"], review["entries"]);
    structured_json(
        router
            .call_tool("save_scene_draft", scene(2).as_object())
            .await
            .unwrap(),
    );
    let stale = router
        .call_tool("prepare_book_review", input.as_object())
        .await
        .unwrap();
    assert_eq!(stale.is_error, Some(true));
    assert!(
        serde_json::to_string(&stale)
            .unwrap()
            .contains("continuation is stale")
    );
}

#[tokio::test]
async fn book_review_editor_guidance_matches_discovery_and_can_be_loaded() {
    use serde_json::json;
    let mut router = router().await;
    for profile in ["release", "full", "style"] {
        router.tool_profile = Some(profile.into());
        let skill = structured_json(
            router
                .call_tool("get_skill", json!({"name": "editor"}).as_object())
                .await
                .unwrap(),
        );
        assert!(
            skill["markdown"]
                .as_str()
                .unwrap()
                .contains("editor/book-review")
        );
        let reference = structured_json(
            router
                .call_tool(
                    "get_reference",
                    json!({"name": "editor/book-review"}).as_object(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(reference["covered"], profile != "style", "{profile}");
        assert_eq!(router.has_tool("prepare_book_review"), profile != "style");
        if profile != "style" {
            let guidance = reference["markdown"].as_str().unwrap();
            for field in [
                "prepare_book_review",
                "next_continuation",
                "source_snapshot_hash",
                "workflow-authoring",
                "item.revision",
                "expected_revision",
                "current_source_hash",
                "reviewed_source_hash",
            ] {
                assert!(guidance.contains(field), "{profile} lacks {field}");
            }
        }
    }
}

#[tokio::test]
async fn book_review_reader_actions_belong_to_the_authoring_profile() {
    use serde_json::json;
    let mut router = router().await;
    for profile in ["workflow-authoring", "full", "release", "style"] {
        router.tool_profile = Some(profile.into());
        let guide = structured_json(
            router
                .call_tool(
                    "get_skill",
                    json!({"name": "authoring-supervisor"}).as_object(),
                )
                .await
                .unwrap(),
        );
        let can_decide = matches!(profile, "workflow-authoring" | "full");
        assert_eq!(guide["covered"], can_decide, "{profile}");
        for tool in [
            "read_episode",
            "get_editorial_queue",
            "decide_editorial_item",
        ] {
            assert_eq!(router.has_tool(tool), can_decide, "{profile} {tool}");
        }
        if can_decide {
            let text = guide["markdown"].as_str().unwrap();
            for field in [
                "preview_item_id",
                "reader_observation_current",
                "item.revision",
                "expected_revision",
                "current_source_hash",
                "reviewed_source_hash",
            ] {
                assert!(text.contains(field), "{profile} lacks {field}");
            }
        }
    }
}

#[tokio::test]
async fn book_review_defaults_to_the_selected_session_branch_even_across_profiles() {
    use serde_json::json;
    let mut router = router().await;
    let project = structured_json(
        router
            .call_tool(
                "create_project",
                json!({
                    "name":"Crossing", "project_type":"novel", "genre":"mystery",
                    "reader_contract":{"promise":"An earned discovery."}
                })
                .as_object(),
            )
            .await
            .unwrap(),
    );
    let id = &project["project_id"];
    let main = &project["branch_id"];
    let child = structured_json(
        router
            .call_tool(
                "create_branch",
                json!({
                    "project_id":id,"name":"Other crossing","branch_type":"alternative"
                })
                .as_object(),
            )
            .await
            .unwrap(),
    );
    let alternate = &child["branch_id"];
    assert_ne!(alternate, main);
    structured_json(router.call_tool("save_scene_draft",json!({
        "project_id":id,"book_number":1,"chapter_number":1,"scene_order":1,
        "content_rating":"general","authorship":"assistant",
        "summary":"Only the main draft has this scene.",
        "full_text":"Once the ferry came back across the lake, they all stood up at once to get a clearer view of who was on board."
    }).as_object()).await.unwrap());
    let active = structured_json(
        router
            .call_tool(
                "set_active_project",
                json!({
                    "project_id":id, "branch_id":alternate
                })
                .as_object(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(&active["branch_id"], alternate);
    for profile in ["release", "full"] {
        router.tool_profile = Some(profile.into());
        let explicit = structured_json(
            router
                .call_tool(
                    "prepare_book_review",
                    json!({
                        "project_id":id,"book_number":1,"branch_id":main
                    })
                    .as_object(),
                )
                .await
                .unwrap(),
        );
        assert_eq!(&explicit["branch_id"], main);
        assert_eq!(explicit["coverage"]["readable_scenes"], 1);
        for args in [
            json!({"book_number":1}),
            json!({"project_id":id,"book_number":1}),
        ] {
            let review = structured_json(
                router
                    .call_tool("prepare_book_review", args.as_object())
                    .await
                    .unwrap(),
            );
            assert_eq!(&review["branch_id"], alternate, "{profile} {args}");
            assert_eq!(review["coverage"]["readable_scenes"], 0);
        }
    }
}

#[tokio::test]
async fn book_review_reading_and_editorial_queue_use_the_same_branch_defaults() {
    use serde_json::json;
    let router = router().await;
    router
        .set_session_context("project:x".into(), Some("branch:child".into()))
        .await;
    for name in ["read_episode", "get_editorial_queue", "prepare_book_review"] {
        let explicit = router
            .resolve_arguments(name, json!({"branch_id":"branch:other"}).as_object())
            .await
            .unwrap();
        assert_eq!(explicit["branch_id"], "branch:other");
        let foreign = router
            .resolve_arguments(name, json!({"project_id":"project:y"}).as_object())
            .await
            .unwrap();
        assert!(!foreign.contains_key("branch_id"));
        let nullable = router
            .resolve_arguments(name, json!({"branch_id":null}).as_object())
            .await
            .unwrap();
        assert_eq!(nullable["branch_id"], "branch:child", "{name}");
        let selected = router.resolve_arguments(name, None).await.unwrap();
        assert_eq!(selected["project_id"], "project:x");
        assert_eq!(
            selected.get("branch_id"),
            Some(&json!("branch:child")),
            "{name}"
        );
    }
}

#[test]
fn book_review_scans_share_the_snapshot_read_path_without_serializing_model_calls() {
    use crate::tools::serialization::tool_requires_session_serialization;
    assert!(tool_requires_session_serialization("decide_editorial_item"));
    assert!(tool_requires_session_serialization("read_episode"));
    assert!(!tool_requires_session_serialization(
        "preflight_book_export"
    ));
    assert!(!tool_requires_session_serialization("prepare_book_review"));
}
