use super::*;

#[tokio::test]
async fn get_scene_context_assembles_layers_from_real_scene() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterStatePatch, CharacterVoiceProfileData,
        ContentRating, ContextFormat, CreateCharacterInput, CreateLocationInput,
        GetSceneContextInput, SaveSceneDraftInput, WorldStateInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "SceneCtx".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Oathbound wardens hold the line.".into(),
                style_notes: vec!["grim".into()],
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden of the Ash Gate.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: Some("grim".into()),
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: Some(CharacterStatePatch {
                emotional_state: std::collections::BTreeMap::new(),
                goals: Some(vec!["hold the gate".into()]),
                status: Some(vec!["watching".into()]),
                notes: None,
                source_summary: None,
            }),
        })
        .await
        .unwrap();

    let gate = svc
        .create_location(CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A blackened wall holding back the dark.".into(),
            initial_state: WorldStateInput {
                controlling_faction: None,
                status: Some("tense".into()),
                prosperity: None,
                stability: Some("fragile".into()),
                threat_level: Some("high".into()),
                sensory_details: vec!["smell of ash".into()],
            },
        })
        .await
        .unwrap();

    // Save one prior scene so the agency check has history to inspect.
    let _ = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara stood at the Ash Gate, watching the dark.".into(),
            summary: "Mara holds the gate".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids: vec![mara.character_id.clone()],
            max_character_count: None,
            location_id: gate.location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(4000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    assert_eq!(ctx.scene.location.location_id, gate.location_id);
    assert_eq!(ctx.scene.location.name, "Ash Gate");
    assert_eq!(ctx.scene.characters.len(), 1);
    assert_eq!(ctx.scene.characters[0].character_id, mara.character_id);
    assert_eq!(
        ctx.scene.world_state.status.as_deref(),
        Some("tense"),
        "world state should be derived from the paired world_state row"
    );
    assert_eq!(
        ctx.novel.reader_contract.promise,
        "Oathbound wardens hold the line."
    );
    assert_eq!(ctx.budget.token_budget, Some(4000));
    let digest = ctx
        .compact_shelf_digest
        .as_ref()
        .expect("writing packet must include compact_shelf_digest");
    assert_eq!(digest.shelves.len(), 12);
    assert!(
        digest
            .shelves
            .iter()
            .any(|shelf| shelf.id == "solitary_fade"
                && shelf.severity == spindle_core::style::antislop::Severity::Soft
                && shelf.enabled)
    );
    assert_eq!(digest.catalog_uri, "bible://references/anti-slop");
    assert!(digest.rewrite_max_passes <= 2);

    let envelope = svc
        .get_scene_context_envelope(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids: vec![mara.character_id.clone()],
            max_character_count: None,
            location_id: gate.location_id.clone(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(4000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert_eq!(envelope.scene.location.location_id, gate.location_id);
    assert!(envelope.standards.contains("scene-writer"));
    assert!(
        envelope
            .context_markdown
            .as_deref()
            .is_some_and(|markdown| markdown.contains("# Scene context")
                && markdown.contains("compact_shelf_digest")
                && markdown.contains("solitary_fade")),
        "public envelope should include markdown when requested"
    );
    assert!(
        envelope.standards.contains("compact_shelf_digest"),
        "guidance/standards must carry the shelf digest"
    );
    assert!(envelope.compact_shelf_digest.is_some());
}

#[tokio::test]
async fn get_scene_context_hooks_voice_samples_and_scene_negatives_from_style_profile() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContextFormat,
        CreateCharacterInput, CreateLocationInput, GetSceneContextInput, WorldStateInput,
    };
    use spindle_core::style::{
        StyleCorpusMetrics, StyleCorpusSummary, StyleProfileCard, StyleProfileGuidance,
        StyleProfileSourcePolicy, StyleProfileStatus,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "PacketHooks".into(),
            project_type: "novel".into(),
            genre: "comedy".into(),
            reader_contract: ReaderContract {
                promise: "Keep it funny.".into(),
                style_notes: vec!["disable fishing_ending".into()],
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "A warden who tells jokes.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();
    let gate = svc
        .create_location(CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A wall.".into(),
            initial_state: WorldStateInput {
                controlling_faction: None,
                status: None,
                prosperity: None,
                stability: None,
                threat_level: None,
                sensory_details: Vec::new(),
            },
        })
        .await
        .unwrap();

    let guidance = StyleProfileGuidance {
        do_rules: vec!["Name the tool, not the mood.".into()],
        avoid_rules: vec!["a mix of relief and dread".into()],
        prompt_snippet: "Short clauses. Concrete work.".into(),
        ..Default::default()
    };
    let profile_id = "style_profile:packet-hooks".to_string();
    let card = StyleProfileCard {
        profile_id: profile_id.clone(),
        project_id: proj.project_id.clone(),
        name: "Packet hooks".into(),
        status: StyleProfileStatus::Ready,
        created_at: "2026-09-13T00:00:00Z".into(),
        updated_at: "2026-09-13T00:00:00Z".into(),
        corpus: StyleCorpusSummary {
            source_count: 0,
            analyzed_source_count: 0,
            skipped_source_count: 0,
            total_words: 0,
            total_characters: 0,
            chunk_count: 0,
            source_refs: Vec::new(),
            warnings: Vec::new(),
        },
        metrics: StyleCorpusMetrics {
            average_sentence_words: 0.0,
            median_sentence_words: 0.0,
            p90_sentence_words: 0.0,
            average_paragraph_words: 0.0,
            median_paragraph_words: 0.0,
            dialogue_line_ratio: 0.0,
            dialogue_word_ratio: 0.0,
            question_mark_rate_per_1k_words: 0.0,
            exclamation_rate_per_1k_words: 0.0,
            semicolon_rate_per_1k_words: 0.0,
            em_dash_rate_per_1k_words: 0.0,
            ellipsis_rate_per_1k_words: 0.0,
            first_person_pronoun_rate_per_1k_words: 0.0,
            third_person_pronoun_rate_per_1k_words: 0.0,
            top_functional_markers: Vec::new(),
        },
        guidance,
        source_policy: StyleProfileSourcePolicy {
            local_user_provided: true,
            source_text_persisted: false,
            max_excerpt_words: 0,
            allowed_roots: Vec::new(),
            metrics_only: true,
            source_sample_word_budget: None,
            source_paths: Vec::new(),
            recursive: None,
            include_globs: None,
            exclude_globs: None,
            max_files: None,
            max_bytes_per_file: None,
            max_total_words: None,
        },
        model_receipt: None,
        quality: Default::default(),
        archived_at: None,
        parent_profile_id: None,
        refreshed_from_profile_id: None,
        version_number: None,
        refreshed_at: None,
    };
    svc.repository().insert_style_profile(&card).await.unwrap();
    svc.repository()
        .set_active_style_profile_id(&proj.project_id, Some(profile_id.clone()))
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![mara.character_id.clone()],
            max_character_count: None,
            location_id: gate.location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(4000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    let digest = ctx
        .compact_shelf_digest
        .as_ref()
        .expect("digest present with profile overlay");
    let fishing = digest
        .shelves
        .iter()
        .find(|shelf| shelf.id == "fishing_ending")
        .expect("fishing_ending");
    assert!(!fishing.enabled);
    assert_eq!(
        fishing.profile_overlay,
        Some(spindle_core::style::antislop::ProfileOverlay::Disabled)
    );
    assert!(
        ctx.voice_samples
            .iter()
            .any(|sample| sample.excerpt.contains("Name the tool"))
    );
    assert!(
        ctx.scene_negatives
            .iter()
            .any(|neg| neg.shelf_id.as_deref() == Some("emotion_cocktail"))
    );

    use spindle_core::models::{PrepareSceneInput, SaveVoiceAnchorInput, VoiceAnchorKind};
    let preparation = PrepareSceneInput {
        project_id: proj.project_id.clone(),
        book_number: Some(1),
        chapter_number: Some(1),
        scene_order: Some(1),
        character_ids: vec![mara.character_id],
        location_id: Some(gate.location_id),
        budget_tokens: Some(16_000),
        ..Default::default()
    };
    let public_only = Box::pin(svc.prepare_scene(preparation.clone()))
        .await
        .unwrap();
    assert_eq!(public_only.voice_samples.len(), 2);
    assert!(
        public_only
            .drafting_packet_v1
            .as_ref()
            .unwrap()
            .voice
            .exemplars
            .is_empty()
    );
    let excerpt = format!("The wall answers.\n{}", "壁が鳴る。\n".repeat(100));
    svc.save_voice_anchor(SaveVoiceAnchorInput {
        project_id: proj.project_id,
        kind: Some(VoiceAnchorKind::NarratorVoice),
        excerpt: Some(excerpt.clone()),
        ..Default::default()
    })
    .await
    .unwrap();
    let mixed = Box::pin(svc.prepare_scene(preparation)).await.unwrap();
    assert_eq!(mixed.voice_samples.len(), 3);
    assert_eq!(mixed.voice_samples[0].excerpt, excerpt.trim());
    for (kept, original) in mixed.voice_samples[1..]
        .iter()
        .zip(&public_only.voice_samples)
    {
        assert_eq!(kept.source, original.source);
        assert_eq!(kept.excerpt, original.excerpt);
    }
    let exemplars = mixed.drafting_packet_v1.unwrap().voice.exemplars;
    assert_eq!(exemplars.len(), 1);
    assert_eq!(exemplars[0].item.text, excerpt.trim());
    // Quoting every line costs two framing characters before the native preface.
    // The public-only exemplars are already present in the baseline.
    let quoted_chars = excerpt.trim().chars().count() + 2 * excerpt.trim().lines().count();
    let extra = mixed.coverage.estimated_tokens - public_only.coverage.estimated_tokens;
    assert!(
        extra >= quoted_chars.div_ceil(4),
        "mixed coverage charges {extra} tokens for at least {} tokens of native framing and text",
        quoted_chars.div_ceil(4)
    );
}

#[tokio::test]
async fn get_scene_context_expands_budget_for_large_hard_constraints() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterStatePatch, CharacterVoiceProfileData,
        ContextFormat, CreateCharacterInput, CreateLocationInput, CreateWorldRuleInput,
        GetSceneContextInput, WorldStateInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Large Canon".into(),
            project_type: "novel".into(),
            genre: "thriller".into(),
            reader_contract: ReaderContract {
                promise: "Book-scale canon stays available.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();
    let character = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "Keeps continuity pressure high.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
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
        .await
        .unwrap();
    let location = svc
        .create_location(CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A place with a long canon dossier.".into(),
            initial_state: WorldStateInput {
                controlling_faction: None,
                status: None,
                prosperity: None,
                stability: None,
                threat_level: None,
                sensory_details: Vec::new(),
            },
        })
        .await
        .unwrap();
    let long_rule =
        "Mara must preserve every book-scale continuity detail about the Ash Gate. ".repeat(900);
    svc.create_world_rule(CreateWorldRuleInput {
        project_id: proj.project_id.clone(),
        rule_name: "Ash Gate dossier".into(),
        rule_type: "lore".into(),
        description: long_rule.clone(),
        scan_pattern: None,
        relevance_tags: Vec::new(),
        established_in: None,
    })
    .await
    .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character.character_id.clone()],
            max_character_count: None,
            location_id: location.location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(100),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    assert!(
        ctx.hard_constraints
            .iter()
            .any(|constraint| constraint.id == "Ash Gate dossier"
                && constraint.statement == long_rule),
        "oversized world rules are mandatory hard constraints"
    );
    assert!(
        ctx.budget.token_budget.is_some_and(|budget| budget > 100),
        "scene context should expand beyond the preferred budget when canon requires it"
    );
}

#[tokio::test]
async fn get_scene_context_carries_previous_scene_tail_same_chapter() {
    use spindle_core::models::{
        ContentRating, ContextFormat, GetSceneContextInput, SaveSceneDraftInput,
    };

    let (_tmp, svc, project_id, character_id, location_id) = previous_scene_tail_fixture().await;

    // Build prose long enough that the tail must be truncated to <=1200
    // chars. The final ~1400 chars are all multibyte (em-dash + CJK, 3 bytes
    // each), so the byte offset a naive `&s[s.len()-1200..]` byte slice would
    // pick lands *inside* a codepoint (it would panic / split); a
    // char-boundary-safe walk from the END must not.
    let head = "A".repeat(200);
    // 350 * 4 = 1400 multibyte chars, well past the 1200-char tail window.
    let multibyte_run = "—世界—".repeat(350);
    let tail = "闇が迫った——Mara did not flinch.";
    let scene_one_prose = format!("{head}{multibyte_run}{tail}");

    // Guard: a naive `&s[s.len() - 1200..]` byte slice (treating the 1200
    // char budget as a byte count) would land mid-codepoint here, so this
    // test genuinely exercises the char-boundary-safe path rather than
    // passing by accident on ASCII prose.
    let naive_byte_start = scene_one_prose.len() - 1200;
    assert!(
        !scene_one_prose.is_char_boundary(naive_byte_start),
        "test fixture must place the naive byte-slice boundary mid-codepoint"
    );

    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: scene_one_prose.clone(),
        summary: "Mara holds the gate".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let scene_one_id = svc
        .repository
        .find_scene_by_natural_key(
            &project_id,
            &svc.repository
                .get_active_branch(&project_id)
                .await
                .unwrap()
                .id,
            1,
            1,
            1,
        )
        .await
        .unwrap()
        .unwrap()
        .id;

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    let tail_dto = ctx
        .novel
        .previous_scene_tail
        .as_ref()
        .expect("scene 2 should carry the tail of scene 1");
    assert_eq!(tail_dto.scene_id, scene_one_id);
    assert_eq!(tail_dto.chapter_number, 1);
    assert_eq!(tail_dto.scene_order, 1);
    assert!(
        tail_dto.excerpt.chars().count() <= 1200,
        "excerpt must be at most 1200 chars, got {}",
        tail_dto.excerpt.chars().count()
    );
    assert!(
        scene_one_prose.ends_with(&tail_dto.excerpt),
        "excerpt must be the exact final characters of scene 1"
    );
    assert!(
        tail_dto.excerpt.ends_with(tail),
        "excerpt must end with the final characters of scene 1's prose"
    );

    let envelope = svc
        .get_scene_context_envelope(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(
        envelope
            .context_markdown
            .as_deref()
            .is_some_and(|markdown| markdown.contains("PREVIOUS SCENE (closing)")),
        "markdown should carry the previous-scene closing block"
    );
}

#[tokio::test]
async fn get_scene_context_previous_scene_tail_crosses_chapter_boundary() {
    use spindle_core::models::{
        ContentRating, ContextFormat, GetSceneContextInput, SaveSceneDraftInput,
    };

    let (_tmp, svc, project_id, character_id, location_id) = previous_scene_tail_fixture().await;

    // Chapter 1 has two scenes; the last (highest order) is scene 2.
    for (order, text) in [
        (1, "Chapter one opens."),
        (2, "Chapter one closes at the gate."),
    ] {
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: order,
            full_text: text.into(),
            summary: "seed".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();
    }

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    let tail_dto = ctx
        .novel
        .previous_scene_tail
        .as_ref()
        .expect("ch2 scene1 should pull the last scene of ch1");
    assert_eq!(tail_dto.chapter_number, 1);
    assert_eq!(tail_dto.scene_order, 2);
    assert_eq!(tail_dto.excerpt, "Chapter one closes at the gate.");
}

#[tokio::test]
async fn get_scene_context_previous_scene_tail_absent_at_book_start() {
    use spindle_core::models::{
        ContentRating, ContextFormat, GetSceneContextInput, SaveSceneDraftInput,
    };

    let (_tmp, svc, project_id, character_id, location_id) = previous_scene_tail_fixture().await;

    // Save chapter 1 scene 1 itself; requesting context for it must yield
    // no previous scene tail (book start).
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "The very first scene.".into(),
        summary: "opening".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    assert!(
        ctx.novel.previous_scene_tail.is_none(),
        "book-start scene must have no previous-scene tail"
    );

    let envelope = svc
        .get_scene_context_envelope(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(
        envelope
            .context_markdown
            .as_deref()
            .is_some_and(|markdown| !markdown.contains("PREVIOUS SCENE (closing)")),
        "book-start markdown must omit the previous-scene block"
    );
}

#[tokio::test]
async fn get_scene_context_previous_scene_tail_none_when_prose_empty() {
    use spindle_core::models::{
        ContentRating, ContextFormat, GetSceneContextInput, SaveSceneDraftInput,
    };

    let (_tmp, svc, project_id, character_id, location_id) = previous_scene_tail_fixture().await;

    // Previous scene saved with whitespace-only prose.
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "   \n\t  ".into(),
        summary: "blank".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    assert!(
        ctx.novel.previous_scene_tail.is_none(),
        "a whitespace-only previous scene must yield no tail (not an empty excerpt)"
    );
}

#[tokio::test]
async fn get_scene_context_previous_scene_tail_omitted_when_section_disabled() {
    use spindle_core::models::{
        ContentRating, ContextFormat, GetSceneContextInput, SaveSceneDraftInput,
    };

    let (_tmp, svc, project_id, character_id, location_id) = previous_scene_tail_fixture().await;

    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "A prior scene with real prose.".into(),
        summary: "seed".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    // Request a sections list that omits `previous_scene_tail` while still
    // asking for other novel sections.
    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: Some(vec!["reader_contract".into(), "location".into()]),
        })
        .await
        .unwrap();

    assert!(
        ctx.novel.previous_scene_tail.is_none(),
        "previous_scene_tail must be absent when the sections filter omits it"
    );
}

/// A General-rated scene that follows an Explicit one must NOT receive the
/// explicit neighbour's prose: that context is assembled into a draft prompt
/// dispatched to the general-rated (non-explicit-capable) agent. The tail is
/// replaced by the neighbour's stored summary and marked elided.
#[tokio::test]
async fn previous_scene_tail_elides_explicit_prose_for_general_scene() {
    use spindle_core::models::ContentRating;

    let tail = explicit_neighbor_tail_for_planned_scene_two(Some(ContentRating::General))
        .await
        .expect("a general scene should still get a handoff, just not the prose");

    assert!(
        !tail.excerpt.contains("inside her"),
        "explicit neighbour prose leaked into a general-rated scene's context: {}",
        tail.excerpt
    );
    assert!(
        tail.excerpt.contains("finally give in"),
        "elided tail should fall back to the neighbour's summary, got: {}",
        tail.excerpt
    );
    assert!(
        tail.elided_reason.is_some(),
        "an elided tail must say so rather than look like an absent one"
    );
}

/// The mirror case: an Explicit scene following an Explicit one routes to
/// the explicit-capable agent, so the real closing prose must still come
/// through. Elision is a rating boundary, not a blanket filter.
#[tokio::test]
async fn previous_scene_tail_keeps_explicit_prose_for_explicit_scene() {
    use spindle_core::models::ContentRating;

    let tail = explicit_neighbor_tail_for_planned_scene_two(Some(ContentRating::Explicit))
        .await
        .expect("an explicit scene should get the real tail");

    assert!(
        tail.excerpt.contains("inside her"),
        "an explicit scene must still receive its explicit neighbour's prose"
    );
    assert!(
        tail.elided_reason.is_none(),
        "same-clearance handoff must not be marked elided"
    );
}

/// Fail-closed: when the target scene has no planned rating (no plan row,
/// no drafted scene), spindle cannot prove the receiving agent is cleared,
/// so the explicit neighbour is elided rather than gambled.
#[tokio::test]
async fn previous_scene_tail_elides_explicit_prose_when_target_rating_unknown() {
    let tail = explicit_neighbor_tail_for_planned_scene_two(None)
        .await
        .expect("unknown-rating target should still get the summary handoff");

    assert!(
        !tail.excerpt.contains("inside her"),
        "unknown target rating must fail closed, not leak explicit prose"
    );
    assert!(tail.elided_reason.is_some());
}

#[tokio::test]
async fn get_chapter_briefing_assembles_from_real_scene_seed() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterStatePatch, CharacterVoiceProfileData,
        ContentRating, ContextFormat, CreateCharacterInput, CreateLocationInput,
        GetChapterBriefingInput, SaveSceneDraftInput, WorldStateInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Briefing".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Wardens hold the line.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "Warden of the Ash Gate.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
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
        .await
        .unwrap();
    let gate = svc
        .create_location(CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "Wall against the dark.".into(),
            initial_state: WorldStateInput {
                controlling_faction: None,
                status: Some("tense".into()),
                prosperity: None,
                stability: None,
                threat_level: None,
                sensory_details: Vec::new(),
            },
        })
        .await
        .unwrap();
    let _ = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Mara held the line.".into(),
            summary: "Mara holds.".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let briefing = svc
        .get_chapter_briefing(GetChapterBriefingInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            character_ids: vec![mara.character_id.clone()],
            location_id: Some(gate.location_id.clone()),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(6000),
            recent_chapter_limit: None,
            token_budget: None,
        })
        .await
        .unwrap();

    assert_eq!(briefing.scene_seed.scene_order, Some(1));
    assert_eq!(
        briefing.scene_seed.character_ids,
        vec![mara.character_id.clone()]
    );
    assert_eq!(
        briefing.scene_seed.location_id.as_deref(),
        Some(gate.location_id.as_str())
    );
    assert!(briefing.scene_seed.scene_context_available);
    assert!(briefing.briefing_markdown.contains("# Chapter Briefing"));
    assert!(
        briefing.scene_context.is_some(),
        "scene_context should be folded in when scene_order + character_ids + location_id are pinned"
    );
    let digest = briefing
        .compact_shelf_digest
        .as_ref()
        .expect("chapter briefing must carry compact_shelf_digest");
    assert_eq!(digest.shelves.len(), 12);
    assert!(briefing.briefing_markdown.contains("compact_shelf_digest"));
}

