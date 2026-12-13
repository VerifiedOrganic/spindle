use super::*;

#[tokio::test]
async fn reader_sim_builtin_stub_does_not_create_a_read_receipt() {
    use spindle_core::book_review::{
        BookReviewEntry, BookReviewReadingState, PrepareBookReviewInput,
    };
    use spindle_core::serial::ReadEpisodeInput;

    let (_tmp, svc) = fresh_service_local().await;
    let (project, scene, _) = project_with_scene(&svc, "No configured reader").await;
    set_scene_prose(&svc, &scene, "Mara waited by the station clock while the porter unlatched the gate, then counted the brass keys he placed in her hand.").await;
    let result = svc
        .read_episode(ReadEpisodeInput {
            project_id: project.project_id.clone(),
            branch_id: None,
            book_number: 1,
            chapter_number: 1,
            force: false,
        })
        .await
        .unwrap();
    assert_eq!(result.outcome.status, "skipped", "{result:?}");
    assert!(result.memory.stored_memory_id.is_none());
    let review = svc
        .prepare_book_review(PrepareBookReviewInput {
            project_id: project.project_id,
            book_number: 1,
            branch_id: None,
            page_size: None,
            continuation: None,
        })
        .await
        .unwrap();
    assert_eq!(review.coverage.model_read_chapters, 0);
    assert!(
        review
            .entries
            .iter()
            .any(|entry| matches!(entry, BookReviewEntry::Chapter(chapter)
        if chapter.reading_state == BookReviewReadingState::Unreviewed))
    );
}

#[cfg(unix)]
#[tokio::test]
async fn reader_sim_never_starts_an_agentic_reader_or_review_fallback() {
    use spindle_core::models::{ConfigureAgentsInput, ReaderSimChapterInput};
    use std::os::unix::fs::PermissionsExt;

    let (tmp, svc) = fresh_service_local().await;
    let (project, scene, _) = project_with_scene(&svc, "Agentic reader").await;
    let executable = tmp.path().join("agentic-reader");
    let launched = tmp.path().join("launched");
    std::fs::write(&executable, format!(
        "#!/bin/sh\ntouch '{}'\nprintf '%s\\n' '{{\"text\":\"{{\\\"engagement\\\":\\\"high\\\"}}\",\"stopReason\":\"EndTurn\"}}'\n",
        launched.display()
    )).unwrap();
    std::fs::set_permissions(&executable, std::fs::Permissions::from_mode(0o700)).unwrap();
    let config = tmp.path().join("reader.toml");
    for route in ["reader_sim", "review"] {
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "agentic-reader"
name = "Agentic Reader"
provider = "grok-cli"
endpoint = "{}"
model = "fixture"
ratings = ["general"]
allow_tools = ["mcp__spindle__search_bible"]
[[routing]]
route = "{route}"
agent = "agentic-reader"
"#,
                executable.display()
            ),
        )
        .unwrap();
        svc.configure_agents(ConfigureAgentsInput {
            config_path: Some(config.display().to_string()),
        })
        .unwrap();
        let result = svc
            .reader_sim_chapter(ReaderSimChapterInput {
                project_id: project.project_id.clone(),
                scene_ids: vec![scene.clone()],
                rating: Some("general".into()),
                prior_notes: String::new(),
            })
            .await
            .unwrap();
        assert!(!launched.exists(), "{route} started a tool-capable reader");
        assert_eq!(result.status, "skipped");
    }
}

