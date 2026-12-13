use super::*;

#[tokio::test(flavor = "current_thread")]
async fn list_skills_returns_embedded_skills_and_references() {
    let router = router().await;

    let result = router
        .call_tool("list_skills", None)
        .await
        .expect("tool call should return result");

    assert_eq!(result.is_error, Some(false));
    let content = result
        .structured_content
        .expect("list_skills should use structured content");
    let skill_names: Vec<&str> = content["skills"]
        .as_array()
        .expect("skills array")
        .iter()
        .filter_map(|skill| skill["name"].as_str())
        .collect();
    for expected in [
        "spindle",
        "scene-writer",
        "character-creator",
        "worldbuilder",
        "authoring-supervisor",
    ] {
        assert!(
            skill_names.contains(&expected),
            "missing skill {expected} in: {skill_names:?}"
        );
    }
    let reference_names: Vec<&str> = content["references"]
        .as_array()
        .expect("references array")
        .iter()
        .filter_map(|reference| reference["name"].as_str())
        .collect();
    assert!(
        reference_names.contains(&"anti-slop"),
        "missing reference anti-slop in: {reference_names:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn get_skill_returns_markdown_and_unknown_skill_errors() {
    let router = router().await;
    let mut args = serde_json::Map::new();
    args.insert("name".to_string(), "scene-writer".into());

    let result = router
        .call_tool("get_skill", Some(&args))
        .await
        .expect("tool call should return result");

    assert_eq!(result.is_error, Some(false));
    let content = result
        .structured_content
        .expect("get_skill should use structured content");
    assert_eq!(content["name"].as_str(), Some("scene-writer"));
    assert!(
        content["markdown"]
            .as_str()
            .is_some_and(|markdown| !markdown.is_empty()),
        "markdown should be non-empty"
    );

    args.insert("name".to_string(), "not-a-skill".into());
    let result = router
        .call_tool("get_skill", Some(&args))
        .await
        .expect("tool call should return result");
    assert_eq!(result.is_error, Some(true));
    let text = format!("{:?}", result.content.first().expect("error content"));
    assert!(
        text.contains("unknown skill: not-a-skill"),
        "expected error text in: {text}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn get_reference_returns_markdown_and_unknown_reference_errors() {
    let router = router().await;
    let mut args = serde_json::Map::new();
    args.insert("name".to_string(), "anti-slop".into());

    let result = router
        .call_tool("get_reference", Some(&args))
        .await
        .expect("tool call should return result");

    assert_eq!(result.is_error, Some(false));
    let content = result
        .structured_content
        .expect("get_reference should use structured content");
    assert_eq!(content["name"].as_str(), Some("anti-slop"));
    assert!(
        content["markdown"]
            .as_str()
            .is_some_and(|markdown| !markdown.is_empty()),
        "markdown should be non-empty"
    );

    args.insert("name".to_string(), "not-a-reference".into());
    let result = router
        .call_tool("get_reference", Some(&args))
        .await
        .expect("tool call should return result");
    assert_eq!(result.is_error, Some(true));
}

#[tokio::test(flavor = "current_thread")]
async fn nested_skill_references_load_through_tools_and_resources() {
    let router = router().await;
    for name in ["spindle/setup", "editor/style"] {
        let args = serde_json::json!({"name": name});
        let result = structured_json(
            router
                .call_tool("get_reference", args.as_object())
                .await
                .unwrap(),
        );
        assert_eq!(result["name"], name);
        let reference = spindle_adapters::get_reference(name).unwrap();
        assert_eq!(result["markdown"], reference.markdown);
        let resources = crate::resources::ResourceRouter::new(router.service().clone());
        let resource = resources
            .read_resource(&format!("bible://references/{name}"))
            .await
            .unwrap();
        let rmcp::model::ResourceContents::TextResourceContents { text, .. } =
            &resource.contents[0]
        else {
            panic!("expected Markdown text")
        };
        assert_eq!(text, reference.markdown);
        assert!(
            spindle_adapters::list_references()
                .iter()
                .any(|r| r.name == name)
        );
    }
    for name in ["../spindle/setup", "spindle/../setup", "setup"] {
        let args = serde_json::json!({"name": name});
        let result = router
            .call_tool("get_reference", args.as_object())
            .await
            .unwrap();
        assert_eq!(result.is_error, Some(true));
    }
}

#[tokio::test(flavor = "current_thread")]
async fn embedded_authoring_guidance_covers_host_handoff_authority() {
    // Match affirmative actions at clause boundaries while allowing rewording.
    let rules = [
        (
            "route Explicit drafts and revisions through a cleared draft route",
            r"\bexplicit(?:-rated)?\s+drafts?\s+and\s+revisions?\s+(?:must\s+)?(?:always\s+)?(?:use|go through)\s+a\s+cleared\s+`draft`\s+route\b",
        ),
        (
            "pass the current offer ID from execute-next to the replacement save",
            r"\bhost replacements?\b[^,.!?]*,\s*(?:always\s+)?(?:pass|echo|include)\s+(?:the\s+)?current\s+`handoff_id`\s+(?:from|returned by)\s+`authoring_execute_next`\s+(?:to|in|with)\s+`authoring_save_scene_draft`",
        ),
        (
            "discard stale replies, retrieve the current offer, and draft fresh prose",
            r"\bstale\b[^,.!?]*,\s*(?:discard|drop)\b[^,.!?]*\b(?:reply|prose)\b[^,.!?]*?(?:,\s*(?:and\s+)?|\band\s+)call\s+`authoring_execute_next`[^,.!?]*\b(?:current|new) offer\b[^,.!?]*?(?:,\s*(?:and\s+)?|\band\s+)(?:draft|write)\s+fresh prose\b",
        ),
        (
            "omit the ID for an ordinary host save when none is offered",
            r"\bordinary host\b[^,.!?]*,\s*(?:omit|leave out)\s+`handoff_id`\s+(?:if|when)\b[^.!?]*\b(?:none|no id)\b",
        ),
        (
            "re-save a host revision to count the attempt and re-verify the prose",
            r"\bhost revision\b[^.!?]*`authoring_save_scene_draft`[^.!?]*\.\s*(?:the\s+)?(?:save|re-save|spindle)\s+(?:counts?|uses|consumes)\b[^.!?]*\battempt\s+and\s+(?:re-verif(?:y|ies)|(?:queues?|schedules?|resets?)\s+verification)\b",
        ),
    ];
    let contract = regex::RegexSet::new(rules.iter().map(|(_, pattern)| *pattern)).unwrap();
    let mut router = router().await;
    router.tool_profile = Some("workflow-authoring".to_owned());
    let mut missing = Vec::new();
    for (tool, name) in [
        ("get_skill", "authoring-supervisor"),
        ("get_reference", "scene-writer/authoring-runs"),
    ] {
        let args = serde_json::json!({"name": name});
        let output = structured_json(router.call_tool(tool, args.as_object()).await.unwrap());
        assert_eq!(output["name"], name);
        assert_eq!(
            output["covered"], true,
            "{name} must be available to the supervisor"
        );
        let markdown = output["markdown"].as_str().expect("embedded Markdown");
        let guidance = markdown
            .split("<!-- tool:")
            .next()
            .unwrap()
            .to_ascii_lowercase();
        for requirement in [
            "`intent=revise`",
            "bible://{scene_id}",
            "`draft_source_revision`",
            "`full_text`",
            "`_keep_existing_`",
        ] {
            if !guidance.contains(requirement) {
                missing.push(format!(
                    "{name}: missing source-bound revision guidance for {requirement}"
                ));
            }
        }
        let matched = contract.matches(&guidance);
        for (index, (rule, _)) in rules.iter().enumerate() {
            if !matched.matched(index) {
                missing.push(format!("{name}: {rule}"));
            }
        }
    }
    assert!(
        missing.is_empty(),
        "missing guidance:\n{}",
        missing.join("\n")
    );

    let reversed = "\
        explicit drafts and revisions always never use a cleared `draft` route.\n\
        for a host replacement, never pass the current `handoff_id` from `authoring_execute_next` to `authoring_save_scene_draft`.\n\
        if a handoff is stale, never discard the earlier reply, call `authoring_execute_next` for the current offer, and draft fresh prose.\n\
        for an ordinary host save, never omit `handoff_id` when the tool returns none.\n\
        for a host revision, re-save with `authoring_save_scene_draft`. the save never counts the revision attempt and queues verification.";
    let false_matches: Vec<_> = contract
        .matches(reversed)
        .into_iter()
        .map(|i| rules[i].0)
        .collect();
    assert!(
        false_matches.is_empty(),
        "reversed guidance matches {false_matches:?}"
    );
}

#[tokio::test(flavor = "current_thread")]
async fn get_skill_and_get_reference_enforce_profile_coverage_without_mutating_profile() {
    let mut router = router().await;
    router.tool_profile = Some("workflow-write".to_owned());

    // Covered skill in workflow-write returns full workflow instructions.
    let writer_skill = structured_json(
        router
            .call_tool(
                "get_skill",
                serde_json::json!({"name": "scene-writer"}).as_object(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(writer_skill["covered"], true);
    assert_eq!(writer_skill["required_profile"], "workflow-write");
    assert_eq!(writer_skill["missing_capabilities"], serde_json::json!([]));
    assert_eq!(
        writer_skill["markdown"],
        spindle_adapters::get_skill("scene-writer")
            .unwrap()
            .markdown
    );

    // Covered reference in workflow-write returns full reference markdown.
    let craft_ref = structured_json(
        router
            .call_tool(
                "get_reference",
                serde_json::json!({"name": "scene-writer/craft-and-voice"}).as_object(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(craft_ref["covered"], true);
    assert_eq!(craft_ref["required_profile"], "workflow-write");
    assert_eq!(craft_ref["missing_capabilities"], serde_json::json!([]));
    assert_eq!(
        craft_ref["markdown"],
        spindle_adapters::get_reference("scene-writer/craft-and-voice")
            .unwrap()
            .markdown
    );

    // Uncovered reference in workflow-write returns profile-selection message and metadata.
    let offloaded_ref = structured_json(
        router
            .call_tool(
                "get_reference",
                serde_json::json!({"name": "scene-writer/offloaded-generation"}).as_object(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(offloaded_ref["covered"], false);
    assert_eq!(offloaded_ref["required_profile"], "workflow-authoring");
    let missing: Vec<&str> = offloaded_ref["missing_capabilities"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert_eq!(
        missing,
        vec!["continue_generation", "list_agents", "revise_generation",]
    );
    let available: Vec<&str> = offloaded_ref["available_units"]
        .as_array()
        .unwrap()
        .iter()
        .filter_map(|v| v.as_str())
        .collect();
    assert!(available.contains(&"scene-writer"));
    assert!(available.contains(&"scene-writer/craft-and-voice"));
    assert!(!available.contains(&"scene-writer/offloaded-generation"));
    let msg = offloaded_ref["markdown"].as_str().unwrap();
    assert!(msg.contains("SPINDLE_TOOL_PROFILE=workflow-authoring"));
    assert!(
        !msg.contains("## Step 3: Revise Offloaded Output"),
        "uncovered reference must not return actionable offloaded instructions"
    );
    assert_eq!(router.tool_profile.as_deref(), Some("workflow-write"));
    assert!(!router.has_tool("continue_generation"));

    // Minimal profile covers spindle entry and global craft references, but not spindle/setup or scene-writer.
    router.tool_profile = Some("workflow-import".to_owned());
    let spindle_entry = structured_json(
        router
            .call_tool(
                "get_skill",
                serde_json::json!({"name": "spindle"}).as_object(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(spindle_entry["covered"], true);
    assert_eq!(spindle_entry["required_profile"], "setup");

    let setup_ref = structured_json(
        router
            .call_tool(
                "get_reference",
                serde_json::json!({"name": "spindle/setup"}).as_object(),
            )
            .await
            .unwrap(),
    );
    assert_eq!(setup_ref["covered"], false);
    assert_eq!(setup_ref["required_profile"], "setup");
    assert_eq!(
        setup_ref["missing_capabilities"],
        serde_json::json!(["create_book", "create_chapter", "create_project"])
    );
    assert_eq!(router.tool_profile.as_deref(), Some("workflow-import"));
    assert!(!router.has_tool("create_book"));
}