#[tokio::test]
async fn briefing_lists_immediately_preceding_chapter_summary() {
    // Defect item 9: briefing chapter 12 right after chapter 11's summary
    // was persisted on the same branch reported "Recent chapter summaries:
    // None recorded before this chapter". The preceding chapter's summary
    // must appear in both the structured output and the markdown.
    use spindle_core::models::{
        ContentRating, ContextFormat, CreateChapterInput, GetChapterBriefingInput,
        SaveSceneDraftInput, SaveSummaryInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "Briefing Recency".into(),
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
    for chapter_number in [11, 12] {
        svc.create_chapter(CreateChapterInput {
            project_id: proj.project_id.clone(),
            book_number: Some(1),
            book_id: None,
            chapter_number: Some(chapter_number),
            title: None,
        })
        .await
        .unwrap();
    }
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 11,
        chapter_id: None,
        scene_order: 1,
        full_text: "Chapter eleven prose.".into(),
        summary: "ch11 scene".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.save_summary(SaveSummaryInput {
        generated_for_branch: None,
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 11,
        entity_type: None,
        entity_id: None,
        summary: "Chapter 11: the drawer stayed shut.".into(),
        key_events: vec!["drawer held".into()],
        character_changes: Vec::new(),
        relationship_shifts: Vec::new(),
        arc_advances: Vec::new(),
        promise_events: Vec::new(),
    })
    .await
    .unwrap();

    let briefing = svc
        .get_chapter_briefing(GetChapterBriefingInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 12,
            scene_order: None,
            character_ids: Vec::new(),
            location_id: None,
            format: Some(ContextFormat::Markdown),
            budget_tokens: None,
            recent_chapter_limit: None,
            token_budget: None,
        })
        .await
        .unwrap();

    assert!(
        briefing
            .recent_chapter_summaries
            .iter()
            .any(|summary| summary.book_number == 1 && summary.chapter_number == 11),
        "chapter 11's summary must be listed for chapter 12's briefing: {:?}",
        briefing.recent_chapter_summaries
    );
    assert!(
        briefing
            .briefing_markdown
            .contains("Book 1 Chapter 11: Chapter 11: the drawer stayed shut."),
        "markdown must render the preceding summary, got:\n{}",
        briefing.briefing_markdown
    );
    assert!(
        !briefing
            .briefing_markdown
            .contains("None recorded before this chapter"),
        "markdown must not claim no summaries exist:\n{}",
        briefing.briefing_markdown
    );
}