#[tokio::test]
async fn reader_sim_http_rejects_tool_options_and_preserves_text_settings() {
    use crate::ai::reader_test_support::ReaderHttpFixture;
    use spindle_core::models::{ConfigureAgentsInput, ReaderSimChapterInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, scene, _) = project_with_scene(&svc, "Reader request configuration").await;
    let reader = ReaderHttpFixture::start().await;
    let route = reader.route_config("reader_sim", "local-reader", &["general"]);
    let path = tmp.path().join("reader-options.toml");
    let configure = |extra: &str| {
        std::fs::write(
            &path,
            format!("[health_check]\nenabled = false\n{route}\n[routing.extra_body]\n{extra}"),
        )
        .unwrap();
        svc.configure_agents(ConfigureAgentsInput {
            config_path: Some(path.display().to_string()),
        })
        .unwrap();
    };
    let input = ReaderSimChapterInput {
        project_id: project.project_id,
        scene_ids: vec![scene],
        rating: Some("general".into()),
        prior_notes: String::new(),
    };
    configure(r#"tools = [{ type = "web_search" }]"#);
    let blocked = svc.reader_sim_chapter(input.clone()).await.unwrap();
    assert_eq!(blocked.status, "skipped");
    assert!(reader.requests().is_empty());

    configure("top_k = 40\nresponse_format = { type = 'json_object' }");
    let read = svc.reader_sim_chapter(input).await.unwrap();
    assert_eq!(read.status, "read");
    let requests = reader.requests();
    assert_eq!(requests.len(), 1);
    assert_eq!(requests[0]["top_k"], 40);
    assert_eq!(requests[0]["response_format"]["type"], "json_object");
    assert!(requests[0].get("tools").is_none());
}

#[tokio::test]
async fn reader_sim_chapter_uses_public_audience_and_keeps_writer_guidance_private() {
    use crate::ai::reader_test_support::ReaderHttpFixture;
    use spindle_core::models::{ReaderSimChapterInput, SetNarratorVoiceInput};

    let (tmp, svc) = fresh_service_local().await;
    let promise = "Trust has a cost on the last ferry.";
    let private_note = "WRITER-ONLY: Marcel secretly carries the missing blue map.";
    let private_boundary = "Don't reveal the blue map before chapter three.";
    let private_rule = "Use LitRPG progression after the map is found.";
    let private_voice = "Marcel narrates events as if the theft were someone else's.";
    let prose = "Ana waited at the ferry gate until the porter put the brass key in her hand.";
    let prior = "Earlier, Ana asked the porter to return before the last ferry.";
    let project = svc
        .create_project(CreateProjectInput {
            name: "The Last Ferry".into(),
            project_type: "webserial".into(),
            genre: "Sci-Fi".into(),
            reader_contract: ReaderContract {
                promise: promise.into(),
                style_notes: vec![private_note.into()],
                boundaries: vec![private_boundary.into()],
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
            full_text: prose.into(),
            summary: "A quiet closing image".into(),
            ..Default::default()
        })
        .await
        .unwrap();
    svc.create_world_rule(CreateWorldRuleInput {
        project_id: project.project_id.clone(),
        rule_name: "Map treatment".into(),
        rule_type: "style".into(),
        description: private_rule.into(),
        scan_pattern: None,
        relevance_tags: vec![],
        established_in: None,
    })
    .await
    .unwrap();
    svc.set_narrator_voice(SetNarratorVoiceInput {
        project_id: project.project_id.clone(),
        narrator_voice: spindle_core::style::NarratorVoice {
            chapter_ending_style: Some("cliffhanger".into()),
            notes: vec![private_voice.into()],
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let router = svc.repository().model_router();
    let reader = ReaderHttpFixture::start().await;
    let config = reader.write_config(tmp.path(), "reader_sim", "fixture-reader", &["general"]);
    router.configure(config.to_str()).unwrap();
    let read = svc
        .reader_sim_chapter(ReaderSimChapterInput {
            project_id: project.project_id.clone(),
            scene_ids: vec![scene.scene_id],
            rating: Some("general".into()),
            prior_notes: prior.into(),
        })
        .await
        .unwrap();
    assert_eq!(read.status, "read");
    let requests = reader.requests();
    assert_eq!(requests.len(), 1);
    let prompt = requests[0]["messages"][1]["content"].as_str().unwrap();
    for expected in [promise, prose, prior, "Sci-fi grounding:", "Serial pull:"] {
        assert!(
            prompt.contains(expected),
            "missing reader input {expected:?}"
        );
    }
    let leaked = [
        private_note,
        private_boundary,
        private_rule,
        private_voice,
        "LitRPG integration:",
        "Progression payoff:",
        "Hook ending:",
    ]
    .into_iter()
    .filter(|private| prompt.contains(private))
    .collect::<Vec<_>>();
    assert!(
        leaked.is_empty(),
        "writer-only input reached the reader: {leaked:?}"
    );

    let writer = svc
        .style_directive_for(&project.project_id, &project.branch_id)
        .await
        .unwrap()
        .render_markdown()
        .unwrap();
    for expected in [private_note, private_boundary, private_rule, private_voice] {
        assert!(
            writer.contains(expected),
            "missing writer guidance {expected:?}"
        );
    }
}

// ── Reader-simulation chapter pass (evolution §3.6, P3.4) ───────────────

#[tokio::test]
async fn reader_sim_chapter_reads_prose_and_carries_prior_notes() {
    // Test 1 (memory flows, service half): prior notes flow INTO the prompt.
    // The local `review` stub (reader_sim falls back to review) echoes a
    // PRIOR:<first 40 chars> marker into its notes when the prompt carries
    // MOCK_READER_NOTES_ECHO, so a landed PRIOR: proves the prior-notes block
    // reached the model.
    use spindle_core::models::ReaderSimChapterInput;
    let (tmp, svc) = fresh_service_local().await;
    crate::ai::reader_test_support::ReaderHttpFixture::install(
        svc.repository().model_router(),
        tmp.path(),
        "review",
    )
    .await;
    let (project, scene_id, _) = project_with_scene(&svc, "Reader Echo").await;
    set_scene_prose(
        &svc,
        &scene_id,
        "The market woke slowly. MOCK_READER_NOTES_ECHO drifted through the stalls.",
    )
    .await;

    let prior = "Chapter 1 landed well; the reader trusts the narrator.";
    let out = svc
        .reader_sim_chapter(ReaderSimChapterInput {
            project_id: project.project_id.clone(),
            scene_ids: vec![scene_id.clone()],
            rating: Some("general".to_string()),
            prior_notes: prior.to_string(),
        })
        .await
        .unwrap();

    assert_eq!(out.status, "read", "parseable read: {out:?}");
    assert_eq!(out.engagement, "steady");
    let provenance = out
        .provenance
        .as_ref()
        .expect("configured reader provenance");
    assert_eq!(provenance.route, "review");
    assert_eq!(provenance.model, "fixture-reader");
    assert!(
        out.notes.contains("PRIOR:"),
        "notes must echo the prior-notes marker so memory flow is provable: {}",
        out.notes
    );
    // The echoed prefix is the first 40 chars of the prior notes.
    let expected: String = prior.chars().take(40).collect();
    assert!(
        out.notes.contains(&expected),
        "echoed PRIOR must carry the first 40 chars of prior notes: {}",
        out.notes
    );
}

#[tokio::test]
async fn reader_sim_chapter_dip_surfaces_warning_concern() {
    // Test 2 (dip, service half): MOCK_READER_DIP → dipping + one warning
    // concern about the retread.
    use spindle_core::models::ReaderSimChapterInput;
    let (tmp, svc) = fresh_service_local().await;
    crate::ai::reader_test_support::ReaderHttpFixture::install(
        svc.repository().model_router(),
        tmp.path(),
        "reader_sim",
    )
    .await;
    let (project, scene_id, _) = project_with_scene(&svc, "Reader Dip").await;
    set_scene_prose(
        &svc,
        &scene_id,
        "Back to the market. MOCK_READER_DIP and the same haggling as before.",
    )
    .await;

    let out = svc
        .reader_sim_chapter(ReaderSimChapterInput {
            project_id: project.project_id.clone(),
            scene_ids: vec![scene_id.clone()],
            rating: Some("general".to_string()),
            prior_notes: String::new(),
        })
        .await
        .unwrap();

    assert_eq!(out.status, "read");
    assert_eq!(out.engagement, "dipping");
    assert_eq!(out.provenance.as_ref().unwrap().route, "reader_sim");
    assert_eq!(out.concerns.len(), 1, "one warning concern: {out:?}");
    assert_eq!(out.concerns[0].severity, "warning");
    assert!(
        out.concerns[0].description.contains("market"),
        "concern names the retread: {:?}",
        out.concerns[0]
    );
}

#[tokio::test]
async fn reader_sim_chapter_skips_when_rating_uncovered() {
    // Test 3 (clearance skip, service half): the review agent covers only
    // non-explicit ratings, the chapter's rating is explicit → the pass is
    // skipped with a route+rating reason, and NO prose is dispatched.
    use spindle_core::models::{ConfigureAgentsInput, ContentRating, ReaderSimChapterInput};
    let (tmp, svc) = fresh_service_local().await;
    let fixture = crate::ai::reader_test_support::ReaderHttpFixture::start().await;
    let config_path = fixture.write_config(
        tmp.path(),
        "review",
        "fixture-reader",
        &["general", "teen", "mature"],
    );
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.display().to_string()),
    })
    .unwrap();

    let (project, scene_id, _) = project_with_scene(&svc, "Reader Explicit").await;
    let scene = svc.repository().get_scene(&scene_id).await.unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: scene.book_number,
        chapter_number: scene.chapter_number,
        chapter_id: None,
        scene_order: scene.scene_order,
        full_text: "MOCK_READER_DIP explicit prose here.".to_string(),
        summary: "explicit".to_string(),
        content_rating: ContentRating::Explicit,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let out = svc
        .reader_sim_chapter(ReaderSimChapterInput {
            project_id: project.project_id.clone(),
            scene_ids: vec![scene_id.clone()],
            rating: Some("general".to_string()),
            prior_notes: String::new(),
        })
        .await
        .unwrap();

    assert_eq!(out.status, "skipped");
    assert!(out.concerns.is_empty());
    let reason = out.skip_reason.expect("skip reason present");
    assert!(
        reason.contains("explicit"),
        "reason names the uncovered rating: {reason}"
    );
    // No dispatch carried the prose (the chokepoint rejected before any call).
    let records = dispatch_log.lock().unwrap();
    assert!(
        !records
            .iter()
            .any(|r| matches!(r, crate::ai::DispatchRecord::Dispatch { .. })),
        "no prose may be dispatched on a rating-skip: {records:?}"
    );
}

#[test]
fn reader_sim_parse_rejects_malformed_and_normalizes_valid() {
    // Test 5 (malformed, parse half): a non-JSON stub (the default review
    // block) parses to None so the caller keeps prior notes; valid JSON
    // normalizes engagement + concern severities to the vocabulary.
    // Malformed / non-JSON → None (caller preserves prior notes).
    assert!(super::parse_reader_sim_output("STRENGTHS:\n- ok\nCONCERNS:\n- none").is_none());
    assert!(super::parse_reader_sim_output("").is_none());
    assert!(super::parse_reader_sim_output("{not json").is_none());

    // Valid JSON normalizes.
    let parsed = super::parse_reader_sim_output(
            r#"{"engagement":"DIPPING","notes":"n","concerns":[{"severity":"WARNING","description":"d"},{"severity":"chatty","description":"e"}]}"#,
        )
        .expect("valid reader-sim JSON parses");
    assert_eq!(parsed.engagement, "dipping");
    assert_eq!(parsed.notes, "n");
    assert_eq!(parsed.concerns.len(), 2);
    assert_eq!(parsed.concerns[0].severity, "warning");
    // Out-of-vocabulary severity coerces to the safe (info) end.
    assert_eq!(parsed.concerns[1].severity, "info");

    // An unknown label must not manufacture a dip, or replace prior memory.
    assert!(super::parse_reader_sim_output(r#"{"engagement":"meh","notes":""}"#).is_none());
}

#[tokio::test]
async fn reader_sim_reactions_verify_only_unique_quotes_in_the_stated_scene() {
    use serde_json::json;
    use spindle_core::models::{ConfigureAgentsInput, ReaderSimChapterInput};

    let (tmp, svc) = fresh_service_local().await;
    let (project, scene_id, _) = project_with_scene(&svc, "Reader evidence").await;
    set_scene_prose(
        &svc,
        &scene_id,
        "Éva found a brass key. The bell rang. She waited beneath the station clock until the porter returned. The bell rang.",
    )
    .await;
    let prompted = json!({
        "engagement": "steady",
        "notes": "The key seems important.",
        "reactions": {
            "decision": "pause",
            "reason": "I want to remember where Éva found the key.",
            "observations": [
                {"kind": "curiosity", "description": "What does it open?", "scene_order": 1, "quote": "Éva found a brass key."},
                {"kind": "confusion", "description": "Which bell?", "scene_order": 1, "quote": "The bell rang."},
                {"kind": "setup", "description": "The next scene introduces a locked safe.", "scene_order": 2, "quote": "A locked safe blocked the stairs."},
                {"kind": "payoff", "description": "The porter explains the key.", "scene_order": 1, "quote": "The porter said it opened a safe."}
            ]
        }
    });
    let response = json!({
        "choices": [{"message": {"content": prompted.to_string()}, "finish_reason": "stop"}]
    });
    let (endpoint, server) = spawn_json_response_server(vec![(200, response.to_string())]);
    let config_path = tmp.path().join("reader-reactions.toml");
    std::fs::write(
        &config_path,
        format!(
            "[health_check]\nenabled = false\n[[agents]]\nid = \"reader\"\nname = \"Reader\"\nprovider = \"openai-compatible\"\nendpoint = \"{endpoint}\"\nmodel = \"reader-test\"\nratings = [\"general\"]\n[[routing]]\nroute = \"reader_sim\"\nagent = \"reader\"\n"
        ),
    )
    .unwrap();
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.display().to_string()),
    })
    .unwrap();

    let out = svc
        .reader_sim_chapter(ReaderSimChapterInput {
            project_id: project.project_id,
            scene_ids: vec![scene_id.clone()],
            rating: Some("general".into()),
            prior_notes: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(server.join().unwrap(), 1);
    assert_eq!(out.status, "read");
    let value = serde_json::to_value(out).unwrap();
    assert_eq!(value["reactions"]["decision"], "pause");
    let observations = value["reactions"]["observations"].as_array().unwrap();
    assert_eq!(observations.len(), 4);
    let passage = &observations[0]["evidence"];
    assert_eq!(passage["scene_id"], scene_id);
    assert_eq!(passage["start_byte"], 0);
    assert_eq!(passage["end_byte"], "Éva found a brass key.".len());
    assert_eq!(passage["exact_quote"], "Éva found a brass key.");
    for (observation, kind) in observations[1..]
        .iter()
        .zip(["confusion", "setup", "payoff"])
    {
        assert_eq!(observation["kind"], kind);
        assert!(observation["evidence"].is_null(), "{observation}");
    }
}

#[tokio::test]
async fn reader_sim_chapter_transport_error_skips_honestly() {
    // Test 5 companion: a transport failure (dead HTTP review agent) is an
    // honest skip, never a fake clean read; prior notes are not fabricated.
    use spindle_core::models::{ConfigureAgentsInput, ReaderSimChapterInput};
    let (tmp, svc) = fresh_service_local().await;
    let config_path = tmp.path().join("reader-dead.toml");
    std::fs::write(
        &config_path,
        r#"
[health_check]
enabled = false

[[agents]]
id = "review-dead"
name = "Dead Review"
provider = "openai-compatible"
endpoint = "http://127.0.0.1:1/v1"
model = "model"
ratings = ["general", "teen", "mature", "explicit"]

[[routing]]
route = "review"
agent = "review-dead"
"#,
    )
    .unwrap();
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.display().to_string()),
    })
    .unwrap();
    let (project, scene_id, _) = project_with_scene(&svc, "Reader Transport").await;
    set_scene_prose(&svc, &scene_id, "A plain chapter, nothing special.").await;

    let out = svc
        .reader_sim_chapter(ReaderSimChapterInput {
            project_id: project.project_id.clone(),
            scene_ids: vec![scene_id.clone()],
            rating: Some("general".to_string()),
            prior_notes: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(out.status, "skipped", "transport error must skip: {out:?}");
    assert!(out.skip_reason.is_some());
}

#[tokio::test]
async fn reader_sim_chapter_skips_empty_prose_without_model_call() {
    // No prose across the chapter's scenes → honest skip, no model call.
    use spindle_core::models::ReaderSimChapterInput;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, _scene_id, _) = project_with_scene(&svc, "Reader Empty").await;

    let dispatch_log = svc
        .repository()
        .model_router()
        .install_dispatch_recorder()
        .unwrap();
    let out = svc
        .reader_sim_chapter(ReaderSimChapterInput {
            project_id: project.project_id.clone(),
            scene_ids: Vec::new(),
            rating: Some("general".to_string()),
            prior_notes: String::new(),
        })
        .await
        .unwrap();
    assert_eq!(out.status, "skipped");
    assert!(
        dispatch_log.lock().unwrap().is_empty(),
        "no dispatch on empty scenes"
    );
}

#[test]
fn build_reader_sim_prompt_injects_genre_lenses_only_when_declared() {
    use crate::sqlite::serial_service::ReaderAudience;

    let genre_audience = ReaderAudience::new(
        "Sci-Fi LitRPG".into(),
        "webseries".into(),
        "LitRPG webseries climb with sci-fi hazards and explicit chemistry.".into(),
    );
    let enriched = build_reader_sim_prompt(&genre_audience, "", "[chapter 1 scene 1]\nProse.");
    assert!(enriched.contains("Genre lens to watch for:"));
    assert!(enriched.contains("LitRPG integration:"));
    assert!(enriched.contains("Sci-fi grounding:"));
    assert!(enriched.contains("Explicit chemistry:"));
    assert!(enriched.contains("Serial pull:"));

    let plain_audience = ReaderAudience::new(
        "fantasy".into(),
        "novel".into(),
        "Trust has a cost on the last ferry.".into(),
    );
    let plain = build_reader_sim_prompt(&plain_audience, "", "[chapter 1 scene 1]\nProse.");
    assert!(!plain.contains("Genre lens to watch for:"));
}