#[tokio::test]
async fn scene_context_surfaces_in_world_time_hard_constraint() {
    use spindle_core::models::{
        CalendarDef, ContentRating, ContextFormat, GetSceneContextInput, SaveSceneDraftInput,
        StoryClock,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "ctx-clock".into(),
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
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "The market opened.".into(),
            summary: "s".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let repo = svc.repository();
    let branch_id = repo.get_scene(&scene.scene_id).await.unwrap().branch_id;
    let calendar = CalendarDef {
        days_per_week: 7,
        hours_per_day: 24,
        week_day_names: Vec::new(),
        months: Vec::new(),
        days_per_year: 365,
        epoch_label: Some("Founding".into()),
        leap_rule: Default::default(),
    };
    repo.upsert_project_calendar(&proj.project_id, &calendar)
        .await
        .unwrap();
    repo.upsert_scene_clock(
        &scene.scene_id,
        &proj.project_id,
        &branch_id,
        &StoryClock {
            day_index: Some(42),
            ..Default::default()
        },
        None,
        Some("main"),
    )
    .await
    .unwrap();

    let location = svc
        .create_location(spindle_core::models::CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Market".into(),
            kind: "city".into(),
            realm: None,
            summary: "A market square.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    assert!(
        ctx.hard_constraints
            .iter()
            .any(|c| c.statement.contains("IN-WORLD TIME") || c.id.contains("IN-WORLD TIME")),
        "scene context should surface the in-world time hard constraint: {:?}",
        ctx.hard_constraints
    );
}

/// Drafting the next scene must surface the PREVIOUS scene's end clock plus
/// the grounding instruction to anchor when this scene takes place and to
/// signal any elapsed time — the pre-draft half of temporal grounding.
#[tokio::test]
async fn scene_context_surfaces_prior_scene_temporal_anchor() {
    use spindle_core::models::{
        CalendarDef, ContentRating, ContextFormat, GetChapterBriefingInput, GetSceneContextInput,
        SaveSceneDraftInput, StoryClock,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "anchor".into(),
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
    let draft = |order: i32| SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: order,
        full_text: "Placeholder prose.".into(),
        summary: "s".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    };
    let scene1 = svc.save_scene_draft(draft(1)).await.unwrap();
    let _scene2 = svc.save_scene_draft(draft(2)).await.unwrap();

    let repo = svc.repository();
    let branch_id = repo.get_scene(&scene1.scene_id).await.unwrap().branch_id;
    let calendar = CalendarDef {
        days_per_week: 7,
        hours_per_day: 24,
        week_day_names: Vec::new(),
        months: Vec::new(),
        days_per_year: 365,
        epoch_label: None,
        leap_rule: Default::default(),
    };
    repo.upsert_project_calendar(&proj.project_id, &calendar)
        .await
        .unwrap();
    // Scene 1 ends on day 5, evening (18:00). Scene 2 is not yet clocked.
    repo.upsert_scene_clock(
        &scene1.scene_id,
        &proj.project_id,
        &branch_id,
        &StoryClock {
            day_index: Some(5),
            time_of_day: Some(18 * 60),
            ..Default::default()
        },
        None,
        Some("main"),
    )
    .await
    .unwrap();

    let location = svc
        .create_location(spindle_core::models::CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Quay".into(),
            kind: "city".into(),
            realm: None,
            summary: "A harbour quay.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id: location.location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    let anchor = ctx
        .hard_constraints
        .iter()
        .find(|c| c.id.contains("IN-WORLD TIME"))
        .expect("temporal anchor hard constraint must be present");
    let lower = anchor.statement.to_lowercase();
    assert!(
        lower.contains("previous scene") && lower.contains("day 5"),
        "anchor must name the previous scene's end clock: {}",
        anchor.statement
    );
    assert!(
        lower.contains("transition") || lower.contains("scene break"),
        "anchor must instruct the writer to signal elapsed time: {}",
        anchor.statement
    );

    // The same anchor must reach get_chapter_briefing (which the brief /
    // Grok path pulls), inherited from the bundled scene context.
    let briefing = svc
        .get_chapter_briefing(GetChapterBriefingInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(2),
            character_ids: Vec::new(),
            location_id: Some(location.location_id),
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            recent_chapter_limit: None,
            token_budget: None,
        })
        .await
        .unwrap();
    assert!(
        briefing
            .hard_constraints
            .iter()
            .any(|c| c.id.contains("IN-WORLD TIME")
                && c.statement.to_lowercase().contains("previous scene")),
        "chapter briefing must inherit the temporal anchor: {:?}",
        briefing.hard_constraints
    );
}

#[tokio::test]
async fn scene_context_surfaces_economy_price_fact() {
    use spindle_core::models::{ContextFormat, GetSceneContextInput};

    let (_tmp, svc) = fresh_service().await;
    let (project_id, location_id) =
        project_with_economy_price_fact(&svc, "ctx-economy-price").await;

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    // The economy-scoped price fact must ride the never-trimmed hard-constraint
    // path, so the drafting model can't contradict the price it set last chapter.
    assert!(
        ctx.hard_constraints
            .iter()
            .any(|c| c.id == "bread_price" && c.statement.contains("silver")),
        "scene context should surface the economy price fact as a hard constraint: {:?}",
        ctx.hard_constraints
    );
}

#[tokio::test]
async fn scene_context_surfaces_economy_lore() {
    use spindle_core::models::{ContextFormat, GetSceneContextInput};

    let (_tmp, svc) = fresh_service().await;
    let (project_id, location_id) = project_with_economy_price_fact(&svc, "ctx-economy-lore").await;

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    // The Economy entity (static lore) is surfaced so the drafting model knows
    // what trade system / currency is in play.
    assert!(
        ctx.novel
            .economy_briefing
            .iter()
            .any(|e| e.name == "River Mark" && e.currency.as_deref() == Some("silver marks")),
        "scene context should surface the economy lore in economy_briefing: {:?}",
        ctx.novel.economy_briefing
    );
}

#[tokio::test]
async fn writer_state_surfaces_economy_price_fact() {
    use spindle_core::models::GetWriterStateInput;

    let (_tmp, svc) = fresh_service().await;
    let (project_id, _location_id) =
        project_with_economy_price_fact(&svc, "ws-economy-price").await;

    let ws = svc
        .get_writer_state(GetWriterStateInput {
            project_id: project_id.clone(),
            branch_id: None,
            at_scene_id: None,
            format: None,
            budget_tokens: None,
            include_subjects: None,
            include_recent_activity: None,
            recent_activity_limit: None,
        })
        .await
        .unwrap();

    // The re-anchor packet should surface current named prices so the writer
    // (and the authoring loop) stay consistent with the economy.
    assert!(
        ws.hard_constraints
            .iter()
            .any(|c| c.id == "bread_price" && c.statement.contains("silver")),
        "writer state should surface the economy price fact as a hard constraint: {:?}",
        ws.hard_constraints
    );
}

#[tokio::test]
async fn scene_context_surfaces_quantity_state_hard_constraint() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, CommitQuantityStateInput,
        ContextFormat, CreateCharacterInput, CreateLocationInput, GetSceneContextInput,
        QuantityState,
    };

    let (_tmp, svc) = fresh_service().await;
    let project_id = project_with_wealth_scheme(&svc, "qty-ctx").await;

    let character = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project_id.clone(),
            name: "Hero".into(),
            summary: "the hero".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    svc.commit_quantity_state(CommitQuantityStateInput {
        project_id: project_id.clone(),
        subject_table: "character".into(),
        subject_id: character.character_id.clone(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            band: Some("comfortable".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let location = svc
        .create_location(CreateLocationInput {
            project_id: project_id.clone(),
            name: "Market".into(),
            kind: "city".into(),
            realm: None,
            summary: "A market square.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character.character_id.clone()],
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    assert!(
        ctx.hard_constraints
            .iter()
            .any(|c| c.id == "[WEALTH/STATE]" && c.statement.contains("comfortable")),
        "scene context should surface the quantity-state hard constraint: {:?}",
        ctx.hard_constraints
    );
}

#[tokio::test]
async fn scene_context_quantity_constraint_shows_book_trajectory() {
    use spindle_core::models::{
        CommitQuantityStateInput, ContextFormat, CreateLocationInput, GetSceneContextInput,
        QuantityState,
    };

    let (_tmp, svc) = fresh_service().await;
    let project_id = project_with_wealth_scheme(&svc, "qty-trajectory").await;
    let hero = seed_character(&svc, &project_id, "Hero").await;

    let commit = |chapter: i32, band: &str| CommitQuantityStateInput {
        project_id: project_id.clone(),
        subject_table: "character".into(),
        subject_id: hero.clone(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: chapter,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            band: Some(band.into()),
            ..Default::default()
        },
    };
    // Climbs one tier (destitute -> comfortable): a clean arc, no drift.
    svc.commit_quantity_state(commit(1, "destitute"))
        .await
        .unwrap();
    svc.commit_quantity_state(commit(3, "comfortable"))
        .await
        .unwrap();

    let location = svc
        .create_location(CreateLocationInput {
            project_id: project_id.clone(),
            name: "Market".into(),
            kind: "city".into(),
            realm: None,
            summary: "A market.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 5,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![hero.clone()],
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    let wealth = ctx
        .hard_constraints
        .iter()
        .find(|c| c.id == "[WEALTH/STATE]")
        .expect("wealth/state hard constraint present");
    assert!(
        wealth.statement.contains("destitute → comfortable"),
        "constraint should show the per-book trajectory: {}",
        wealth.statement
    );
}

#[tokio::test]
async fn scene_context_surfaces_story_so_far_digest() {
    use spindle_core::models::{
        ContentRating, ContextFormat, GetSceneContextInput, SaveSceneDraftInput, SaveSummaryInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "sofar".into(),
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
    // A scene establishes chapter 1; a summary builds the book digest.
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "x".into(),
        summary: "s".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.repository()
        .save_summary(&SaveSummaryInput {
            generated_for_branch: None,
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            entity_type: None,
            entity_id: None,
            summary: "The kingdom fell to the Ashlords".into(),
            key_events: Vec::new(),
            character_changes: Vec::new(),
            relationship_shifts: Vec::new(),
            arc_advances: Vec::new(),
            promise_events: Vec::new(),
        })
        .await
        .unwrap();
    let location = svc
        .create_location(spindle_core::models::CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Keep".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A keep.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            chapter_id: None,
            scene_order: 1,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(
        ctx.hard_constraints
            .iter()
            .any(|c| c.statement.contains("STORY SO FAR") && c.statement.contains("Ashlords")),
        "scene context should surface the story-so-far digest: {:?}",
        ctx.hard_constraints
    );
}

#[tokio::test]
async fn scene_context_surfaces_semantic_references() {
    use crate::ai::SearchDocument;
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContextFormat,
        CreateCharacterInput, CreateLocationInput, GetSceneContextInput, WorldStateInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "semrefs".into(),
            project_type: "novel".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "Oathbound wardens hold the line.".into(),
                style_notes: Vec::new(),
                boundaries: Vec::new(),
            },
        })
        .await
        .unwrap();

    let mara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: proj.project_id.clone(),
            name: "Mara".into(),
            summary: "Oathbound warden who holds the Ash Gate against the dark.".into(),
            role: "protagonist".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap();

    let gate = svc
        .create_location(CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Ash Gate".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A blackened wall holding back the dark.".into(),
            initial_state: WorldStateInput::default(),
        })
        .await
        .unwrap();

    let branch = svc
        .repository()
        .get_active_branch(&proj.project_id)
        .await
        .unwrap();

    // Seed three embeddings on the active branch:
    //  - Mara herself (must be EXCLUDED — she's a present-scene entity)
    //  - a topically-overlapping faction (must SURFACE — distant but related)
    //  - an unrelated scribe (allowed, but ranked far)
    let faction_id = "world_rule:oath-wardens";
    let scribe_id = "character:aldric-scribe";
    for (id, doc) in [
        (
            mara.character_id.as_str(),
            SearchDocument {
                entity_table: "character".into(),
                title: "Mara".into(),
                excerpt: "oath warden".into(),
                content: "Mara, oathbound warden, holds the Ash Gate against the dark.".into(),
            },
        ),
        (
            faction_id,
            SearchDocument {
                entity_table: "world_rule".into(),
                title: "Oath Wardens".into(),
                excerpt: "the order that holds the gate".into(),
                content: "The Oath Wardens are oathbound to hold the Ash Gate against the dark."
                    .into(),
            },
        ),
        (
            scribe_id,
            SearchDocument {
                entity_table: "character".into(),
                title: "Aldric".into(),
                excerpt: "scribe".into(),
                content: "Aldric copies old maps by candlelight; ink stains his cuffs.".into(),
            },
        ),
    ] {
        svc.repository()
            .upsert_search_embedding_document(&proj.project_id, &branch.id, id, &doc)
            .await
            .unwrap();
    }

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![mara.character_id.clone()],
            max_character_count: None,
            location_id: gate.location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: Some(vec!["semantic_references".into()]),
        })
        .await
        .unwrap();

    let refs = &ctx.novel.semantic_references;
    assert!(
        refs.iter().any(|r| r.entity_id == faction_id),
        "topically-related distant canon should surface: {refs:?}"
    );
    assert!(
        !refs.iter().any(|r| r.entity_id == mara.character_id),
        "a present-scene character must be excluded from recall: {refs:?}"
    );
    assert!(
        !refs.iter().any(|r| r.entity_id == gate.location_id),
        "the present location must be excluded from recall: {refs:?}"
    );
    // The overlapping faction must outrank the unrelated scribe.
    let faction_score = refs
        .iter()
        .find(|r| r.entity_id == faction_id)
        .map(|r| r.score)
        .expect("faction must be present");
    if let Some(scribe) = refs.iter().find(|r| r.entity_id == scribe_id) {
        assert!(
            faction_score > scribe.score,
            "related canon must outrank unrelated canon: {refs:?}"
        );
    }
}

#[tokio::test]
async fn scene_context_renders_open_threads_line() {
    use spindle_core::models::{
        ContentRating, ContextFormat, CreateNarrativePromiseInput, GetSceneContextInput,
        SaveSceneDraftInput, SaveSummaryInput, StoryPlacement,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "threadctx".into(),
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

    svc.create_narrative_promise(CreateNarrativePromiseInput {
        project_id: proj.project_id.clone(),
        promise_type: "setup".into(),
        description: "the oath sworn at the gate must be kept".into(),
        planted_at: StoryPlacement {
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(0),
            note: None,
        },
        planned_payoff: None,
        notes: Vec::new(),
    })
    .await
    .unwrap();

    // Book 1 scene + summary → builds the book-1 digest with open threads.
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "x".into(),
        summary: "s".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.repository()
        .save_summary(&SaveSummaryInput {
            generated_for_branch: None,
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            entity_type: None,
            entity_id: None,
            summary: "The oath is sworn".into(),
            key_events: Vec::new(),
            character_changes: Vec::new(),
            relationship_shifts: Vec::new(),
            arc_advances: Vec::new(),
            promise_events: Vec::new(),
        })
        .await
        .unwrap();
    let location = svc
        .create_location(spindle_core::models::CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Keep".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A keep.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    // Ask for context in book 2 → prior book-1 digest (with threads) surfaces.
    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 2,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(
        ctx.hard_constraints.iter().any(|c| {
            c.statement.contains("STORY SO FAR")
                && c.statement.contains("Open threads:")
                && c.statement
                    .contains("the oath sworn at the gate must be kept")
        }),
        "story-so-far should carry the open-threads line naming the promise: {:?}",
        ctx.hard_constraints
    );
}

#[tokio::test]
async fn scene_context_omits_open_threads_when_all_resolved() {
    use spindle_core::models::{
        ContentRating, ContextFormat, CreateNarrativePromiseInput, GetSceneContextInput,
        SaveSceneDraftInput, SaveSummaryInput, StoryPlacement, UpdatePromiseStatusInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "noThreads".into(),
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

    let promise = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: proj.project_id.clone(),
            promise_type: "setup".into(),
            description: "a promise that gets paid off".into(),
            planted_at: StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(0),
                note: None,
            },
            planned_payoff: None,
            notes: Vec::new(),
        })
        .await
        .unwrap();
    svc.update_promise_status(UpdatePromiseStatusInput {
        narrative_promise_id: promise.narrative_promise_id,
        status: "paid_off".into(),
        note: None,
        ..Default::default()
    })
    .await
    .unwrap();

    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "x".into(),
        summary: "s".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    let repo = svc.repository();
    let branch = repo.get_active_branch(&proj.project_id).await.unwrap();
    repo.save_summary(&SaveSummaryInput {
        generated_for_branch: None,
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        entity_type: None,
        entity_id: None,
        summary: "Everything resolves".into(),
        key_events: Vec::new(),
        character_changes: Vec::new(),
        relationship_shifts: Vec::new(),
        arc_advances: Vec::new(),
        promise_events: Vec::new(),
    })
    .await
    .unwrap();

    let digests = repo
        .list_book_digests_by_project_and_branch(&proj.project_id, &branch.id)
        .await
        .unwrap();
    assert_eq!(digests.len(), 1);
    assert!(
        digests[0].open_threads.is_empty(),
        "no open threads when all resolved: {:?}",
        digests[0].open_threads
    );

    let location = svc
        .create_location(spindle_core::models::CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Keep".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A keep.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();
    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 2,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(
        !ctx.hard_constraints
            .iter()
            .any(|c| c.statement.contains("Open threads:")),
        "no open-threads line when nothing is open: {:?}",
        ctx.hard_constraints
    );
}

#[tokio::test]
async fn scene_context_open_threads_respects_per_book_cap_with_multibyte() {
    use spindle_core::models::{
        ContentRating, ContextFormat, CreateNarrativePromiseInput, GetSceneContextInput,
        SaveSceneDraftInput, SaveSummaryInput, StoryPlacement,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "capThreads".into(),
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

    // 15 promises with long multibyte (em-dash / CJK) descriptions.
    for n in 0..15 {
        svc.create_narrative_promise(CreateNarrativePromiseInput {
            project_id: proj.project_id.clone(),
            promise_type: "setup".into(),
            description: format!("約束{n:02}—a long thread {}", "字".repeat(60)),
            planted_at: StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(0),
                note: None,
            },
            planned_payoff: None,
            notes: Vec::new(),
        })
        .await
        .unwrap();
    }

    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "x".into(),
        summary: "s".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.repository()
        .save_summary(&SaveSummaryInput {
            generated_for_branch: None,
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            entity_type: None,
            entity_id: None,
            summary: "多くの約束".into(),
            key_events: Vec::new(),
            character_changes: Vec::new(),
            relationship_shifts: Vec::new(),
            arc_advances: Vec::new(),
            promise_events: Vec::new(),
        })
        .await
        .unwrap();
    let location = svc
        .create_location(spindle_core::models::CreateLocationInput {
            project_id: proj.project_id.clone(),
            name: "Keep".into(),
            kind: "fortress".into(),
            realm: None,
            summary: "A keep.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: proj.project_id.clone(),
            book_number: 2,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: Vec::new(),
            max_character_count: None,
            location_id: location.location_id,
            format: Some(ContextFormat::Json),
            budget_tokens: None,
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    let sofar = ctx
        .hard_constraints
        .iter()
        .find(|c| c.statement.contains("STORY SO FAR"))
        .expect("story-so-far present");
    // The rendered per-book section must stay within the 700-char cap. The
    // statement wraps one book section, so its non-header body is bounded.
    // Assert the whole statement is valid UTF-8 (guaranteed) and that the
    // book-1 section is inside the per-book budget.
    let body = sofar.statement.as_str();
    assert!(body.is_char_boundary(body.len()), "valid UTF-8 boundary");
    // Book section header + synopsis + threads must not exceed per-book cap.
    // Locate the "Book 1" section and measure to end (single book here).
    let section = body
        .find("Book 1")
        .map(|i| &body[i..])
        .expect("book 1 section present");
    assert!(
        section.len() <= 700 + "Book 1 (through ch 1): ".len(),
        "per-book section within cap: {} bytes",
        section.len()
    );
}

/// T-109 test 1: three annotated prior chapters (0.6/0.45/0.3) feed forward a
/// falling-intensity trend directive into a chapter-4 scene context.
#[tokio::test]
async fn scene_context_feeds_forward_falling_intensity_trend() {
    let (_tmp, svc, project_id, character_id, location_id) = pacing_feed_forward_fixture().await;
    for (chapter, intensity) in [(1, 0.6_f64), (2, 0.45), (3, 0.3)] {
        seed_annotated_chapter(&svc, &project_id, chapter, Some(intensity)).await;
    }

    let ctx = scene_context_for_chapter(&svc, &project_id, &character_id, &location_id, 4).await;

    let trend = ctx
        .novel
        .realized_intensity_trend
        .as_ref()
        .expect("chapter-4 scene context should carry a realized-intensity trend directive");
    assert!(
        trend.contains("0.60 → 0.45 → 0.30"),
        "trend directive must state the last-3-chapter sequence: {trend}"
    );
    assert!(
        trend.contains("falling"),
        "trend directive must name the falling direction: {trend}"
    );
}

#[tokio::test]
async fn scene_context_intensity_drops_rewritten_source_from_pacing() {
    let (_tmp, svc, project_id, character_id, location_id) = pacing_feed_forward_fixture().await;
    for (chapter, intensity) in [(1, 0.6), (2, 0.45), (3, 0.3)] {
        seed_annotated_chapter(&svc, &project_id, chapter, Some(intensity)).await;
    }
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 2,
        scene_order: 1,
        full_text: "The rewritten scene slows down at the gate.".into(),
        summary: "A new scene.".into(),
        ..Default::default()
    })
    .await
    .unwrap();

    let ctx = scene_context_for_chapter(&svc, &project_id, &character_id, &location_id, 4).await;
    let trend = ctx.novel.realized_intensity_trend.unwrap();
    assert!(trend.contains("0.60 → 0.30"), "{trend}");
    assert!(!trend.contains("0.45"), "{trend}");
    assert!(trend.contains("latest 2 measured chapters"), "{trend}");
}

/// T-109 test 2: no prior annotations → no trend directive at all.
#[tokio::test]
async fn scene_context_omits_trend_when_no_prior_annotations() {
    let (_tmp, svc, project_id, character_id, location_id) = pacing_feed_forward_fixture().await;
    // Chapters exist but carry no intensity annotations at all.
    for chapter in 1..=3 {
        seed_annotated_chapter(&svc, &project_id, chapter, None).await;
    }

    let ctx = scene_context_for_chapter(&svc, &project_id, &character_id, &location_id, 4).await;

    assert!(
        ctx.novel.realized_intensity_trend.is_none(),
        "no annotated prior chapters must yield no trend directive: {:?}",
        ctx.novel.realized_intensity_trend
    );
}

/// T-109 test 3: exactly one annotated prior chapter → single-value directive
/// with NO rising/falling/flat wording.
#[tokio::test]
async fn scene_context_single_prior_chapter_states_value_without_direction() {
    let (_tmp, svc, project_id, character_id, location_id) = pacing_feed_forward_fixture().await;
    seed_annotated_chapter(&svc, &project_id, 1, Some(0.42)).await;

    let ctx = scene_context_for_chapter(&svc, &project_id, &character_id, &location_id, 2).await;

    let trend = ctx
        .novel
        .realized_intensity_trend
        .as_ref()
        .expect("a single annotated prior chapter should still surface its mean");
    assert!(
        trend.contains("0.42"),
        "single-chapter directive must state the mean: {trend}"
    );
    assert!(
        !trend.contains("rising") && !trend.contains("falling") && !trend.contains("flat"),
        "single-chapter directive must make no trend claim: {trend}"
    );
}

/// T-109 test 4: a chapter whose only annotation has NULL intensity is treated
/// as unannotated and excluded from the trend window. Representable because
/// `scene_beat_annotation.intensity` is nullable (V0019).
#[tokio::test]
async fn scene_context_excludes_all_null_intensity_chapter_from_window() {
    let (_tmp, svc, project_id, character_id, location_id) = pacing_feed_forward_fixture().await;
    // Chapter 1 annotated (0.6); chapter 2 annotated but intensity NULL;
    // chapter 3 annotated (0.3). The window for chapter 4 must skip chapter 2.
    seed_annotated_chapter(&svc, &project_id, 1, Some(0.6)).await;
    seed_annotated_chapter(&svc, &project_id, 2, None).await;
    seed_annotated_chapter(&svc, &project_id, 3, Some(0.3)).await;

    let ctx = scene_context_for_chapter(&svc, &project_id, &character_id, &location_id, 4).await;

    let trend = ctx
        .novel
        .realized_intensity_trend
        .as_ref()
        .expect("chapter-4 scene context should carry a trend directive");
    // Only the two annotated chapters (0.60 and 0.30) form the sequence; the
    // NULL chapter contributes no value.
    assert!(
        trend.contains("0.60 → 0.30"),
        "all-NULL chapter must be excluded from the window: {trend}"
    );
    assert!(
        !trend.contains("0.45") && !trend.contains("0.00"),
        "the NULL chapter must not appear as a value: {trend}"
    );
}

#[tokio::test]
async fn scene_context_hydrates_plan_targeted_active_threads() {
    use spindle_core::models::{
        ContextFormat, CreateConflictInput, CreateMotifInput, CreatePlotLineInput,
        CreateThemeInput, GetSceneContextInput, PlanChapterInput, PlanChapterSceneInput,
        StatedConsequence,
    };

    let (_tmp, svc) = fresh_service().await;
    let (project_id, character_id, location_id) =
        active_threads_base(&svc, "Active Threads Scene").await;

    let theme = svc
        .create_theme(CreateThemeInput {
            project_id: project_id.clone(),
            theme_statement: "Duty devours the self.".into(),
            thesis_antithesis: "duty vs freedom".into(),
            introduction_point: None,
            resolution_point: None,
        })
        .await
        .unwrap();
    let conflict = svc
        .create_conflict(CreateConflictInput {
            project_id: project_id.clone(),
            name: "Mara vs Wraith".into(),
            conflict_type: "person-vs-supernatural".into(),
            stakes: "The village burns if she fails.".into(),
            escalation_stages: Vec::new(),
            expected_total_cycles: None,
            try_fail_cycles: Vec::new(),
            stated_consequences: vec![StatedConsequence {
                description: "The ward will shatter by dawn.".into(),
                stated_at: None,
                must_demonstrate_by: None,
                delivered: false,
            }],
        })
        .await
        .unwrap();
    let plot_line = svc
        .create_plot_line(CreatePlotLineInput {
            project_id: project_id.clone(),
            name: "The Sundering".into(),
            plot_type: "main".into(),
            summary: "The dark returns to reclaim the world.".into(),
            status: Some("rising".into()),
            convergence_points: Vec::new(),
            connected_conflict_ids: Vec::new(),
            connected_theme_ids: Vec::new(),
        })
        .await
        .unwrap();
    let motif = svc
        .create_motif(CreateMotifInput {
            project_id: project_id.clone(),
            name: "Cold iron".into(),
            description: "Iron that never warms.".into(),
            max_uses_per_chapter: Some(2),
            connected_theme_ids: vec![theme.theme_id.clone()],
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(character_id.clone()),
        synopsis: "Mara holds the gate.".into(),
        target_theme_ids: vec![theme.theme_id.clone()],
        target_conflict_ids: vec![conflict.conflict_id.clone()],
        target_plot_line_ids: vec![plot_line.plot_line_id.clone()],
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: vec!["arrival".into()],
            character_ids: vec![character_id.clone()],
            purpose: "establishing".into(),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    let threads = &ctx.novel.active_threads;
    assert_eq!(threads.len(), 4, "all four targeted threads hydrate");
    let by_kind = |kind: &str| threads.iter().find(|t| t.kind == kind).unwrap();
    assert_eq!(by_kind("theme").id, theme.theme_id);
    assert_eq!(by_kind("theme").name, "Duty devours the self.");
    assert_eq!(by_kind("theme").statement, "Duty devours the self.");
    let conflict_thread = by_kind("conflict");
    assert_eq!(conflict_thread.name, "Mara vs Wraith");
    assert_eq!(conflict_thread.statement, "The village burns if she fails.");
    assert_eq!(conflict_thread.status, "person-vs-supernatural");
    assert_eq!(
        conflict_thread.next_expectation.as_deref(),
        Some("The ward will shatter by dawn."),
        "undelivered stated consequence surfaces as next expectation"
    );
    let plot_thread = by_kind("plot_line");
    assert_eq!(plot_thread.name, "The Sundering");
    assert_eq!(
        plot_thread.statement,
        "The dark returns to reclaim the world."
    );
    assert_eq!(plot_thread.status, "rising");
    let motif_thread = by_kind("motif");
    assert_eq!(motif_thread.id, motif.motif_id);
    assert_eq!(motif_thread.name, "Cold iron");
    assert_eq!(motif_thread.statement, "Iron that never warms.");
    assert_eq!(
        motif_thread.next_expectation.as_deref(),
        Some("use sparingly: ≤2 per chapter")
    );

    // Deterministic ordering: theme -> conflict -> plot_line -> motif.
    let kinds: Vec<&str> = threads.iter().map(|t| t.kind.as_str()).collect();
    assert_eq!(kinds, vec!["theme", "conflict", "plot_line", "motif"]);

    let envelope = svc
        .get_scene_context_envelope(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(
        envelope
            .context_markdown
            .as_deref()
            .is_some_and(|md| md.contains("ACTIVE THREADS")),
        "rendered scene-context markdown contains an ACTIVE THREADS block"
    );
}

#[tokio::test]
async fn chapter_briefing_hydrates_plan_targeted_active_threads() {
    use spindle_core::models::{
        ContextFormat, CreateThemeInput, GetChapterBriefingInput, PlanChapterInput,
        PlanChapterSceneInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let (project_id, character_id, location_id) =
        active_threads_base(&svc, "Active Threads Briefing").await;

    let theme = svc
        .create_theme(CreateThemeInput {
            project_id: project_id.clone(),
            theme_statement: "The line must hold.".into(),
            thesis_antithesis: "order vs chaos".into(),
            introduction_point: None,
            resolution_point: None,
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(character_id.clone()),
        synopsis: "Mara holds the gate.".into(),
        target_theme_ids: vec![theme.theme_id.clone()],
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: vec!["arrival".into()],
            character_ids: vec![character_id.clone()],
            purpose: "establishing".into(),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let briefing = svc
        .get_chapter_briefing(GetChapterBriefingInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(1),
            character_ids: vec![character_id.clone()],
            location_id: Some(location_id.clone()),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(8000),
            recent_chapter_limit: None,
            token_budget: None,
        })
        .await
        .unwrap();

    assert_eq!(briefing.active_threads.len(), 1);
    assert_eq!(briefing.active_threads[0].kind, "theme");
    assert_eq!(briefing.active_threads[0].id, theme.theme_id);
    assert!(
        briefing.briefing_markdown.contains("ACTIVE THREADS"),
        "briefing markdown contains an ACTIVE THREADS block"
    );
}

#[tokio::test]
async fn scene_context_skips_stale_active_thread_ids() {
    use spindle_core::models::{
        ContextFormat, CreatePlotLineInput, GetSceneContextInput, PlanChapterInput,
        PlanChapterSceneInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let (project_id, character_id, location_id) = active_threads_base(&svc, "Stale Thread").await;

    let plot_line = svc
        .create_plot_line(CreatePlotLineInput {
            project_id: project_id.clone(),
            name: "Live plot".into(),
            plot_type: "main".into(),
            summary: "This one exists.".into(),
            status: Some("rising".into()),
            convergence_points: Vec::new(),
            connected_conflict_ids: Vec::new(),
            connected_theme_ids: Vec::new(),
        })
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(character_id.clone()),
        synopsis: "Mara holds the gate.".into(),
        // A theme id that resolves to nothing plus a real plot line.
        target_theme_ids: vec!["theme:does-not-exist".into()],
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: vec![plot_line.plot_line_id.clone()],
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: vec!["arrival".into()],
            character_ids: vec![character_id.clone()],
            purpose: "establishing".into(),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    assert_eq!(
        ctx.novel.active_threads.len(),
        1,
        "stale theme id is skipped, real plot line survives"
    );
    assert_eq!(ctx.novel.active_threads[0].kind, "plot_line");
    assert_eq!(ctx.novel.active_threads[0].id, plot_line.plot_line_id);
}

#[tokio::test]
async fn scene_context_omits_active_threads_when_no_targets() {
    use spindle_core::models::{
        ContextFormat, GetSceneContextInput, PlanChapterInput, PlanChapterSceneInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let (project_id, character_id, location_id) = active_threads_base(&svc, "No Targets").await;

    svc.plan_chapter(PlanChapterInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(character_id.clone()),
        synopsis: "Mara holds the gate.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: vec!["arrival".into()],
            character_ids: vec![character_id.clone()],
            purpose: "establishing".into(),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(ctx.novel.active_threads.is_empty());

    let envelope = svc
        .get_scene_context_envelope(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();
    assert!(
        envelope
            .context_markdown
            .as_deref()
            .is_some_and(|md| !md.contains("ACTIVE THREADS")),
        "no ACTIVE THREADS header when the vec is empty"
    );
}

#[tokio::test]
async fn scene_context_active_threads_budget_and_ordering() {
    use spindle_core::models::{
        ContextFormat, CreateThemeInput, GetSceneContextInput, PlanChapterInput,
        PlanChapterSceneInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let (project_id, character_id, location_id) = active_threads_base(&svc, "Budget Threads").await;

    // One theme with a very long statement including multibyte chars near
    // the 240-char boundary, to prove char-boundary-safe truncation.
    let long_statement = format!("{}é{}", "a".repeat(239), "b".repeat(4760));
    let long_theme = svc
        .create_theme(CreateThemeInput {
            project_id: project_id.clone(),
            theme_statement: long_statement.clone(),
            thesis_antithesis: "x vs y".into(),
            introduction_point: None,
            resolution_point: None,
        })
        .await
        .unwrap();

    // Seven targeted themes total (the long one + six more) to prove the
    // cap of five and id-ascending order within kind.
    let mut theme_ids = vec![long_theme.theme_id.clone()];
    for i in 0..6 {
        let t = svc
            .create_theme(CreateThemeInput {
                project_id: project_id.clone(),
                theme_statement: format!("Filler theme {i}."),
                thesis_antithesis: "a vs b".into(),
                introduction_point: None,
                resolution_point: None,
            })
            .await
            .unwrap();
        theme_ids.push(t.theme_id);
    }

    svc.plan_chapter(PlanChapterInput {
        project_id: project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(character_id.clone()),
        synopsis: "Mara holds the gate.".into(),
        target_theme_ids: theme_ids.clone(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Mara takes the watch".into(),
            beat_structure: vec!["arrival".into()],
            character_ids: vec![character_id.clone()],
            purpose: "establishing".into(),
            ..Default::default()
        }],
    })
    .await
    .unwrap();

    let ctx = svc
        .get_scene_context(GetSceneContextInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            character_ids: vec![character_id.clone()],
            max_character_count: None,
            location_id: location_id.clone(),
            format: Some(ContextFormat::Json),
            budget_tokens: Some(16000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap();

    let threads = &ctx.novel.active_threads;
    assert_eq!(threads.len(), 5, "cap of five per kind is enforced");

    // Ordered by id ascending within the theme kind.
    let mut expected_ids = theme_ids.clone();
    expected_ids.sort();
    expected_ids.truncate(5);
    let got_ids: Vec<String> = threads.iter().map(|t| t.id.clone()).collect();
    assert_eq!(got_ids, expected_ids, "threads sorted by id ascending");

    // Whichever surviving thread is the long theme must be char-safe and
    // truncated to at most 240 chars.
    if let Some(long) = threads.iter().find(|t| t.id == long_theme.theme_id) {
        assert!(
            long.statement.chars().count() <= 240,
            "statement truncated to 240 chars, got {}",
            long.statement.chars().count()
        );
        // Char-boundary safety: indexing the whole string must succeed.
        assert!(long.statement.is_char_boundary(long.statement.len()));
    }
}

// =========================================================================
// Secret-knowledge gating — Part A (design docs/secret-knowledge-gating-design.md).
// =========================================================================
mod secret_knowledge_gating {
    use super::*;
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating, ContextFormat,
        CreateCharacterInput, CreateLocationInput, GetSceneContextInput, RecordKnowledgeInput,
        RegisterCanonicalFactInput, SaveSceneDraftInput, SecrecyScope, WorldStateInput,
    };

    /// Build a project + one character + a location + a saved scene,
    /// returning (project_id, character_id, scene_id, location_id) used
    /// across the secret-gating tests.
    async fn scaffold(svc: &SqliteSpindleService) -> (String, String, String, String) {
        let proj = svc
            .create_project(CreateProjectInput {
                name: "Secrets".into(),
                project_type: "novel".into(),
                genre: "fantasy".into(),
                reader_contract: ReaderContract {
                    promise: "Nothing stays hidden forever.".into(),
                    style_notes: Vec::new(),
                    boundaries: Vec::new(),
                },
            })
            .await
            .unwrap();
        let mara = svc
            .create_character(CreateCharacterInput {
                aliases: Vec::new(),
                project_id: proj.project_id.clone(),
                name: "Mara".into(),
                summary: "A reincarnated warden who has told no one.".into(),
                role: "protagonist".into(),
                realm: None,
                voice_profile: CharacterVoiceProfileData {
                    tone: None,
                    vocabulary: Vec::new(),
                    sentence_structure: Vec::new(),
                    tics: Vec::new(),
                    forbidden_words: Vec::new(),
                    example_lines: Vec::new(),
                    established_in_scene_id: None,
                    updated_at: None,
                },
                emotional_profile: CharacterEmotionalProfileData {
                    base_emotions: std::collections::BTreeMap::new(),
                    suppressed: Vec::new(),
                    triggers: Vec::new(),
                    defense_mechanisms: Vec::new(),
                    flex_range: None,
                },
                initial_state: None,
            })
            .await
            .unwrap();
        let gate = svc
            .create_location(CreateLocationInput {
                project_id: proj.project_id.clone(),
                name: "Ash Gate".into(),
                kind: "fortress".into(),
                realm: None,
                summary: "A blackened wall holding back the dark.".into(),
                initial_state: WorldStateInput {
                    controlling_faction: None,
                    status: Some("tense".into()),
                    prosperity: None,
                    stability: Some("fragile".into()),
                    threat_level: Some("high".into()),
                    sensory_details: vec!["smell of ash".into()],
                },
            })
            .await
            .unwrap();
        let scene = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 1,
                full_text: "Mara kept her own counsel.".into(),
                summary: "Mara alone.".into(),
                content_rating: ContentRating::General,
                tone: None,
                generation_id: None,
                source_path: None,
                ..Default::default()
            })
            .await
            .unwrap();
        (
            proj.project_id,
            mara.character_id,
            scene.scene_id,
            gate.location_id,
        )
    }

    #[tokio::test]
    async fn review_c2_scene_context_keeps_evolved_secret_out_of_normal_briefing() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;

        let secret_text = "is a reincarnated warden";
        let secret: RegisterCanonicalFactInput = serde_json::from_value(serde_json::json!({
            "project_id":project_id, "scene_id":scene_id, "book_number":1, "chapter_number":1,
            "subject_table":"character", "subject_id":mara, "predicate":"reincarnation",
            "value_text":secret_text, "scope":"evolving",
            "secrecy":{"holder_ids":[mara],"concealment_note":"Deflect dryly."},
        }))
        .unwrap();
        let source_id = svc
            .register_canonical_fact(secret)
            .await
            .unwrap()
            .canonical_fact_id;

        let cast = vec![mara.clone(), bran.clone()];
        let before = context_for(&svc, &project_id, &location_id, cast.clone()).await;
        assert!(
            before
                .context_markdown
                .unwrap()
                .contains("[SECRETS IN PLAY]")
        );
        assert!(
            before
                .novel
                .knowledge_briefing
                .iter()
                .all(|row| !row.fact.contains(secret_text))
        );

        let public: RegisterCanonicalFactInput = serde_json::from_value(serde_json::json!({
            "project_id":project_id, "scene_id":scene_id, "book_number":1, "chapter_number":1,
            "subject_table":"character", "subject_id":mara, "predicate":"reincarnation",
            "value_text":"works as an apprentice", "scope":"evolving",
        }))
        .unwrap();
        svc.register_canonical_fact(public).await.unwrap();
        let persisted = svc
            .repository()
            .get_canonical_fact(&source_id)
            .await
            .unwrap();
        assert!(persisted.secret);
        assert!(persisted.superseded_by.is_none());

        let after = context_for(&svc, &project_id, &location_id, cast).await;
        assert!(
            after
                .novel
                .knowledge_briefing
                .iter()
                .all(|row| !row.fact.contains(secret_text)),
            "secret leaked into ordinary knowledge briefing: {:?}",
            after.novel.knowledge_briefing
        );
        assert!(
            after
                .context_markdown
                .as_ref()
                .unwrap()
                .contains("[SECRETS IN PLAY]")
        );
        assert!(
            !after.novel.subjects.is_empty(),
            "fixture must include subject snapshots"
        );
        assert!(
            after.novel.subjects.iter().all(|subject| subject
                .knowledge()
                .iter()
                .all(|row| !row.fact.contains(secret_text))),
            "secret leaked into a subject's ordinary knowledge"
        );
    }

    /// A1 back-compat/plumbing: a fact registered WITHOUT secrecy reads back
    /// `secret = false` / `concealment_note = None`, and a knowledge row
    /// recorded without a link reads `secret_of_fact_id = None`. This pins
    /// the additive/defaulted schema: pre-V0023 shape is the default shape.
    /// A1 migration back-compat: a row inserted the *pre-V0023 way* (the
    /// INSERT omits `secret` / `concealment_note` / `secret_of_fact_id`
    /// entirely, exactly as a pre-migration binary would) reads back through
    /// the record `TryFrom` with `secret = false`, `concealment_note = None`,
    /// and `secret_of_fact_id = None` — proving the additive migration's
    /// DEFAULT 0 / NULL semantics hold for old rows.

    #[tokio::test]
    async fn pre_v0023_rows_default_to_non_secret() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, character_id, scene_id, _location_id) = scaffold(&svc).await;
        let branch = svc
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let branch_id = branch.id.clone();

        let fact_id = "canonical_fact:pre_v0023".to_string();
        let knowledge_id = "knowledge_fact:pre_v0023".to_string();
        {
            let fact_id = fact_id.clone();
            let knowledge_id = knowledge_id.clone();
            let project_id = project_id.clone();
            let branch_id = branch_id.clone();
            let scene_id = scene_id.clone();
            let character_id = character_id.clone();
            svc.repository()
                .pool()
                .write(move |conn| {
                    // Pre-V0023 canonical_fact INSERT: no secret columns.
                    conn.execute(
                        "INSERT INTO canonical_fact (id, project_id, branch_id, scene_id, \
                             book_number, chapter_number, subject_table, predicate, value_kind, \
                             value_text, aliases, scope, created_at, updated_at) \
                             VALUES (?1, ?2, ?3, ?4, 1, 1, 'project', 'motto', 'string', \
                                     'hold the line', '[]', 'invariant', 0, 0)",
                        rusqlite::params![&fact_id, &project_id, &branch_id, &scene_id],
                    )?;
                    // Pre-V0023 knowledge_fact INSERT: no secret_of_fact_id.
                    conn.execute(
                        "INSERT INTO knowledge_fact (id, project_id, branch_id, character_id, \
                             fact, normalized_fact, source_summary, tags, reader_visible, \
                             created_at, updated_at) \
                             VALUES (?1, ?2, ?3, ?4, 'old fact', 'old fact', 'legacy', '[]', 1, \
                                     0, 0)",
                        rusqlite::params![&knowledge_id, &project_id, &branch_id, &character_id],
                    )?;
                    Ok(())
                })
                .await
                .unwrap();
        }

        let fact = svc.repository().get_canonical_fact(&fact_id).await.unwrap();
        assert!(!fact.secret, "pre-V0023 fact defaults to secret=false");
        assert_eq!(fact.concealment_note, None);

        let knowledge = svc
            .repository()
            .get_knowledge_fact(&knowledge_id)
            .await
            .unwrap();
        assert_eq!(
            knowledge.secret_of_fact_id, None,
            "pre-V0023 knowledge row has no secret link"
        );
    }

    #[tokio::test]
    async fn plain_fact_and_knowledge_default_to_non_secret() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, character_id, scene_id, _location_id) = scaffold(&svc).await;

        let out = svc
            .register_canonical_fact(RegisterCanonicalFactInput {
                project_id: project_id.clone(),
                scene_id: Some(scene_id.clone()),
                book_number: 1,
                chapter_number: 1,
                fact_type: None,
                key: None,
                value: None,
                context: None,
                subject_table: Some("character".into()),
                subject_id: Some(character_id.clone()),
                predicate: Some("eye_color".into()),
                value_kind: Some("string".into()),
                value_text: Some("grey".into()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: None,
                valid_from: None,
                valid_until: None,
                legacy_untyped: None,
                supersedes_fact_id: None,
                secrecy: None,
            })
            .await
            .unwrap();
        let fact = svc
            .repository()
            .get_canonical_fact(&out.canonical_fact_id)
            .await
            .unwrap();
        assert!(!fact.secret, "a fact without secrecy is public");
        assert_eq!(fact.concealment_note, None);

        svc.record_knowledge(RecordKnowledgeInput {
            project_id: project_id.clone(),
            branch_id: None,
            character_id: character_id.clone(),
            fact: "The sky is grey.".into(),
            source_summary: "observation".into(),
            learned_at: None,
            confidence: None,
            tags: Vec::new(),
            reader_visible: true,
            secret_of_fact_id: None,
        })
        .await
        .unwrap();
        let branch = svc
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let rows = svc
            .repository()
            .list_knowledge_facts_by_project_and_branch(&project_id, &branch.id)
            .await
            .unwrap();
        assert!(
            rows.iter().all(|r| r.secret_of_fact_id.is_none()),
            "ordinary knowledge rows carry no secret link"
        );
    }

    /// A2 declaration: registering with `secrecy` marks the fact secret,
    /// stores the concealment note, and writes one linked holder row per
    /// holder_id with `learned_at = None` (always known) and
    /// `reader_visible = true` (dramatic-irony default).
    #[tokio::test]
    async fn declaring_secrecy_writes_linked_holder_rows() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, character_id, scene_id, _location_id) = scaffold(&svc).await;

        let out = svc
            .register_canonical_fact(RegisterCanonicalFactInput {
                project_id: project_id.clone(),
                scene_id: Some(scene_id.clone()),
                book_number: 1,
                chapter_number: 1,
                fact_type: None,
                key: None,
                value: None,
                context: None,
                subject_table: Some("character".into()),
                subject_id: Some(character_id.clone()),
                predicate: Some("reincarnation".into()),
                value_kind: Some("string".into()),
                value_text: Some("is a reincarnated warden".into()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: None,
                valid_from: None,
                valid_until: None,
                legacy_untyped: None,
                supersedes_fact_id: None,
                secrecy: Some(SecrecyScope {
                    holder_ids: vec![character_id.clone()],
                    concealment_note: Some("she deflects with dry humor".into()),
                }),
            })
            .await
            .unwrap();

        let fact = svc
            .repository()
            .get_canonical_fact(&out.canonical_fact_id)
            .await
            .unwrap();
        assert!(fact.secret, "declared fact is secret");
        assert_eq!(
            fact.concealment_note.as_deref(),
            Some("she deflects with dry humor")
        );

        let branch = svc
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let circle = svc
            .repository()
            .secret_circle_members(&project_id, &branch.id, &out.canonical_fact_id)
            .await
            .unwrap();
        assert_eq!(circle.len(), 1, "one holder row written");
        assert_eq!(circle[0].0, character_id);
        assert!(
            circle[0].1.is_none(),
            "declaration-time holder is known from the start (learned_at None)"
        );

        let rows = svc
            .repository()
            .list_knowledge_facts_by_project_and_branch(&project_id, &branch.id)
            .await
            .unwrap();
        let linked = rows
            .iter()
            .find(|r| r.secret_of_fact_id.as_deref() == Some(out.canonical_fact_id.as_str()))
            .expect("linked holder row exists");
        assert!(
            linked.reader_visible,
            "dramatic-irony default is reader-visible"
        );
        assert_eq!(linked.source_summary, "secret declared");
    }

    /// A2 reveal path: `record_knowledge` with a valid `secret_of_fact_id`
    /// expands the circle (the new holder appears with a placement-stamped
    /// learned_at).
    #[tokio::test]
    async fn reveal_expands_circle_with_valid_link() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, character_id, scene_id, _location_id) = scaffold(&svc).await;
        let confidant = svc
            .create_character(CreateCharacterInput {
                aliases: Vec::new(),
                project_id: project_id.clone(),
                name: "Bran".into(),
                summary: "The one she finally tells.".into(),
                role: "supporting".into(),
                realm: None,
                voice_profile: CharacterVoiceProfileData {
                    tone: None,
                    vocabulary: Vec::new(),
                    sentence_structure: Vec::new(),
                    tics: Vec::new(),
                    forbidden_words: Vec::new(),
                    example_lines: Vec::new(),
                    established_in_scene_id: None,
                    updated_at: None,
                },
                emotional_profile: CharacterEmotionalProfileData {
                    base_emotions: std::collections::BTreeMap::new(),
                    suppressed: Vec::new(),
                    triggers: Vec::new(),
                    defense_mechanisms: Vec::new(),
                    flex_range: None,
                },
                initial_state: None,
            })
            .await
            .unwrap();

        let out = svc
            .register_canonical_fact(RegisterCanonicalFactInput {
                project_id: project_id.clone(),
                scene_id: Some(scene_id.clone()),
                book_number: 1,
                chapter_number: 1,
                fact_type: None,
                key: None,
                value: None,
                context: None,
                subject_table: Some("character".into()),
                subject_id: Some(character_id.clone()),
                predicate: Some("reincarnation".into()),
                value_kind: Some("string".into()),
                value_text: Some("is a reincarnated warden".into()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: None,
                valid_from: None,
                valid_until: None,
                legacy_untyped: None,
                supersedes_fact_id: None,
                secrecy: Some(SecrecyScope {
                    holder_ids: vec![character_id.clone()],
                    concealment_note: None,
                }),
            })
            .await
            .unwrap();

        svc.record_knowledge(RecordKnowledgeInput {
            project_id: project_id.clone(),
            branch_id: None,
            character_id: confidant.character_id.clone(),
            fact: "Mara is a reincarnated warden.".into(),
            source_summary: "she finally told him".into(),
            learned_at: Some(StoryPlacement {
                book_number: 1,
                chapter_number: 12,
                scene_order: Some(1),
                note: None,
            }),
            confidence: None,
            tags: Vec::new(),
            reader_visible: true,
            secret_of_fact_id: Some(out.canonical_fact_id.clone()),
        })
        .await
        .unwrap();

        let branch = svc
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let mut circle = svc
            .repository()
            .secret_circle_members(&project_id, &branch.id, &out.canonical_fact_id)
            .await
            .unwrap();
        circle.sort_by(|a, b| a.0.cmp(&b.0));
        assert_eq!(circle.len(), 2, "circle expanded to two members");
        let confidant_entry = circle
            .iter()
            .find(|(id, _)| id == &confidant.character_id)
            .expect("confidant in circle");
        assert_eq!(
            confidant_entry.1.as_ref().map(|p| p.chapter_number),
            Some(12),
            "the reveal is placement-stamped at chapter 12"
        );
    }

    /// A2 reveal validation: a `secret_of_fact_id` pointing at a NON-secret
    /// fact is rejected with a domain error (the reveal would grant
    /// membership in a non-secret).
    #[tokio::test]
    async fn reveal_link_to_non_secret_fact_errors() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, character_id, scene_id, _location_id) = scaffold(&svc).await;

        let public = svc
            .register_canonical_fact(RegisterCanonicalFactInput {
                project_id: project_id.clone(),
                scene_id: Some(scene_id.clone()),
                book_number: 1,
                chapter_number: 1,
                fact_type: None,
                key: None,
                value: None,
                context: None,
                subject_table: Some("character".into()),
                subject_id: Some(character_id.clone()),
                predicate: Some("eye_color".into()),
                value_kind: Some("string".into()),
                value_text: Some("grey".into()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: None,
                valid_from: None,
                valid_until: None,
                legacy_untyped: None,
                supersedes_fact_id: None,
                secrecy: None,
            })
            .await
            .unwrap();

        let err = svc
            .record_knowledge(RecordKnowledgeInput {
                project_id: project_id.clone(),
                branch_id: None,
                character_id: character_id.clone(),
                fact: "grey eyes".into(),
                source_summary: "bogus reveal".into(),
                learned_at: None,
                confidence: None,
                tags: Vec::new(),
                reader_visible: true,
                secret_of_fact_id: Some(public.canonical_fact_id.clone()),
            })
            .await
            .expect_err("linking a reveal to a non-secret fact must error");
        assert!(
            err.to_string().contains("not marked secret"),
            "error names the non-secret cause: {err}"
        );

        let missing = svc
            .record_knowledge(RecordKnowledgeInput {
                project_id: project_id.clone(),
                branch_id: None,
                character_id: character_id.clone(),
                fact: "phantom".into(),
                source_summary: "bogus reveal".into(),
                learned_at: None,
                confidence: None,
                tags: Vec::new(),
                reader_visible: true,
                secret_of_fact_id: Some("canonical_fact:does-not-exist".into()),
            })
            .await
            .expect_err("linking a reveal to a missing fact must error");
        assert!(
            missing
                .to_string()
                .contains("does not reference an existing"),
            "error names the missing cause: {missing}"
        );
    }

    /// A2 retrofit: `canonical_fact.secret` and `.concealment_note` are in
    /// the update_entity allowlist, so an existing public fact can be
    /// retrofitted into a secret without a data migration.
    #[tokio::test]
    async fn update_entity_retrofits_secret_flag() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, character_id, scene_id, _location_id) = scaffold(&svc).await;
        let out = svc
            .register_canonical_fact(RegisterCanonicalFactInput {
                project_id: project_id.clone(),
                scene_id: Some(scene_id.clone()),
                book_number: 1,
                chapter_number: 1,
                fact_type: None,
                key: None,
                value: None,
                context: None,
                subject_table: Some("character".into()),
                subject_id: Some(character_id.clone()),
                predicate: Some("origin".into()),
                value_kind: Some("string".into()),
                value_text: Some("came from the drowned coast".into()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: None,
                valid_from: None,
                valid_until: None,
                legacy_untyped: None,
                supersedes_fact_id: None,
                secrecy: None,
            })
            .await
            .unwrap();

        svc.repository()
            .update_entity_field(
                "canonical_fact",
                &out.canonical_fact_id,
                "secret",
                serde_json::json!(1),
            )
            .await
            .unwrap();
        svc.repository()
            .update_entity_field(
                "canonical_fact",
                &out.canonical_fact_id,
                "concealment_note",
                serde_json::json!("never volunteered"),
            )
            .await
            .unwrap();

        let fact = svc
            .repository()
            .get_canonical_fact(&out.canonical_fact_id)
            .await
            .unwrap();
        assert!(fact.secret, "retrofit set the secret flag");
        assert_eq!(fact.concealment_note.as_deref(), Some("never volunteered"));
    }

    /// A4 no-secrets regression pin (design §5 invariant): a project with
    /// ZERO secret facts produces get_scene_context markdown with no
    /// "[SECRETS" substring, and registering a plain (non-secret) canonical
    /// fact does not change that. Part A does not wire the context gate, so
    /// this passes trivially — it exists to pin the invariant Part B must
    /// inherit (byte-identical no-secrets behavior).
    #[tokio::test]
    async fn no_secrets_context_markdown_has_no_secrets_block() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, character_id, scene_id, location_id) = scaffold(&svc).await;

        // A plain, non-secret canonical fact — the ordinary case.
        svc.register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project_id.clone(),
            scene_id: Some(scene_id.clone()),
            book_number: 1,
            chapter_number: 1,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("character".into()),
            subject_id: Some(character_id.clone()),
            predicate: Some("oath".into()),
            value_kind: Some("string".into()),
            value_text: Some("ash gate warden".into()),
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: None,
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: None,
            secrecy: None,
        })
        .await
        .unwrap();

        let envelope = svc
            .get_scene_context_envelope(GetSceneContextInput {
                project_id: project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 2,
                character_ids: vec![character_id.clone()],
                max_character_count: None,
                location_id: location_id.clone(),
                format: Some(ContextFormat::Markdown),
                budget_tokens: Some(4000),
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        let markdown = envelope
            .context_markdown
            .as_deref()
            .expect("markdown requested");
        assert!(
            !markdown.contains("[SECRETS"),
            "a project with no secret facts must not emit a secrets block"
        );
        assert!(
            markdown.contains("ash gate warden"),
            "the plain canonical fact still renders unchanged"
        );
    }

    // ─────────────────────────────────────────────────────────────────
    // B1: context-gate wiring in get_scene_context (design §2.2).
    // ─────────────────────────────────────────────────────────────────

    use spindle_core::models::{PlanChapterInput, PlanChapterSceneInput, StoryPlacement};

    /// Register `is a reincarnated warden` as a secret held by `holder`.
    /// Returns the canonical_fact_id.
    async fn declare_reincarnation_secret(
        svc: &SqliteSpindleService,
        project_id: &str,
        scene_id: &str,
        subject_id: &str,
        holder: &str,
        concealment_note: Option<&str>,
    ) -> String {
        svc.register_canonical_fact(RegisterCanonicalFactInput {
            project_id: project_id.to_string(),
            scene_id: Some(scene_id.to_string()),
            book_number: 1,
            chapter_number: 1,
            fact_type: None,
            key: None,
            value: None,
            context: None,
            subject_table: Some("character".into()),
            subject_id: Some(subject_id.to_string()),
            predicate: Some("reincarnation".into()),
            value_kind: Some("string".into()),
            value_text: Some("is a reincarnated warden".into()),
            value_number: None,
            value_unit: None,
            value_json: None,
            aliases: Vec::new(),
            scope: None,
            valid_from: None,
            valid_until: None,
            legacy_untyped: None,
            supersedes_fact_id: None,
            secrecy: Some(SecrecyScope {
                holder_ids: vec![holder.to_string()],
                concealment_note: concealment_note.map(str::to_string),
            }),
        })
        .await
        .unwrap()
        .canonical_fact_id
    }

    /// Create a second character (returns the character id).
    async fn make_character(svc: &SqliteSpindleService, project_id: &str, name: &str) -> String {
        svc.create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project_id.to_string(),
            name: name.to_string(),
            summary: format!("{name} is present."),
            role: "supporting".into(),
            realm: None,
            voice_profile: CharacterVoiceProfileData {
                tone: None,
                vocabulary: Vec::new(),
                sentence_structure: Vec::new(),
                tics: Vec::new(),
                forbidden_words: Vec::new(),
                example_lines: Vec::new(),
                established_in_scene_id: None,
                updated_at: None,
            },
            emotional_profile: CharacterEmotionalProfileData {
                base_emotions: std::collections::BTreeMap::new(),
                suppressed: Vec::new(),
                triggers: Vec::new(),
                defense_mechanisms: Vec::new(),
                flex_range: None,
            },
            initial_state: None,
        })
        .await
        .unwrap()
        .character_id
    }

    /// Fetch the chapter-1 scene-2 context envelope for the given cast.
    async fn context_for(
        svc: &SqliteSpindleService,
        project_id: &str,
        location_id: &str,
        character_ids: Vec<String>,
    ) -> spindle_core::models::SceneContextEnvelope {
        svc.get_scene_context_envelope(GetSceneContextInput {
            project_id: project_id.to_string(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            character_ids,
            max_character_count: None,
            location_id: location_id.to_string(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap()
    }

    /// B1 envelope: a non-POV circle member present with an out-of-circle
    /// character in the room → the secret renders in a `[SECRETS IN PLAY]`
    /// hard-constraint block naming the insider (Known ONLY to) and the
    /// unaware character, and it does NOT appear as an ordinary canonical
    /// fact hard-constraint line or read-model entry.
    #[tokio::test]
    async fn envelope_block_renders_and_secret_absent_from_normal_carriers() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;
        let fact_id = declare_reincarnation_secret(
            &svc,
            &project_id,
            &scene_id,
            &mara,
            &mara,
            Some("she deflects with dry humor"),
        )
        .await;

        let envelope = context_for(
            &svc,
            &project_id,
            &location_id,
            vec![mara.clone(), bran.clone()],
        )
        .await;
        let markdown = envelope.context_markdown.as_deref().unwrap();

        assert!(
            markdown.contains("[SECRETS IN PLAY]"),
            "an insider-present secret must render the envelope block: {markdown}"
        );
        assert!(
            markdown.contains("Known ONLY to: Mara"),
            "the block names the insider by name: {markdown}"
        );
        assert!(
            markdown.contains("Present and NOT in the know: Bran"),
            "the block names the unaware present character: {markdown}"
        );
        assert!(
            markdown.contains("must not reference, imply, or react"),
            "the block carries the must-not-reference instruction: {markdown}"
        );
        assert!(
            markdown.contains("she deflects with dry humor"),
            "the concealment note rides the envelope: {markdown}"
        );

        // The secret must NOT appear as an ordinary reincarnation fact line
        // outside the envelope block. The value string appears exactly once
        // (inside the block), never on a plain "**reincarnation**:" line.
        assert!(
            !markdown.contains("**reincarnation**: is a reincarnated warden"),
            "the secret must not render as a normal canonical-fact hard constraint: {markdown}"
        );

        // Structured read models must not carry the secret fact.
        assert!(
            envelope
                .novel
                .subjects
                .iter()
                .flat_map(|s| s.canonical_facts())
                .all(|f| !f.fact.contains("is a reincarnated warden")),
            "subject snapshots must not surface the withheld secret fact"
        );
        let _ = fact_id;
    }

    /// B1 withhold: no circle member present (and no POV insider) → the
    /// secret is stripped from EVERY carrier — markdown, subject snapshots,
    /// and there is no `[SECRETS IN PLAY]` block at all.
    #[tokio::test]
    async fn no_insider_present_withholds_from_all_carriers() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;
        declare_reincarnation_secret(&svc, &project_id, &scene_id, &mara, &mara, None).await;

        // Only Bran (out of circle) is present; Mara is not in the cast and
        // there is no chapter plan POV, so no insider is present.
        let envelope = context_for(&svc, &project_id, &location_id, vec![bran.clone()]).await;
        let markdown = envelope.context_markdown.as_deref().unwrap();

        assert!(
            !markdown.contains("[SECRETS IN PLAY]"),
            "no insider present → no envelope block: {markdown}"
        );
        assert!(
            !markdown.contains("is a reincarnated warden"),
            "the secret text must be absent from the markdown entirely: {markdown}"
        );
        assert!(
            envelope
                .novel
                .subjects
                .iter()
                .flat_map(|s| s.canonical_facts())
                .all(|f| !f.fact.contains("is a reincarnated warden")),
            "the withheld secret must not surface in any subject snapshot"
        );
    }

    /// B1 knowledge-briefing withhold: when a holder's own knowledge row for
    /// the secret would otherwise brief into context but no insider is
    /// present, the briefing entry linked to the secret is stripped too.
    #[tokio::test]
    async fn no_insider_present_withholds_knowledge_briefing_entry() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;
        let fact_id =
            declare_reincarnation_secret(&svc, &project_id, &scene_id, &mara, &mara, None).await;

        // Reveal to Bran at ch 12 — a placement-stamped circle row that also
        // creates a knowledge briefing entry linked to the secret.
        svc.record_knowledge(RecordKnowledgeInput {
            project_id: project_id.clone(),
            branch_id: None,
            character_id: bran.clone(),
            fact: "Mara is a reincarnated warden.".into(),
            source_summary: "she finally told him".into(),
            learned_at: Some(StoryPlacement {
                book_number: 1,
                chapter_number: 12,
                scene_order: Some(1),
                note: None,
            }),
            confidence: None,
            tags: Vec::new(),
            reader_visible: true,
            secret_of_fact_id: Some(fact_id.clone()),
        })
        .await
        .unwrap();

        // Scene is ch 1 scene 2 (cursor before the ch-12 reveal), Bran alone:
        // Bran is not yet in the circle at this cursor, so no insider present.
        let envelope = context_for(&svc, &project_id, &location_id, vec![bran.clone()]).await;
        assert!(
            envelope
                .novel
                .knowledge_briefing
                .iter()
                .all(|item| !item.fact.contains("reincarnated warden")),
            "the secret-linked briefing entry must be withheld when no insider is present"
        );
        let markdown = envelope.context_markdown.as_deref().unwrap();
        assert!(
            !markdown.contains("[SECRETS IN PLAY]"),
            "cursor precedes the reveal → Bran is not an insider → no block: {markdown}"
        );
    }

    /// B1 POV-only: the POV character is the only present circle member →
    /// the envelope carries the private-awareness narration line.
    #[tokio::test]
    async fn pov_only_insider_renders_narration_line() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;
        declare_reincarnation_secret(&svc, &project_id, &scene_id, &mara, &mara, None).await;

        // Chapter plan sets Mara as POV; scene cast has Mara + Bran, so Mara
        // is the only present circle member and is the POV → PovEnvelope.
        svc.plan_chapter(PlanChapterInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(mara.clone()),
            synopsis: "Mara keeps her secret.".into(),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![PlanChapterSceneInput {
                scene_order: 2,
                summary: "Mara and Bran talk".into(),
                beat_structure: vec!["tension".into()],
                character_ids: vec![mara.clone(), bran.clone()],
                purpose: "development".into(),
                ..Default::default()
            }],
        })
        .await
        .unwrap();

        let envelope = context_for(
            &svc,
            &project_id,
            &location_id,
            vec![mara.clone(), bran.clone()],
        )
        .await;
        let markdown = envelope.context_markdown.as_deref().unwrap();
        assert!(
            markdown.contains("[SECRETS IN PLAY]"),
            "the POV insider still gets an envelope: {markdown}"
        );
        assert!(
            markdown.contains("Narration may carry")
                && markdown.contains("private awareness")
                && markdown.contains("dialogue and other characters' behavior must not"),
            "the POV-only variant carries the private-awareness narration line: {markdown}"
        );
    }

    /// B1 flashback cursor: a reveal placed at ch 12 does not make the
    /// recipient an insider for a ch-9-cursor scene drafted later. With the
    /// original holder absent and the recipient present, the recipient is
    /// listed as unaware (or the secret is withheld) — never leaked.
    #[tokio::test]
    async fn flashback_cursor_keeps_future_recipient_unaware() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;
        let fact_id =
            declare_reincarnation_secret(&svc, &project_id, &scene_id, &mara, &mara, None).await;

        // Reveal to Bran at ch 12.
        svc.record_knowledge(RecordKnowledgeInput {
            project_id: project_id.clone(),
            branch_id: None,
            character_id: bran.clone(),
            fact: "Mara is a reincarnated warden.".into(),
            source_summary: "later reveal".into(),
            learned_at: Some(StoryPlacement {
                book_number: 1,
                chapter_number: 12,
                scene_order: Some(1),
                note: None,
            }),
            confidence: None,
            tags: Vec::new(),
            reader_visible: true,
            secret_of_fact_id: Some(fact_id.clone()),
        })
        .await
        .unwrap();

        // A ch-9 scene: cursor precedes the ch-12 reveal. Mara (holder) is
        // present too, so the envelope renders — but Bran must be UNAWARE.
        let envelope = svc
            .get_scene_context_envelope(GetSceneContextInput {
                project_id: project_id.clone(),
                book_number: 1,
                chapter_number: 9,
                chapter_id: None,
                scene_order: 1,
                character_ids: vec![mara.clone(), bran.clone()],
                max_character_count: None,
                location_id: location_id.clone(),
                format: Some(ContextFormat::Markdown),
                budget_tokens: Some(8000),
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        let markdown = envelope.context_markdown.as_deref().unwrap();
        assert!(
            markdown.contains("[SECRETS IN PLAY]"),
            "the holder Mara is present at ch 9 → envelope renders: {markdown}"
        );
        assert!(
            markdown.contains("Present and NOT in the know: Bran"),
            "a ch-12 reveal must not leak backward: Bran is unaware at ch 9: {markdown}"
        );
        assert!(
            !markdown.contains("Known ONLY to: Bran")
                && !markdown.contains("Known ONLY to: Mara, Bran"),
            "Bran must not be listed as an insider before the reveal cursor: {markdown}"
        );
    }

    // ── Item 6: reveal linking in the save_scene_draft continuity package ──
    // The design's path 2 of §2.3: a draft-time on-page reveal flagged in the
    // save's `knowledge_learned` package becomes a knowledge_fact row linked
    // to the secret via `secret_of_fact_id`, learned_at = this scene's
    // placement — expanding the circle from that scene forward.
    use spindle_core::models::KnowledgeLearnedEntry;

    /// Save a scene at (chapter, scene_order) carrying a knowledge_learned
    /// package. Returns the SaveSceneDraftOutput result.
    async fn save_with_knowledge(
        svc: &SqliteSpindleService,
        project_id: &str,
        chapter: i32,
        scene_order: i32,
        knowledge_learned: Vec<KnowledgeLearnedEntry>,
    ) -> anyhow::Result<spindle_core::models::SaveSceneDraftOutput> {
        if chapter > 1 {
            let _ = svc
                .create_chapter(spindle_core::models::CreateChapterInput {
                    project_id: project_id.to_string(),
                    book_id: None,
                    book_number: Some(1),
                    chapter_number: Some(chapter),
                    title: None,
                })
                .await;
        }
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: project_id.to_string(),
            book_number: 1,
            chapter_number: chapter,
            chapter_id: None,
            scene_order,
            full_text: "Mara finally told Bran the truth.".into(),
            summary: "the reveal".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            knowledge_learned,
            ..Default::default()
        })
        .await
    }

    async fn context_at(
        svc: &SqliteSpindleService,
        project_id: &str,
        location_id: &str,
        chapter: i32,
        scene_order: i32,
        character_ids: Vec<String>,
    ) -> spindle_core::models::SceneContextEnvelope {
        svc.get_scene_context_envelope(GetSceneContextInput {
            project_id: project_id.to_string(),
            book_number: 1,
            chapter_number: chapter,
            chapter_id: None,
            scene_order,
            character_ids,
            max_character_count: None,
            location_id: location_id.to_string(),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(8000),
            token_budget: None,
            sections: None,
        })
        .await
        .unwrap()
    }

    /// A reveal flagged in the save package expands the circle: at a later
    /// cursor with the revealed-to character present, the envelope lists them
    /// among the insiders (Known ONLY to), not the unaware.
    #[tokio::test]
    async fn reveal_via_package_expands_circle() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;
        let fact_id =
            declare_reincarnation_secret(&svc, &project_id, &scene_id, &mara, &mara, None).await;

        // Reveal to Bran on-page at chapter 5.
        save_with_knowledge(
            &svc,
            &project_id,
            5,
            1,
            vec![KnowledgeLearnedEntry {
                character_id: bran.clone(),
                fact: "Mara is a reincarnated warden.".into(),
                source_summary: Some("she finally told him".into()),
                secret_of_fact_id: Some(fact_id.clone()),
                reader_visible: Some(true),
            }],
        )
        .await
        .unwrap();

        // Later cursor (ch 6): Bran is now inside the circle.
        let envelope = context_at(
            &svc,
            &project_id,
            &location_id,
            6,
            1,
            vec![mara.clone(), bran.clone()],
        )
        .await;
        let markdown = envelope.context_markdown.as_deref().unwrap();
        assert!(
            markdown.contains("[SECRETS IN PLAY]"),
            "the holder is present → the envelope renders: {markdown}"
        );
        assert!(
            markdown.contains("Known ONLY to: Bran, Mara")
                || markdown.contains("Known ONLY to: Mara, Bran"),
            "the package reveal put Bran inside the circle at a later cursor: {markdown}"
        );
        assert!(
            !markdown.contains("Present and NOT in the know: Bran"),
            "Bran must no longer be listed as unaware after the reveal: {markdown}"
        );
    }

    /// Flashback-safety: learned_at is stamped with the reveal scene's
    /// placement, so a context at an EARLIER cursor still withholds Bran.
    #[tokio::test]
    async fn package_reveal_is_placement_stamped_no_backward_leak() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;
        let fact_id =
            declare_reincarnation_secret(&svc, &project_id, &scene_id, &mara, &mara, None).await;

        save_with_knowledge(
            &svc,
            &project_id,
            5,
            1,
            vec![KnowledgeLearnedEntry {
                character_id: bran.clone(),
                fact: "Mara is a reincarnated warden.".into(),
                source_summary: Some("she finally told him".into()),
                secret_of_fact_id: Some(fact_id.clone()),
                reader_visible: Some(true),
            }],
        )
        .await
        .unwrap();

        // Earlier cursor (ch 2): Bran is NOT yet in the circle.
        let envelope = context_at(
            &svc,
            &project_id,
            &location_id,
            2,
            1,
            vec![mara.clone(), bran.clone()],
        )
        .await;
        let markdown = envelope.context_markdown.as_deref().unwrap();
        assert!(
            markdown.contains("Present and NOT in the know: Bran"),
            "a ch-5 reveal must not leak backward into a ch-2 context: {markdown}"
        );
        assert!(
            !markdown.contains("Known ONLY to: Bran")
                && !markdown.contains("Known ONLY to: Mara, Bran")
                && !markdown.contains("Known ONLY to: Bran, Mara"),
            "Bran must not be an insider before the reveal cursor: {markdown}"
        );
    }

    /// An invalid secret link (pointing at a NON-secret fact) fails the save
    /// with a domain error atomically: no scene row, no knowledge rows.
    #[tokio::test]
    async fn invalid_secret_link_fails_save_atomically() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, mara, scene_id, _location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;

        // Register a PLAIN (non-secret) fact.
        let plain = svc
            .register_canonical_fact(RegisterCanonicalFactInput {
                project_id: project_id.clone(),
                scene_id: Some(scene_id.clone()),
                book_number: 1,
                chapter_number: 1,
                fact_type: None,
                key: None,
                value: None,
                context: None,
                subject_table: Some("character".into()),
                subject_id: Some(mara.clone()),
                predicate: Some("hair_color".into()),
                value_kind: Some("string".into()),
                value_text: Some("black".into()),
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: None,
                valid_from: None,
                valid_until: None,
                legacy_untyped: None,
                supersedes_fact_id: None,
                secrecy: None,
            })
            .await
            .unwrap()
            .canonical_fact_id;

        let branch = svc
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let scenes_before = svc
            .repository()
            .list_scenes_by_project_and_branch(&project_id, &branch.id)
            .await
            .unwrap()
            .len();
        let knowledge_before = svc
            .repository()
            .list_knowledge_facts_by_project_and_branch(&project_id, &branch.id)
            .await
            .unwrap()
            .iter()
            .filter(|r| r.character_id == bran)
            .count();

        let result = save_with_knowledge(
            &svc,
            &project_id,
            5,
            1,
            vec![KnowledgeLearnedEntry {
                character_id: bran.clone(),
                fact: "Mara is a reincarnated warden.".into(),
                source_summary: Some("bogus".into()),
                secret_of_fact_id: Some(plain.clone()),
                reader_visible: Some(true),
            }],
        )
        .await;
        assert!(result.is_err(), "an invalid secret link must fail the save");

        let scenes_after = svc
            .repository()
            .list_scenes_by_project_and_branch(&project_id, &branch.id)
            .await
            .unwrap()
            .len();
        let knowledge_after = svc
            .repository()
            .list_knowledge_facts_by_project_and_branch(&project_id, &branch.id)
            .await
            .unwrap()
            .iter()
            .filter(|r| r.character_id == bran)
            .count();
        assert_eq!(
            scenes_after, scenes_before,
            "no scene row may be written when the package validation fails"
        );
        assert_eq!(
            knowledge_after, knowledge_before,
            "no knowledge row may be written when the package validation fails"
        );
    }

    /// A plain knowledge_learned entry with no secret link works as ordinary
    /// per-character knowledge (writes a knowledge_fact row, no circle math).
    #[tokio::test]
    async fn plain_knowledge_learned_entry_records_ordinary_knowledge() {
        let (_tmp, svc) = fresh_service().await;
        let (project_id, _mara, _scene_id, _location_id) = scaffold(&svc).await;
        let bran = make_character(&svc, &project_id, "Bran").await;

        save_with_knowledge(
            &svc,
            &project_id,
            3,
            1,
            vec![KnowledgeLearnedEntry {
                character_id: bran.clone(),
                fact: "The bridge is out past the mill.".into(),
                source_summary: Some("he saw it".into()),
                secret_of_fact_id: None,
                reader_visible: Some(true),
            }],
        )
        .await
        .unwrap();

        let branch = svc
            .repository()
            .get_active_branch(&project_id)
            .await
            .unwrap();
        let rows = svc
            .repository()
            .list_knowledge_facts_by_project_and_branch(&project_id, &branch.id)
            .await
            .unwrap();
        assert!(
            rows.iter()
                .any(|r| r.character_id == bran && r.fact.contains("bridge is out")),
            "an ordinary knowledge_learned entry writes a knowledge_fact row: {rows:?}"
        );
    }

    #[tokio::test]
    async fn recent_chapter_prose_accumulates_trims_and_elides_explicit_across_ratings() {
        use spindle_core::models::{
            ContentRating, ContextFormat, CreateLocationInput, GetSceneContextInput,
            PlanChapterInput, PlanChapterSceneInput, SaveSceneDraftInput, SaveVoiceAnchorInput,
            VoiceAnchorKind, WorldStateInput,
        };

        let (_tmp, svc) = fresh_service().await;
        let proj = svc
            .create_project(CreateProjectInput {
                name: "MomentumTest".into(),
                project_type: "serial".into(),
                genre: "scifi".into(),
                reader_contract: ReaderContract {
                    promise: "Banter and orbital heists.".into(),
                    style_notes: vec![],
                    boundaries: vec![],
                },
            })
            .await
            .unwrap();
        let kael = make_character(&svc, &proj.project_id, "Kael").await;
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: proj.project_id.clone(),
                name: "Dock 9".into(),
                kind: "station".into(),
                realm: None,
                summary: "Greasy orbital bay.".into(),
                initial_state: WorldStateInput {
                    controlling_faction: None,
                    status: None,
                    prosperity: None,
                    stability: None,
                    threat_level: None,
                    sensory_details: vec![],
                },
            })
            .await
            .unwrap();

        svc.plan_chapter(PlanChapterInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(kael.clone()),
            synopsis: "Heist prep and aftermath".into(),
            scenes: vec![
                PlanChapterSceneInput {
                    scene_order: 1,
                    summary: "Kael meets Mara in the airlock.".into(),
                    beat_structure: vec!["Banter".into()],
                    character_ids: vec![kael.clone()],
                    location_id: Some(loc.location_id.clone()),
                    content_rating: Some(ContentRating::Explicit),
                    purpose: "Establish sparks and heist stakes".into(),
                    research_required: None,
                    research_tags: vec![],
                    explicit_query: None,
                },
                PlanChapterSceneInput {
                    scene_order: 2,
                    summary: "Kael bribes the quartermaster.".into(),
                    beat_structure: vec!["Bribe".into()],
                    character_ids: vec![kael.clone()],
                    location_id: Some(loc.location_id.clone()),
                    content_rating: Some(ContentRating::General),
                    purpose: "Acquire docking clearance codes".into(),
                    research_required: None,
                    research_tags: vec![],
                    explicit_query: None,
                },
                PlanChapterSceneInput {
                    scene_order: 3,
                    summary: "Alarm trips across Dock 9.".into(),
                    beat_structure: vec!["Escape".into()],
                    character_ids: vec![kael.clone()],
                    location_id: Some(loc.location_id.clone()),
                    content_rating: Some(ContentRating::Explicit),
                    purpose: "Escape under lockdown".into(),
                    research_required: None,
                    research_tags: vec![],
                    explicit_query: None,
                },
            ],
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
        })
        .await
        .unwrap();

        let scene1_padding = "B".repeat(1_000);
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: format!(
                "EXPLICIT_SCENE_1_HEAD {scene1_padding} EXPLICIT_SCENE_1_MARKER: heated collision against the bulkhead."
            ),
            summary: "Kael and Mara cross the line privately.".to_string(),
            content_rating: ContentRating::Explicit,
            location_id: Some(loc.location_id.clone()),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            ..Default::default()
        })
        .await
        .unwrap();

        let padding = "A".repeat(7_600);
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: format!("GENERAL_SCENE_2_START {padding} GENERAL_SCENE_2_END"),
            summary: "Kael extracts clearance codes from the quartermaster.".to_string(),
            content_rating: ContentRating::General,
            location_id: Some(loc.location_id.clone()),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            ..Default::default()
        })
        .await
        .unwrap();

        svc.save_voice_anchor(SaveVoiceAnchorInput {
            project_id: proj.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            content_rating: Some(ContentRating::General),
            excerpt: Some("GEN_ANCHOR: Kael treated every airlock like a bad joke.".to_string()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
        svc.save_voice_anchor(SaveVoiceAnchorInput {
            project_id: proj.project_id.clone(),
            kind: Some(VoiceAnchorKind::IntimacyChemistry),
            character_id: Some(kael.clone()),
            content_rating: Some(ContentRating::Explicit),
            excerpt: Some("EXP_ANCHOR: Pulse hammering against salt-warm skin.".to_string()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();

        // General scene 2 must NOT receive explicit scene 1 prose OR explicit voice anchors.
        let gen_ctx = svc
            .get_scene_context(GetSceneContextInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 2,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id.clone(),
                format: Some(ContextFormat::Markdown),
                budget_tokens: Some(12_000),
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        assert_eq!(gen_ctx.novel.recent_chapter_prose.len(), 1);
        assert!(
            !gen_ctx.novel.recent_chapter_prose[0]
                .prose
                .contains("EXPLICIT_SCENE_1_MARKER")
        );
        assert!(
            gen_ctx.novel.recent_chapter_prose[0]
                .elided_reason
                .is_some()
        );
        assert!(
            gen_ctx
                .voice_samples
                .iter()
                .any(|v| v.excerpt.contains("GEN_ANCHOR"))
        );
        assert!(
            gen_ctx
                .voice_samples
                .iter()
                .all(|v| !v.excerpt.contains("EXP_ANCHOR"))
        );

        // Explicit scene 3 receives chronological scenes 1 -> 2, prioritizes newest scene 2 within budget,
        // and receives BOTH general AND explicit voice anchors.
        let exp_ctx = svc
            .get_scene_context(GetSceneContextInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 3,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id.clone(),
                format: Some(ContextFormat::Markdown),
                budget_tokens: Some(12_000),
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        assert_eq!(exp_ctx.novel.recent_chapter_prose.len(), 2);
        assert_eq!(exp_ctx.novel.recent_chapter_prose[0].scene_order, 1);
        assert_eq!(exp_ctx.novel.recent_chapter_prose[1].scene_order, 2);
        assert!(
            exp_ctx.novel.recent_chapter_prose[0].truncated,
            "older scene 1 should be tail-trimmed to fit the chapter window"
        );
        assert!(
            !exp_ctx.novel.recent_chapter_prose[0]
                .prose
                .contains("EXPLICIT_SCENE_1_HEAD"),
            "trimmed scene 1 should keep its tail, dropping its head"
        );
        assert!(
            exp_ctx.novel.recent_chapter_prose[0]
                .prose
                .contains("EXPLICIT_SCENE_1_MARKER")
        );
        assert!(
            exp_ctx.novel.recent_chapter_prose[1]
                .prose
                .contains("GENERAL_SCENE_2_END")
        );
        assert!(
            exp_ctx
                .voice_samples
                .iter()
                .any(|v| v.excerpt.contains("GEN_ANCHOR"))
        );
        assert!(
            exp_ctx
                .voice_samples
                .iter()
                .any(|v| v.excerpt.contains("EXP_ANCHOR"))
        );
    }

    #[tokio::test]
    async fn prepare_scene_populates_full_drafting_packet_v1_and_assembles_narrative_markdown() {
        use spindle_core::drafting::{NarrativePerson, NarrativeTense};
        use spindle_core::models::{
            ContentRating, CreateLocationInput, CreateRelationshipInput, CreateSystemOverlayInput,
            CreateWorldRuleInput, PlanChapterInput, PlanChapterSceneInput, PrepareSceneInput,
            SaveSceneDraftInput, SaveVoiceAnchorInput, VoiceAnchorKind, WorldStateInput,
        };

        let (_tmp, svc) = fresh_service().await;
        let proj = svc
            .create_project(CreateProjectInput {
                name: "PacketPopulateTest".into(),
                project_type: "serial".into(),
                genre: "litrpg".into(),
                reader_contract: ReaderContract {
                    promise: "First person present tense progression with crisp banter.".into(),
                    style_notes: vec!["Keep sensory detail immediate and unsentimental.".into()],
                    boundaries: vec!["No fade-to-black cuts during combat".into()],
                },
            })
            .await
            .unwrap();
        let kael = make_character(&svc, &proj.project_id, "Kael").await;
        let soren = make_character(&svc, &proj.project_id, "Soren").await;
        svc.create_relationship(CreateRelationshipInput {
            character_a_id: kael.clone(),
            character_b_id: soren.clone(),
            relationship_type: "rivalry".into(),
            initial_trust: 1,
            initial_tension: 8,
            dynamics: vec!["Both want the same upgrade core".into()],
        })
        .await
        .unwrap();
        svc.create_system_overlay(CreateSystemOverlayInput {
            project_id: proj.project_id.clone(),
            system_name: "Conduit Lattice".into(),
            system_type: "litrpg".into(),
            rules: "Every core absorbs 15% max stamina upon binding.".into(),
            visibility: "public".into(),
            progression_currency: Some("Charge".into()),
            stats: vec!["Charge".into(), "Overheat".into()],
            advancement_tiers: vec!["Spark".into(), "Arc".into()],
        })
        .await
        .unwrap();
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: proj.project_id.clone(),
                name: "Relay Vault".into(),
                kind: "bunker".into(),
                realm: None,
                summary: "Cold reinforced conduit chamber.".into(),
                initial_state: WorldStateInput {
                    controlling_faction: None,
                    status: None,
                    prosperity: None,
                    stability: None,
                    threat_level: None,
                    sensory_details: vec![],
                },
            })
            .await
            .unwrap();

        svc.create_world_rule(CreateWorldRuleInput {
            project_id: proj.project_id.clone(),
            rule_name: "Conduit Heat Limit".into(),
            rule_type: "hard_constraint".into(),
            description: "Overloading a core burns the caster's dominant hand.".into(),
            scan_pattern: None,
            relevance_tags: vec!["magic".into()],
            established_in: None,
        })
        .await
        .unwrap();

        svc.plan_chapter(PlanChapterInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(kael.clone()),
            synopsis: "Kael raids the Relay Vault for an upgrade core.".into(),
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
            scenes: vec![
                PlanChapterSceneInput {
                    scene_order: 1,
                    summary: "Kael cracks the outer seal.".into(),
                    beat_structure: vec!["Breach".into()],
                    character_ids: vec![kael.clone()],
                    location_id: Some(loc.location_id.clone()),
                    content_rating: Some(ContentRating::General),
                    purpose: "Enter the vault".into(),
                    research_required: None,
                    research_tags: vec![],
                    explicit_query: None,
                },
                PlanChapterSceneInput {
                    scene_order: 2,
                    summary: "Kael claims the core before the alarm locks.".into(),
                    beat_structure: vec!["Trigger defense".into(), "Seize core".into()],
                    character_ids: vec![kael.clone(), soren.clone()],
                    location_id: Some(loc.location_id.clone()),
                    content_rating: Some(ContentRating::General),
                    purpose: "Claim the upgrade at cost".into(),
                    research_required: None,
                    research_tags: vec![],
                    explicit_query: None,
                },
            ],
        })
        .await
        .unwrap();

        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "PRIOR_TAIL_MARKER: Kael kicked the rusted hatch shut.".to_string(),
            summary: "Kael breached the vault outer hatch.".to_string(),
            content_rating: ContentRating::General,
            location_id: Some(loc.location_id.clone()),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            ..Default::default()
        })
        .await
        .unwrap();

        svc.save_voice_anchor(SaveVoiceAnchorInput {
            project_id: proj.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            content_rating: Some(ContentRating::General),
            excerpt: Some(
                "VOICE_ANCHOR_MARKER: Humor kept me alive long after common sense quit."
                    .to_string(),
            ),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();

        let prepared = svc
            .prepare_scene(PrepareSceneInput {
                project_id: proj.project_id.clone(),
                branch_id: None,
                scene_id: None,
                chapter_id: None,
                book_number: Some(1),
                chapter_number: Some(1),
                scene_order: Some(2),
                character_ids: vec![kael.clone(), soren.clone()],
                location_id: Some(loc.location_id.clone()),
                intent: None,
                budget_tokens: None,
                research_query: None,
                approved_context: None,
            })
            .await
            .unwrap();

        let packet = prepared
            .drafting_packet_v1
            .expect("prepare_scene must populate drafting_packet_v1");
        assert_eq!(packet.scene_card.chapter.planned_scene_count, Some(2));
        assert!(packet.scene_card.chapter.is_closer);
        assert_eq!(packet.scene_card.pov.person, NarrativePerson::First);
        assert_eq!(packet.scene_card.pov.tense, NarrativeTense::Present);
        assert!(
            packet.scene_card.opposition.contains("Soren")
                && packet.scene_card.opposition.contains("tension 8"),
            "unexpected opposition: {}",
            packet.scene_card.opposition
        );
        assert_eq!(
            packet.scene_card.intended_outcome,
            "Claim the upgrade at cost"
        );
        assert!(
            packet
                .scene_card
                .value_shift
                .after
                .contains("Claim the upgrade at cost")
        );
        assert_eq!(
            packet.scene_card.prohibited_outcomes,
            vec!["No fade-to-black cuts during combat".to_string()]
        );
        assert!(
            packet
                .continuity
                .facts
                .iter()
                .any(|f| f.text.contains("Conduit Lattice") && f.text.contains("Charge"))
        );
        assert!(!packet.hard_constraints.is_empty());
        assert!(!packet.continuity.character_states.is_empty());
        assert!(
            packet
                .continuity
                .prior_scene_tail
                .as_ref()
                .is_some_and(|t| t.text.contains("PRIOR_TAIL_MARKER"))
        );
        assert!(!packet.voice.rules.is_empty());
        assert!(
            packet
                .voice
                .exemplars
                .iter()
                .any(|e| e.item.text.contains("VOICE_ANCHOR_MARKER"))
        );

        struct CharTokenizer;
        impl crate::drafting::DraftTokenizer for CharTokenizer {
            fn id(&self) -> &str {
                "char-test"
            }
            fn version(&self) -> &str {
                "1"
            }
            fn supports_model(&self, _: &str) -> bool {
                true
            }
            fn count_text(&self, text: &str) -> std::result::Result<usize, String> {
                Ok(text.chars().count())
            }
            fn count_messages(
                &self,
                messages: &crate::drafting::DraftMessages,
            ) -> std::result::Result<usize, String> {
                Ok(messages.system.chars().count() + messages.user.chars().count())
            }
        }

        let assembled = crate::drafting::assemble_packet(
            packet,
            &crate::drafting::PacketBudget::scene_default("test-model".into(), 32_000),
            Some(&CharTokenizer),
        )
        .expect("populated DraftingPacketV1 must assemble cleanly");
        let user = &assembled.messages.user;
        assert!(user.contains("SCENE CARD"));
        assert!(user.contains("HARD CONSTRAINTS"));
        assert!(user.contains("CRAFT RUBRIC scene-craft-v2"));
        assert!(user.contains("PRIOR_TAIL_MARKER"));
        assert!(user.contains("VOICE_ANCHOR_MARKER"));
        assert!(user.contains("Soren"));
        assert!(user.contains("No fade-to-black cuts during combat"));
        assert!(user.contains("Conduit Lattice"));
        assert!(!user.contains("\"proposition_id\""));
    }

    #[tokio::test]
    async fn scene_context_quantity_progression_drought_nudge_gates_by_scene_gap_and_genre() {
        use spindle_core::models::{
            CommitQuantityStateInput, ContentRating, ContextFormat, CreateLocationInput,
            GetSceneContextInput, QuantityBand, QuantityScheme, QuantityState, SaveSceneDraftInput,
            SetProjectQuantitySchemeInput,
        };

        let (_tmp, svc) = fresh_service().await;
        let litrpg_proj = svc
            .create_project(CreateProjectInput {
                name: "drought-litrpg".into(),
                project_type: "webseries".into(),
                genre: "LitRPG".into(),
                reader_contract: ReaderContract {
                    promise: "Tactical progression climb with real build trade-offs.".into(),
                    style_notes: vec![],
                    boundaries: vec![],
                },
            })
            .await
            .unwrap();
        let kael = seed_character(&svc, &litrpg_proj.project_id, "Kael").await;
        svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
            project_id: litrpg_proj.project_id.clone(),
            scheme: QuantityScheme {
                measure: "tier".into(),
                denominations: vec![],
                bands: vec![
                    QuantityBand {
                        name: "bronze".into(),
                        lower_bound: None,
                    },
                    QuantityBand {
                        name: "silver".into(),
                        lower_bound: None,
                    },
                ],
                max_band_jump: Some(1),
            },
        })
        .await
        .unwrap();
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: litrpg_proj.project_id.clone(),
                name: "Spire".into(),
                kind: "tower".into(),
                realm: None,
                summary: "Conduit tower.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();

        svc.commit_quantity_state(CommitQuantityStateInput {
            project_id: litrpg_proj.project_id.clone(),
            subject_table: "character".into(),
            subject_id: kael.clone(),
            measure: "tier".into(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            scene_id: None,
            state: QuantityState {
                band: Some("bronze".into()),
                ..Default::default()
            },
        })
        .await
        .unwrap();

        for order in 2..=4 {
            svc.save_scene_draft(SaveSceneDraftInput {
                project_id: litrpg_proj.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: order,
                full_text: format!("Kael crossed sector {order} under heavy suppressive fire."),
                summary: format!("Sector {order} crossing."),
                content_rating: ContentRating::General,
                location_id: Some(loc.location_id.clone()),
                authorship: spindle_core::models::DraftAuthorship::Assistant,
                ..Default::default()
            })
            .await
            .unwrap();
        }

        // Only 2 intervening scenes before 1.1.4 -> no drought nudge yet.
        let ctx_early = svc
            .get_scene_context(GetSceneContextInput {
                project_id: litrpg_proj.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 4,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id.clone(),
                format: Some(ContextFormat::Json),
                budget_tokens: None,
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        let wealth_early = ctx_early
            .hard_constraints
            .iter()
            .find(|c| c.id == "[WEALTH/STATE]")
            .expect("[WEALTH/STATE] present");
        assert!(wealth_early.statement.contains(&format!("Kael ({kael})")));
        assert!(!wealth_early.statement.contains("unchanged for"));

        // 3 intervening scenes before 1.1.5 -> drought nudge fires.
        let ctx_late = svc
            .get_scene_context(GetSceneContextInput {
                project_id: litrpg_proj.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 5,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id,
                format: Some(ContextFormat::Json),
                budget_tokens: None,
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        let wealth_late = ctx_late
            .hard_constraints
            .iter()
            .find(|c| c.id == "[WEALTH/STATE]")
            .expect("[WEALTH/STATE] present");
        assert!(
            wealth_late
                .statement
                .contains("unchanged for 3 scenes — consider a tangible build choice"),
            "expected progression drought nudge, got: {}",
            wealth_late.statement
        );

        // Non-progression project with 3 intervening scenes does NOT emit the progression nudge.
        let drama_id = project_with_wealth_scheme(&svc, "no-prog-drought").await;
        let mara = seed_character(&svc, &drama_id, "Mara").await;
        let dock = svc
            .create_location(CreateLocationInput {
                project_id: drama_id.clone(),
                name: "Harbor".into(),
                kind: "port".into(),
                realm: None,
                summary: "Quiet docks.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();
        svc.commit_quantity_state(CommitQuantityStateInput {
            project_id: drama_id.clone(),
            subject_table: "character".into(),
            subject_id: mara.clone(),
            measure: "wealth".into(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            scene_id: None,
            state: QuantityState {
                band: Some("comfortable".into()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
        for order in 2..=4 {
            svc.save_scene_draft(SaveSceneDraftInput {
                project_id: drama_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: order,
                full_text: format!("Mara audited harbor ledgers in scene {order}."),
                summary: format!("Ledger audit {order}."),
                content_rating: ContentRating::General,
                location_id: Some(dock.location_id.clone()),
                authorship: spindle_core::models::DraftAuthorship::Assistant,
                ..Default::default()
            })
            .await
            .unwrap();
        }
        let drama_ctx = svc
            .get_scene_context(GetSceneContextInput {
                project_id: drama_id,
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 5,
                character_ids: vec![mara.clone()],
                max_character_count: None,
                location_id: dock.location_id,
                format: Some(ContextFormat::Json),
                budget_tokens: None,
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        let drama_wealth = drama_ctx
            .hard_constraints
            .iter()
            .find(|c| c.id == "[WEALTH/STATE]")
            .expect("[WEALTH/STATE] present");
        assert!(drama_wealth.statement.contains(&format!("Mara ({mara})")));
        assert!(!drama_wealth.statement.contains("unchanged for"));
    }

    #[tokio::test]
    async fn reader_question_threads_surface_in_context_and_prepare_scene_with_explicit_gating() {
        use spindle_core::models::{
            ContentRating, ContextFormat, CreateChapterInput, CreateLocationInput,
            GetSceneContextInput, PlanChapterInput, PlanChapterSceneInput, PrepareSceneInput,
            ReaderModelProvenance, ReaderSimChapterOutcome,
        };
        use spindle_core::serial::ReaderMemoryRecord;

        // Keep the staged answers below, but take each cumulative source
        // hash from a real local reading at the corresponding rating.
        async fn reading_source(
            svc: &SqliteSpindleService,
            project_id: &str,
            content_rating: ContentRating,
        ) -> (String, Option<ReaderModelProvenance>) {
            svc.save_scene_draft(spindle_core::models::SaveSceneDraftInput {
                project_id: project_id.into(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 1,
                full_text: "Kael found the lock broken. He checked the log, traced the last relay call, and sent the harbor master a note.".into(),
                summary: "Kael noticed the broken lock.".into(),
                content_rating,
                ..Default::default()
            }).await.unwrap();
            let episode = svc
                .read_episode(spindle_core::serial::ReadEpisodeInput {
                    project_id: project_id.into(),
                    book_number: 1,
                    chapter_number: 1,
                    branch_id: None,
                    force: true,
                })
                .await
                .unwrap();
            assert!(!episode.memory.source_hash.is_empty());
            (episode.memory.source_hash, episode.outcome.provenance)
        }

        let (tmp, svc) = fresh_service_local().await;
        crate::ai::reader_test_support::ReaderHttpFixture::install(
            svc.repository().model_router(),
            tmp.path(),
            "reader_sim",
        )
        .await;
        let proj = svc
            .create_project(CreateProjectInput {
                name: "ReaderThreadCarryover".into(),
                project_type: "serial".into(),
                genre: "scifi".into(),
                reader_contract: ReaderContract {
                    promise: "Never drop an open reader mystery.".into(),
                    style_notes: vec![],
                    boundaries: vec![],
                },
            })
            .await
            .unwrap();
        let kael = seed_character(&svc, &proj.project_id, "Kael").await;
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: proj.project_id.clone(),
                name: "Relay Dock".into(),
                kind: "station".into(),
                realm: None,
                summary: "Cold mooring ring.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();

        let branch = svc
            .repository()
            .get_active_branch(&proj.project_id)
            .await
            .unwrap();

        svc.create_chapter(CreateChapterInput {
            project_id: proj.project_id.clone(),
            book_number: Some(1),
            book_id: None,
            chapter_number: Some(2),
            title: Some("Aftershock".into()),
        })
        .await
        .unwrap();
        svc.plan_chapter(PlanChapterInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            pov_character_id: Some(kael.clone()),
            synopsis: "Kael follows up on chapter 1.".into(),
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
            scenes: vec![
                PlanChapterSceneInput {
                    scene_order: 1,
                    summary: "General check-in at Relay Dock.".into(),
                    beat_structure: vec!["Check sensors".into()],
                    character_ids: vec![kael.clone()],
                    location_id: Some(loc.location_id.clone()),
                    content_rating: Some(ContentRating::General),
                    purpose: "Investigate dock traces".into(),
                    ..Default::default()
                },
                PlanChapterSceneInput {
                    scene_order: 2,
                    summary: "Private confrontational debrief.".into(),
                    beat_structure: vec!["Confront suspect".into()],
                    character_ids: vec![kael.clone()],
                    location_id: Some(loc.location_id.clone()),
                    content_rating: Some(ContentRating::Explicit),
                    purpose: "Press explicit leverage".into(),
                    ..Default::default()
                },
            ],
        })
        .await
        .unwrap();

        // Insert a general reader_memory row for chapter 1.
        let (source_hash, provenance) =
            reading_source(&svc, &proj.project_id, ContentRating::General).await;
        let general_record = ReaderMemoryRecord {
            id: "reader_memory:gen_ch1".to_string(),
            project_id: proj.project_id.clone(),
            branch_id: branch.id.clone(),
            book_number: 1,
            chapter_number: 1,
            source_hash,
            chapters_read: vec!["1:1".to_string()],
            open_questions: vec!["Who sabotaged the relay lock?".to_string()],
            safe_open_questions: Vec::new(),
            rating: "general".to_string(),
            outcome: ReaderSimChapterOutcome {
                open_questions: Some(vec!["Who sabotaged the relay lock?".to_string()]),
                status: "read".to_string(),
                engagement: "high".to_string(),
                notes: "Hooked by the relay lock mystery.".to_string(),
                concerns: vec![],
                skip_reason: None,
                reactions: None,
                provenance,
            },
        };
        let pid = proj.project_id.clone();
        let bid = branch.id.clone();
        let payload = serde_json::to_string(&general_record).unwrap();
        svc.repository()
            .pool()
            .write(move |conn| {
                conn.execute(
                    "INSERT OR REPLACE INTO reader_memory (id, project_id, branch_id, book_number, chapter_number, payload) \
                     VALUES (?1, ?2, ?3, 1, 1, ?4)",
                    rusqlite::params!["reader_memory:gen_ch1", pid, bid, payload],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let ctx_gen = svc
            .get_scene_context(GetSceneContextInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 2,
                chapter_id: None,
                scene_order: 1,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id.clone(),
                format: Some(ContextFormat::Json),
                budget_tokens: None,
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        assert!(ctx_gen.novel.active_threads.iter().any(|t| {
            t.kind == "reader_question" && t.statement == "Who sabotaged the relay lock?"
        }));

        let prep_gen = svc
            .prepare_scene(PrepareSceneInput {
                project_id: proj.project_id.clone(),
                branch_id: None,
                scene_id: None,
                chapter_id: None,
                book_number: Some(1),
                chapter_number: Some(2),
                scene_order: Some(1),
                character_ids: vec![kael.clone()],
                location_id: Some(loc.location_id.clone()),
                intent: None,
                budget_tokens: None,
                research_query: None,
                approved_context: None,
            })
            .await
            .unwrap();
        let packet_gen = prep_gen.drafting_packet_v1.expect("drafting packet");
        assert!(
            packet_gen
                .continuity
                .open_threads
                .iter()
                .any(|t| t.text.contains("Who sabotaged the relay lock?"))
        );

        // Replace with an explicit reader_memory row for chapter 1 -> withheld on General, visible on Explicit.
        let (source_hash, provenance) =
            reading_source(&svc, &proj.project_id, ContentRating::Explicit).await;
        let explicit_record = ReaderMemoryRecord {
            id: "reader_memory:exp_ch1".to_string(),
            project_id: proj.project_id.clone(),
            branch_id: branch.id.clone(),
            book_number: 1,
            chapter_number: 1,
            source_hash,
            chapters_read: vec!["1:1".to_string()],
            open_questions: vec![
                "EXPLICIT_QUESTION_SECRET: Did Vesper keep the collar key?".into(),
            ],
            safe_open_questions: vec![
                "Why did Kestrel buy the berths?".into(),
                "Was their explicit intimacy safe?".into(),
            ],
            rating: "explicit".to_string(),
            outcome: ReaderSimChapterOutcome {
                open_questions: Some(vec![
                    "EXPLICIT_QUESTION_SECRET: Did Vesper keep the collar key?".to_string(),
                ]),
                status: "read".to_string(),
                engagement: "high".to_string(),
                notes: "Explicit chapter 1 notes.".to_string(),
                concerns: vec![],
                skip_reason: None,
                reactions: None,
                provenance,
            },
        };
        let pid2 = proj.project_id.clone();
        let bid2 = branch.id.clone();
        let payload2 = serde_json::to_string(&explicit_record).unwrap();
        svc.repository()
            .pool()
            .write(move |conn| {
                conn.execute(
                    "DELETE FROM reader_memory WHERE project_id = ?1 AND branch_id = ?2",
                    rusqlite::params![pid2, bid2],
                )?;
                conn.execute(
                    "INSERT INTO reader_memory (id, project_id, branch_id, book_number, chapter_number, payload) \
                     VALUES (?1, ?2, ?3, 1, 1, ?4)",
                    rusqlite::params!["reader_memory:exp_ch1", pid2, bid2, payload2],
                )?;
                Ok(())
            })
            .await
            .unwrap();

        let ctx_gen_blocked = svc
            .get_scene_context(GetSceneContextInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 2,
                chapter_id: None,
                scene_order: 1,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id.clone(),
                format: Some(ContextFormat::Json),
                budget_tokens: None,
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        assert!(
            !ctx_gen_blocked
                .novel
                .active_threads
                .iter()
                .any(|t| t.statement.contains("EXPLICIT_QUESTION_SECRET")),
            "explicit reader questions must never leak to General scenes"
        );
        assert!(
            !ctx_gen_blocked
                .novel
                .active_threads
                .iter()
                .any(|t| t.statement.contains("explicit intimacy")),
            "explicit-worded safe_open_questions must be filtered fail-closed"
        );
        assert!(
            ctx_gen_blocked
                .novel
                .active_threads
                .iter()
                .any(|t| t.statement == "Why did Kestrel buy the berths?"),
            "non-explicit safe_open_questions must carry into General scenes: {:?}",
            ctx_gen_blocked.novel.active_threads
        );
        assert!(crate::sqlite::service::is_non_explicit_question(
            "Who signed the corporate document?"
        ));
        assert!(crate::sqlite::service::is_non_explicit_question(
            "Who accumulated the escrow bids?"
        ));
        assert!(!crate::sqlite::service::is_non_explicit_question(
            "Was their explicit intimacy safe?"
        ));

        // A replacement draft can have a lower planned rating than the
        // existing scene at the same placement.
        svc.save_scene_draft(spindle_core::models::SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            scene_order: 1,
            full_text: "Kael waited by the rail until the shift changed.".into(),
            summary: "Kael waited for the shift.".into(),
            location_id: Some(loc.location_id.clone()),
            content_rating: ContentRating::Explicit,
            ..Default::default()
        })
        .await
        .unwrap();
        let legacy = svc
            .get_scene_context(GetSceneContextInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 2,
                chapter_id: None,
                scene_order: 1,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id.clone(),
                format: Some(ContextFormat::Json),
                budget_tokens: None,
                token_budget: None,
                sections: Some(vec![
                    "active_threads".into(),
                    "narrative_promises_due".into(),
                ]),
            })
            .await
            .unwrap();
        assert!(
            legacy
                .novel
                .active_threads
                .iter()
                .any(|thread| { thread.statement.contains("EXPLICIT_QUESTION_SECRET") })
        );
        let scoped = svc
            .prepare_scene(PrepareSceneInput {
                project_id: proj.project_id.clone(),
                branch_id: Some(branch.id.clone()),
                book_number: Some(1),
                chapter_number: Some(2),
                scene_order: Some(1),
                character_ids: vec![kael.clone()],
                location_id: Some(loc.location_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();
        assert_eq!(scoped.scene_purpose.content_rating, ContentRating::General);
        assert!(
            scoped
                .scene_purpose
                .active_threads
                .iter()
                .any(|thread| { thread.statement == "Why did Kestrel buy the berths?" })
        );
        assert!(
            !serde_json::to_string(&scoped)
                .unwrap()
                .contains("EXPLICIT_QUESTION_SECRET")
        );

        let ctx_explicit_ok = svc
            .get_scene_context(GetSceneContextInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 2,
                chapter_id: None,
                scene_order: 2,
                character_ids: vec![kael],
                max_character_count: None,
                location_id: loc.location_id,
                format: Some(ContextFormat::Json),
                budget_tokens: None,
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();
        assert!(
            ctx_explicit_ok
                .novel
                .active_threads
                .iter()
                .any(|t| t.statement.contains("EXPLICIT_QUESTION_SECRET")),
            "explicit scene should see prior explicit reader questions"
        );
        // The prose hash alone cannot authorize a downgraded or invalid
        // answer label if the captured chapter was explicitly rated.
        for rating in ["general", "unknown"] {
            svc.repository().pool().write(move |conn| {
                let changed = conn.execute(
                    "UPDATE reader_memory SET payload=json_set(payload,'$.rating',?1) WHERE id='reader_memory:exp_ch1'",
                    [rating],
                )?;
                assert_eq!(changed,1);
                Ok(())
            }).await.unwrap();
            let threads = svc
                .reader_question_threads(&proj.project_id, &branch.id, 1, 2, Some("general"))
                .await
                .unwrap();
            assert!(
                threads.is_empty(),
                "a {rating} label cannot downgrade an explicit source: {threads:?}"
            );
        }
    }

    #[tokio::test]
    async fn prepare_scene_populates_editorial_memory_for_cleared_scenes_only() {
        use spindle_core::models::{
            ContentRating, CreateLocationInput, PrepareSceneInput, SaveSceneDraftInput,
        };

        let (_tmp, svc) = fresh_service().await;
        let proj = svc
            .create_project(CreateProjectInput {
                name: "EditorialMemoryPrepare".into(),
                project_type: "webseries".into(),
                genre: "scifi".into(),
                reader_contract: ReaderContract {
                    promise: "Fresh openings and zero repetitive cadence.".into(),
                    style_notes: vec![],
                    boundaries: vec![],
                },
            })
            .await
            .unwrap();
        let kael = seed_character(&svc, &proj.project_id, "Kael").await;
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: proj.project_id.clone(),
                name: "Core Room".into(),
                kind: "reactor".into(),
                realm: None,
                summary: "Humming plasma bay.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();

        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            full_text: "Copper ozone lingered near Kael's throat at dusk.\n\nHe sealed the primary breaker.".into(),
            summary: "Scene 1 breaker.".into(),
            content_rating: ContentRating::General,
            location_id: Some(loc.location_id.clone()),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            ..Default::default()
        })
        .await
        .unwrap();

        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text:
                "Copper ozone lingered inside as sirens howled.\n\nSparks rained over the hatch."
                    .into(),
            summary: "Scene 2 sirens.".into(),
            content_rating: ContentRating::General,
            location_id: Some(loc.location_id.clone()),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            ..Default::default()
        })
        .await
        .unwrap();

        // Scene 3 is Explicit with a registered explicit receipt (via seed? wait: save_scene_draft requires generation_id for explicit sexual prose, or non-sexual explicit prose without sexual keywords!).
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 3,
            full_text: "EXPLICIT_SECRET_OPENING burnt neon flashed.\n\nEXPLICIT_SECRET_ENDING shadows fell.".into(),
            summary: "Explicit interlude.".into(),
            content_rating: ContentRating::Explicit,
            location_id: Some(loc.location_id.clone()),
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            ..Default::default()
        })
        .await
        .unwrap();

        let prepared = svc
            .prepare_scene(PrepareSceneInput {
                project_id: proj.project_id.clone(),
                branch_id: None,
                scene_id: None,
                chapter_id: None,
                book_number: Some(1),
                chapter_number: Some(1),
                scene_order: Some(4),
                character_ids: vec![kael],
                location_id: Some(loc.location_id),
                intent: None,
                budget_tokens: None,
                research_query: None,
                approved_context: None,
            })
            .await
            .unwrap();
        let packet = prepared
            .drafting_packet_v1
            .expect("prepare_scene must populate drafting_packet_v1");
        assert!(!packet.editorial_memory.recent_openings.is_empty());
        assert!(!packet.editorial_memory.recent_endings.is_empty());
        assert!(!packet.editorial_memory.pacing_history.is_empty());
        assert!(
            packet
                .editorial_memory
                .repeated_phrases
                .iter()
                .any(|p| p.text.contains("copper ozone lingered"))
        );
        for item in packet
            .editorial_memory
            .recent_openings
            .iter()
            .chain(packet.editorial_memory.recent_endings.iter())
        {
            assert!(!item.text.contains("EXPLICIT_SECRET"));
        }

        struct CharTokenizer;
        impl crate::drafting::DraftTokenizer for CharTokenizer {
            fn id(&self) -> &str {
                "char-test"
            }
            fn version(&self) -> &str {
                "1"
            }
            fn supports_model(&self, _: &str) -> bool {
                true
            }
            fn count_text(&self, text: &str) -> std::result::Result<usize, String> {
                Ok(text.chars().count())
            }
            fn count_messages(
                &self,
                messages: &crate::drafting::DraftMessages,
            ) -> std::result::Result<usize, String> {
                Ok(messages.system.chars().count() + messages.user.chars().count())
            }
        }

        let assembled = crate::drafting::assemble_packet(
            packet,
            &crate::drafting::PacketBudget::scene_default("test-model".into(), 32_000),
            Some(&CharTokenizer),
        )
        .expect("populated EditorialMemory must pass provenance & packet assembly");
        assert!(assembled.messages.user.contains("- [recent opening]"));
        assert!(assembled.messages.user.contains("- [repeated phrase]"));
        assert!(assembled.messages.user.contains("copper ozone lingered"));
        assert!(!assembled.messages.user.contains("EXPLICIT_SECRET"));
    }

    #[tokio::test]
    async fn recent_chapter_prose_keeps_earlier_cleared_scene_when_prior_closer_is_elided() {
        use spindle_core::models::{
            ContentRating, CreateLocationInput, PlanChapterInput, PlanChapterSceneInput,
            PrepareSceneInput, SaveSceneDraftInput,
        };

        let (_tmp, svc) = fresh_service().await;
        let proj = svc
            .create_project(CreateProjectInput {
                name: "CrossRatingFallback".into(),
                project_type: "webseries".into(),
                genre: "scifi".into(),
                reader_contract: ReaderContract {
                    promise: "Keep continuity and voice sharp.".into(),
                    style_notes: vec![],
                    boundaries: vec![],
                },
            })
            .await
            .unwrap();
        let kael = make_character(&svc, &proj.project_id, "Kael").await;
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: proj.project_id.clone(),
                name: "Reactor Bay".into(),
                kind: "bay".into(),
                realm: None,
                summary: "Hot reactor deck.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();

        svc.save_scene_draft(SaveSceneDraftInput {
            save_operation: None,
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text:
                "REACTOR_BAY_GENERAL_PROSE opened cleanly over the bilge plate.\n\nThe seal held."
                    .into(),
            summary: "Kael locked the reactor seal.".into(),
            content_rating: ContentRating::General,
            tone: Some("tense".into()),
            source_path: None,
            location_id: Some(loc.location_id.clone()),
            generation_id: None,
            research_source_ids: vec![],
            research_note_ids: vec![],
            research_claim_ids: vec![],
            research_query_pack_input: None,
            research_context_hash: None,
            knowledge_learned: vec![],
        })
        .await
        .unwrap();

        svc.save_scene_draft(SaveSceneDraftInput {
            save_operation: None,
            authorship: spindle_core::models::DraftAuthorship::Assistant,
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 2,
            full_text: "LOCKER_EXPLICIT_SECRET on the locker bench.".into(),
            summary: "Safe locker summary.".into(),
            content_rating: ContentRating::Explicit,
            tone: Some("charged".into()),
            source_path: None,
            location_id: Some(loc.location_id.clone()),
            generation_id: None,
            research_source_ids: vec![],
            research_note_ids: vec![],
            research_claim_ids: vec![],
            research_query_pack_input: None,
            research_context_hash: None,
            knowledge_learned: vec![],
        })
        .await
        .unwrap();

        svc.plan_chapter(PlanChapterInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 2,
            pov_character_id: Some(kael.clone()),
            synopsis: "Next shift ambush.".into(),
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
            scenes: vec![PlanChapterSceneInput {
                scene_order: 1,
                summary: "Next shift.".into(),
                beat_structure: vec!["Ambush".into()],
                character_ids: vec![kael.clone()],
                location_id: Some(loc.location_id.clone()),
                content_rating: Some(ContentRating::General),
                purpose: "Test cleared fallback.".into(),
                ..Default::default()
            }],
        })
        .await
        .unwrap();

        let ctx = svc
            .get_scene_context(GetSceneContextInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 2,
                chapter_id: None,
                scene_order: 1,
                character_ids: vec![kael.clone()],
                max_character_count: None,
                location_id: loc.location_id.clone(),
                format: Some(ContextFormat::Json),
                budget_tokens: Some(12_000),
                token_budget: None,
                sections: None,
            })
            .await
            .unwrap();

        assert_eq!(ctx.novel.recent_chapter_prose.len(), 2);
        assert_eq!(ctx.novel.recent_chapter_prose[0].scene_order, 1);
        assert!(
            ctx.novel.recent_chapter_prose[0]
                .prose
                .contains("REACTOR_BAY_GENERAL_PROSE")
        );
        assert!(ctx.novel.recent_chapter_prose[0].elided_reason.is_none());
        assert_eq!(ctx.novel.recent_chapter_prose[1].scene_order, 2);
        assert_eq!(
            ctx.novel.recent_chapter_prose[1].prose,
            "Safe locker summary."
        );
        assert!(
            !ctx.novel.recent_chapter_prose[1]
                .prose
                .contains("LOCKER_EXPLICIT_SECRET")
        );
        assert!(ctx.novel.recent_chapter_prose[1].elided_reason.is_some());

        let prep = svc
            .prepare_scene(PrepareSceneInput {
                project_id: proj.project_id,
                branch_id: None,
                scene_id: None,
                chapter_id: None,
                book_number: Some(1),
                chapter_number: Some(2),
                scene_order: Some(1),
                character_ids: vec![kael],
                location_id: Some(loc.location_id),
                intent: None,
                budget_tokens: None,
                research_query: None,
                approved_context: None,
            })
            .await
            .unwrap();
        let packet = prep.drafting_packet_v1.expect("drafting packet");
        assert!(
            packet
                .editorial_memory
                .recent_openings
                .iter()
                .any(|o| o.text.contains("REACTOR_BAY_GENERAL_PROSE"))
        );
        assert!(
            !packet
                .editorial_memory
                .recent_openings
                .iter()
                .any(|o| o.text.contains("LOCKER_EXPLICIT_SECRET"))
        );
    }

    #[tokio::test]
    async fn get_chapter_briefing_surfaces_project_wide_evolving_canonical_facts() {
        use spindle_core::models::{
            CanonicalFactEntry, CanonicalFactScope, CommitSceneChangesInput,
            GetChapterBriefingInput,
        };

        let (_tmp, svc) = fresh_service().await;
        let proj = svc
            .create_project(CreateProjectInput {
                name: "BriefingEvolvingFacts".into(),
                project_type: "serial".into(),
                genre: "litrpg".into(),
                reader_contract: ReaderContract {
                    promise: "Track fuel cores across chapters.".into(),
                    style_notes: Vec::new(),
                    boundaries: Vec::new(),
                },
            })
            .await
            .unwrap();

        let fen = make_character(&svc, &proj.project_id, "Fen Orlov").await;
        let loc = svc
            .create_location(CreateLocationInput {
                project_id: proj.project_id.clone(),
                name: "Gantry Four".into(),
                kind: "gantry".into(),
                realm: None,
                summary: "Repair gantry".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap();

        let sc1 = svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: proj.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                chapter_id: None,
                scene_order: 1,
                full_text: "Fen racked four fuel cores.".into(),
                summary: "Fen holds four cores.".into(),
                content_rating: ContentRating::General,
                tone: None,
                location_id: Some(loc.location_id.clone()),
                ..Default::default()
            })
            .await
            .unwrap();

        svc.commit_scene_changes(CommitSceneChangesInput {
            project_id: proj.project_id.clone(),
            scene_id: sc1.scene_id,
            character_states: Vec::new(),
            canonical_facts: vec![CanonicalFactEntry {
                fact_type: Some("inventory".into()),
                key: Some("fuel_cores".into()),
                value: Some("4".into()),
                subject_table: None,
                subject_id: None,
                predicate: None,
                value_kind: None,
                value_text: None,
                value_number: None,
                value_unit: None,
                value_json: None,
                aliases: Vec::new(),
                scope: Some(CanonicalFactScope::Evolving),
                valid_from: None,
                valid_until: None,
                context: None,
                supersedes_fact_id: None,
            }],
            relationship_updates: Vec::new(),
            accept_world_rule_risks: false,
            accept_continuity_risks: false,
            continuity_gate: None,
        })
        .await
        .unwrap();

        let briefing = svc
            .get_chapter_briefing(GetChapterBriefingInput {
                project_id: proj.project_id,
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(2),
                character_ids: vec![fen],
                location_id: Some(loc.location_id),
                format: Some(ContextFormat::Markdown),
                budget_tokens: Some(4000),
                recent_chapter_limit: Some(5),
                token_budget: Some(4000),
            })
            .await
            .unwrap();

        assert!(
            briefing
                .canonical_facts
                .iter()
                .any(|f| f.predicate == "fuel_cores" && f.scope == "evolving"),
            "expected project-wide evolving fact `fuel_cores` in briefing.canonical_facts, got: {:?}",
            briefing.canonical_facts
        );
    }
}

#[path = "tests/scene_craft.rs"]
mod scene_craft;
