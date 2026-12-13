use super::*;

#[tokio::test]
async fn mine_scene_canon_stages_fact_and_payoff_candidate() {
    use spindle_core::models::{CreateNarrativePromiseInput, MineSceneCanonInput, StoryPlacement};
    let (_tmp, svc) = fresh_service_local().await;
    let (project, scene_id, _) = project_with_scene(&svc, "Mine Happy").await;

    // An open promise so the payoff candidate can target a real id.
    let promise = svc
        .create_narrative_promise(CreateNarrativePromiseInput {
            project_id: project.project_id.clone(),
            promise_type: "mystery".to_string(),
            description: "The locked door will be opened".to_string(),
            planted_at: StoryPlacement {
                book_number: 1,
                chapter_number: 1,
                scene_order: Some(1),
                note: None,
            },
            planned_payoff: None,
            notes: Vec::new(),
        })
        .await
        .unwrap();

    // Prose carrying the sentinel + the promise-id marker so the local stub
    // returns a fact delta and a payoff candidate targeting the real promise.
    let prose = format!(
        "The grey-eyed stranger crossed the hall. MOCK_CANON_MINE \
             MOCK_CANON_MINE_PROMISE[{}] as the door swung wide.",
        promise.narrative_promise_id
    );
    set_scene_prose(&svc, &scene_id, &prose).await;

    let out = svc
        .mine_scene_canon(MineSceneCanonInput {
            project_id: project.project_id.clone(),
            scene_id: scene_id.clone(),
        })
        .await
        .unwrap();

    assert_eq!(out.status, "staged");
    assert_eq!(out.superseded_count, 0);
    assert_eq!(out.discarded_count, 0);
    assert_eq!(out.staged.len(), 2);
    let fact = out
        .staged
        .iter()
        .find(|d| d.delta_class == "canonical_fact")
        .expect("canonical_fact staged");
    assert_eq!(fact.evidence, "MOCK_CANON_MINE");
    let payoff = out
        .staged
        .iter()
        .find(|d| d.delta_class == "promise_payoff_candidate")
        .expect("payoff candidate staged");
    assert_eq!(
        payoff.target_id.as_deref(),
        Some(promise.narrative_promise_id.as_str())
    );

    // Rows are persisted on the active branch.
    let branch = svc
        .repository()
        .get_active_branch(&project.project_id)
        .await
        .unwrap();
    let rows = svc
        .repository()
        .list_canon_deltas(
            &project.project_id,
            &branch.id,
            Some("staged"),
            Some(&scene_id),
        )
        .await
        .unwrap();
    assert_eq!(rows.len(), 2);
}

#[tokio::test]
async fn mine_scene_canon_remine_supersedes_but_spares_decided_rows() {
    use crate::sqlite::repository::CanonDeltaDecision;
    use spindle_core::models::MineSceneCanonInput;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, scene_id, _) = project_with_scene(&svc, "Mine Remine").await;
    set_scene_prose(
        &svc,
        &scene_id,
        "A grey stone tower. MOCK_CANON_MINE stands.",
    )
    .await;

    let first = svc
        .mine_scene_canon(MineSceneCanonInput {
            project_id: project.project_id.clone(),
            scene_id: scene_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(first.status, "staged");
    assert_eq!(first.staged.len(), 1);

    // Operator applies the first batch's row — it must survive the remine.
    let applied = svc
        .repository()
        .decide_canon_delta(&first.staged[0].id, CanonDeltaDecision::Applied, "op", None)
        .await
        .unwrap();
    assert_eq!(applied.status, "applied");

    let second = svc
        .mine_scene_canon(MineSceneCanonInput {
            project_id: project.project_id.clone(),
            scene_id: scene_id.clone(),
        })
        .await
        .unwrap();
    // Remine supersedes only prior STAGED rows — the applied one is history.
    assert_eq!(second.status, "staged");
    assert_eq!(second.superseded_count, 0);
    assert_eq!(second.staged.len(), 1);

    let branch = svc
        .repository()
        .get_active_branch(&project.project_id)
        .await
        .unwrap();
    let applied_rows = svc
        .repository()
        .list_canon_deltas(
            &project.project_id,
            &branch.id,
            Some("applied"),
            Some(&scene_id),
        )
        .await
        .unwrap();
    assert_eq!(applied_rows.len(), 1, "the applied row is never superseded");
}

#[tokio::test]
async fn mine_scene_canon_discards_unknown_class_and_fabricated_evidence() {
    // The router returns an unknown class, a fabricated-evidence delta (quote
    // not in prose), and one valid sibling. Only the sibling stages.
    use spindle_core::models::MineSceneCanonInput;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, scene_id, _) = project_with_scene(&svc, "Mine Discard").await;
    // The sentinel keeps the fabricated-evidence discard test focused: the
    // stub's canonical_fact carries evidence "MOCK_CANON_MINE" — present in
    // prose — so it stages, while the injected bad deltas are discarded.
    set_scene_prose(&svc, &scene_id, "MOCK_CANON_MINE_DISCARD marker here.").await;

    let out = svc
        .mine_scene_canon(MineSceneCanonInput {
            project_id: project.project_id.clone(),
            scene_id: scene_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(out.status, "staged");
    assert_eq!(
        out.discarded_count, 2,
        "unknown class + fabricated evidence"
    );
    assert_eq!(out.staged.len(), 1);
    assert_eq!(out.staged[0].delta_class, "canonical_fact");
}

#[tokio::test]
async fn mine_scene_canon_skips_when_rating_uncovered() {
    use spindle_core::models::{ConfigureAgentsInput, ContentRating, MineSceneCanonInput};
    let (tmp, svc) = fresh_service_local().await;
    // Config: review agent covers only non-explicit ratings.
    let config_path = tmp.path().join("mine-routes.toml");
    std::fs::write(
        &config_path,
        r#"
[health_check]
enabled = false

[[agents]]
id = "review-safe"
name = "Review Safe"
provider = "local"
endpoint = "local"
model = "review-safe"
ratings = ["safe", "teen", "mature"]

[[routing]]
route = "review"
agent = "review-safe"
"#,
    )
    .unwrap();
    svc.configure_agents(ConfigureAgentsInput {
        config_path: Some(config_path.display().to_string()),
    })
    .unwrap();

    let (project, scene_id, _) = project_with_scene(&svc, "Mine Explicit").await;
    // Re-save the scene as explicit prose carrying the sentinel.
    let scene = svc.repository().get_scene(&scene_id).await.unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: project.project_id.clone(),
        book_number: scene.book_number,
        chapter_number: scene.chapter_number,
        chapter_id: None,
        scene_order: scene.scene_order,
        full_text: "MOCK_CANON_MINE explicit prose here.".to_string(),
        summary: "explicit".to_string(),
        content_rating: ContentRating::Explicit,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    let out = svc
        .mine_scene_canon(MineSceneCanonInput {
            project_id: project.project_id.clone(),
            scene_id: scene_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(out.status, "skipped");
    assert!(out.staged.is_empty());
    let reason = out.skip_reason.expect("skip reason present");
    assert!(reason.contains("explicit"), "reason names rating: {reason}");

    let branch = svc
        .repository()
        .get_active_branch(&project.project_id)
        .await
        .unwrap();
    let rows = svc
        .repository()
        .list_canon_deltas(&project.project_id, &branch.id, None, Some(&scene_id))
        .await
        .unwrap();
    assert!(rows.is_empty(), "no rows staged on rating skip");
}

#[tokio::test]
async fn mine_scene_canon_skips_empty_prose_without_model_call() {
    use spindle_core::models::MineSceneCanonInput;
    let (_tmp, svc) = fresh_service_local().await;
    let (project, scene_id, _) = project_with_scene(&svc, "Mine Empty").await;
    set_scene_prose(&svc, &scene_id, "   \n  ").await;

    let out = svc
        .mine_scene_canon(MineSceneCanonInput {
            project_id: project.project_id.clone(),
            scene_id: scene_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(out.status, "skipped");
    assert_eq!(out.skip_reason.as_deref(), Some("empty scene"));
    assert!(out.staged.is_empty());
}

#[test]
fn mine_digest_withholds_secret_fact_keys() {
    // The pure digest builder must never surface a secret fact key when the
    // secret gate has stripped it. Non-secret keys remain.
    let digest = MineDigest {
        cast: vec![MineDigestCastEntry {
            id: "character:sara".to_string(),
            name: "Sara".to_string(),
            role: "protagonist".to_string(),
            is_pov: true,
        }],
        open_promises: Vec::new(),
        active_conflicts: Vec::new(),
        arcs: Vec::new(),
        fact_keys: vec![(
            "Sara".to_string(),
            vec!["hair_color".to_string(), "hometown".to_string()],
        )],
    };
    let rendered = build_mine_digest(&digest);
    assert!(rendered.contains("Sara [character:sara] (role: protagonist, chapter POV)"));
    assert!(rendered.contains("hair_color"));
    assert!(rendered.contains("hometown"));
    // A key that was gated out never appears (the service excludes it before
    // building the digest, so the builder simply never receives it).
    assert!(!rendered.contains("true_parentage"));
}

#[tokio::test]
async fn mine_scene_canon_digest_excludes_out_of_circle_secret_key() {
    // Integration: a secret fact whose circle excludes the scene cast must
    // NOT appear in the mining prompt's fact-keys digest; a non-secret key
    // for the same present subject does.
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating,
        RegisterCanonicalFactInput, StoryPlacement,
    };
    let (_tmp, svc) = fresh_service_local().await;
    let (project, scene_id, _) = project_with_scene(&svc, "Mine Secret").await;

    // Two characters: Sara is present in the scene; Mara is the sole secret
    // knower and is NOT present.
    let sara = svc
        .create_character(CreateCharacterInput {
            aliases: Vec::new(),
            project_id: project.project_id.clone(),
            name: "Sara".to_string(),
            summary: "the protagonist".to_string(),
            role: "protagonist".to_string(),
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

    set_scene_prose(&svc, &scene_id, "Sara walked alone through the empty hall.").await;

    let _ = StoryPlacement {
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(1),
        note: None,
    };
    let public_fact = RegisterCanonicalFactInput {
        project_id: project.project_id.clone(),
        scene_id: Some(scene_id.clone()),
        book_number: 1,
        chapter_number: 1,
        fact_type: None,
        key: None,
        value: None,
        context: None,
        subject_table: Some("character".to_string()),
        subject_id: Some(sara.character_id.clone()),
        predicate: Some("hair_color".to_string()),
        value_kind: Some("string".to_string()),
        value_text: Some("auburn".to_string()),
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
    };
    svc.register_canonical_fact(public_fact).await.unwrap();
    // Secret fact about Sara whose circle excludes the present cast (empty
    // holder set → no present cast member knows → withheld).
    let secret_fact = RegisterCanonicalFactInput {
        project_id: project.project_id.clone(),
        scene_id: Some(scene_id.clone()),
        book_number: 1,
        chapter_number: 1,
        fact_type: None,
        key: None,
        value: None,
        context: None,
        subject_table: Some("character".to_string()),
        subject_id: Some(sara.character_id.clone()),
        predicate: Some("true_parentage".to_string()),
        value_kind: Some("string".to_string()),
        value_text: Some("royal blood".to_string()),
        value_number: None,
        value_unit: None,
        value_json: None,
        aliases: Vec::new(),
        scope: None,
        valid_from: None,
        valid_until: None,
        legacy_untyped: None,
        supersedes_fact_id: None,
        secrecy: Some(spindle_core::models::SecrecyScope {
            holder_ids: Vec::new(),
            concealment_note: None,
        }),
    };
    svc.register_canonical_fact(secret_fact).await.unwrap();

    let prompt = svc
        .build_mine_prompt_for_scene(&project.project_id, &scene_id)
        .await
        .unwrap();
    assert!(prompt.contains("hair_color"), "public key present");
    assert!(
        !prompt.contains("true_parentage"),
        "out-of-circle secret key withheld from digest"
    );
    // Fiction frame leads the prompt so stricter provider classifiers (e.g.
    // Qwen) treat the verbatim scene prose as fiction, not real-world content.
    assert!(
        prompt.starts_with("Context and safety frame:"),
        "mine prompt must lead with the fiction frame"
    );
    // Content rating unaffected (guards the plumbing).
    let _ = ContentRating::General;
}

#[tokio::test]
async fn mine_prompt_lists_all_declared_quantity_schemes_and_nested_state_contract() {
    use spindle_core::models::{
        ContentRating, DraftAuthorship, QuantityBand, QuantityDenomination, QuantityScheme,
        SaveSceneDraftInput, SetProjectQuantitySchemeInput,
    };

    let (_tmp, svc) = fresh_service_local().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "MultiSchemeMine".into(),
            project_type: "serial".into(),
            genre: "litrpg".into(),
            reader_contract: ReaderContract {
                promise: "Tight resource tracking.".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let nell = seed_character(&svc, &project.project_id, "Nell").await;
    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: project.project_id.clone(),
        scheme: QuantityScheme {
            measure: "core_charge".to_string(),
            denominations: vec![QuantityDenomination {
                name: "pulse".to_string(),
                per_base: 1,
            }],
            bands: vec![QuantityBand {
                name: "empty".to_string(),
                lower_bound: Some(0),
            }],
            max_band_jump: Some(1),
        },
    })
    .await
    .unwrap();
    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: project.project_id.clone(),
        scheme: QuantityScheme {
            measure: "seal_credits".to_string(),
            denominations: vec![QuantityDenomination {
                name: "credit".to_string(),
                per_base: 1,
            }],
            bands: vec![
                QuantityBand {
                    name: "Unranked".to_string(),
                    lower_bound: Some(0),
                },
                QuantityBand {
                    name: "Brass".to_string(),
                    lower_bound: Some(3),
                },
            ],
            max_band_jump: Some(1),
        },
    })
    .await
    .unwrap();

    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            save_operation: None,
            authorship: DraftAuthorship::Assistant,
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Nell spent her last pulse and hit three credits to unlock Brass."
                .to_string(),
            summary: "Nell advanced to Brass.".to_string(),
            content_rating: ContentRating::General,
            tone: Some("tense".to_string()),
            source_path: None,
            location_id: None,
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

    let prompt = svc
        .build_mine_prompt_for_scene(&project.project_id, &saved.scene_id)
        .await
        .unwrap();
    assert!(prompt.contains("`core_charge` (units: pulse; bands: empty)"));
    assert!(prompt.contains("`seal_credits` (units: credit; bands: Unranked < Brass)"));
    assert!(prompt.contains(&nell));
    assert!(prompt.contains("state: {\"amount\""));
    assert!(prompt.contains("always copy the literal character:... ID string"));
}

#[tokio::test]
async fn build_mine_prompt_for_scene_includes_cast_roles_and_chapter_pov() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating, PlanChapterInput,
        PlanChapterSceneInput, SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service_local().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "CastRoleMine".into(),
            project_type: "serial".into(),
            genre: "litrpg".into(),
            reader_contract: ReaderContract {
                promise: "Tight resource tracking.".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();

    let mk_char = |name: &str, role: &str| CreateCharacterInput {
        aliases: Vec::new(),
        project_id: project.project_id.clone(),
        name: name.to_string(),
        summary: format!("{name} summary"),
        role: role.to_string(),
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
    };
    let fen = svc
        .create_character(mk_char("Fen", "protagonist"))
        .await
        .unwrap();
    let quill = svc
        .create_character(mk_char("Quill", "broker"))
        .await
        .unwrap();

    svc.plan_chapter(PlanChapterInput {
        project_id: project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(fen.character_id.clone()),
        synopsis: "Dock negotiation".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![PlanChapterSceneInput {
            scene_order: 1,
            summary: "Fen pays Quill two cores.".into(),
            beat_structure: Vec::new(),
            character_ids: vec![fen.character_id.clone(), quill.character_id.clone()],
            location_id: None,
            content_rating: Some(ContentRating::General),
            purpose: "Establish debt".into(),
            research_required: None,
            research_tags: Vec::new(),
            explicit_query: None,
        }],
    })
    .await
    .unwrap();

    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Fen handed Quill a stamped docket and kept one cell.".into(),
            summary: "Fen dealt with Quill.".into(),
            content_rating: ContentRating::General,
            tone: None,
            location_id: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let prompt = svc
        .build_mine_prompt_for_scene(&project.project_id, &saved.scene_id)
        .await
        .unwrap();
    assert!(prompt.contains(&format!(
        "Fen [{}] (role: protagonist, chapter POV)",
        fen.character_id
    )));
    assert!(prompt.contains(&format!("Quill [{}] (role: broker)", quill.character_id)));
    assert!(!prompt.contains(&format!(
        "Quill [{}] (role: broker, chapter POV)",
        quill.character_id
    )));
    assert!(prompt.contains("HOLDS/OWNS"));
}

#[test]
fn normalize_mined_cast_ids_resolves_unique_placeholders_and_spares_ambiguity() {
    use crate::sqlite::records::Character;

    let now = chrono::Utc::now();
    let mk_char = |id: &str, name: &str, aliases: Vec<&str>| Character {
        id: id.to_string(),
        project_id: "project:1".to_string(),
        branch_id: "branch:1".to_string(),
        name: name.to_string(),
        normalized_name: name.to_ascii_lowercase(),
        summary: String::new(),
        role: "supporting".to_string(),
        realm: None,
        appearance: None,
        notes: None,
        created_at: now,
        updated_at: now,
        aliases: aliases.into_iter().map(str::to_string).collect(),
    };

    let fen = mk_char("character:01FEN", "Fen Orlov", vec!["Orlov"]);
    let vesper = mk_char("character:01VESPER", "Vesper Kroll", vec![]);
    let chars = vec![fen.clone(), vesper.clone()];

    // Bracketed first name resolves uniquely.
    let mut p1 = serde_json::json!({
        "subject_table": "character",
        "subject_id": "[Fen]",
        "measure": "fuel_cores",
        "state": { "amount": 2 }
    });
    normalize_mined_cast_ids("quantity_change", &mut p1, &chars);
    assert_eq!(p1["subject_id"], "character:01FEN");

    // Uppercase first name resolves uniquely on character_state.
    let mut p2 = serde_json::json!({ "character_id": "FEN", "status": ["tired"] });
    normalize_mined_cast_ids("character_state", &mut p2, &chars);
    assert_eq!(p2["character_id"], "character:01FEN");

    // Existing valid ID is untouched.
    let mut p3 = serde_json::json!({ "subject_id": "character:01VESPER" });
    normalize_mined_cast_ids("quantity_change", &mut p3, &chars);
    assert_eq!(p3["subject_id"], "character:01VESPER");

    // Ambiguous first name across two characters stays untouched (never guesses).
    let fen2 = mk_char("character:02FEN", "Fen Kroll", vec![]);
    let ambiguous_chars = vec![fen, fen2];
    let mut p4 = serde_json::json!({ "subject_id": "Fen" });
    normalize_mined_cast_ids("quantity_change", &mut p4, &ambiguous_chars);
    assert_eq!(p4["subject_id"], "Fen");
}

#[tokio::test]
async fn build_mine_prompt_for_scene_includes_forename_only_and_planned_cast() {
    use spindle_core::models::{
        CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating,
        SaveSceneDraftInput,
    };

    let (_tmp, svc) = fresh_service_local().await;
    let project = svc
        .create_project(CreateProjectInput {
            name: "ForenameCastMine".into(),
            project_type: "serial".into(),
            genre: "litrpg".into(),
            reader_contract: ReaderContract {
                promise: "Sharp ledger tracking.".into(),
                style_notes: vec![],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();

    let mk_char = |name: &str, role: &str| CreateCharacterInput {
        aliases: Vec::new(),
        project_id: project.project_id.clone(),
        name: name.to_string(),
        summary: format!("{name} summary"),
        role: role.to_string(),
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
    };
    let fen = svc
        .create_character(mk_char("Fen Orlov", "protagonist"))
        .await
        .unwrap();
    let vesper = svc
        .create_character(mk_char("Vesper Kroll", "syndicate_broker"))
        .await
        .unwrap();

    // Prose deliberately omits "Orlov" and "Fen Orlov" — uses only forename "Fen".
    let saved = svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order: 1,
            full_text: "Fen tendered two cores to Vesper Kroll behind the bolted hatch."
                .to_string(),
            summary: "Fen settled with Vesper.".into(),
            content_rating: ContentRating::Explicit,
            tone: None,
            location_id: None,
            ..Default::default()
        })
        .await
        .unwrap();

    let prompt = svc
        .build_mine_prompt_for_scene(&project.project_id, &saved.scene_id)
        .await
        .unwrap();
    assert!(prompt.contains(&format!(
        "Fen Orlov [{}] (role: protagonist)",
        fen.character_id
    )));
    assert!(prompt.contains(&format!(
        "Vesper Kroll [{}] (role: syndicate_broker)",
        vesper.character_id
    )));
    assert!(prompt.contains("PENDING_ENTITY_CREATE_*"));
}

#[tokio::test]
async fn remine_inherited_scene_preserves_parent_branch_pending_deltas() {
    use spindle_core::models::{
        CreateBranchInput, ListCanonDeltasInput, MineSceneCanonInput, SwitchBranchInput,
    };

    let (_tmp, svc) = fresh_service_local().await;
    let (project, scene_id, _) = project_with_scene(&svc, "Mine Inherited Scene").await;
    set_scene_prose(
        &svc,
        &scene_id,
        "A grey stone tower. MOCK_CANON_MINE stands.",
    )
    .await;
    let main = svc
        .repository()
        .get_active_branch(&project.project_id)
        .await
        .unwrap();
    let input = || MineSceneCanonInput {
        project_id: project.project_id.clone(),
        scene_id: scene_id.clone(),
    };
    let staged = || ListCanonDeltasInput {
        project_id: project.project_id.clone(),
        status: Some("staged".into()),
        scene_id: Some(scene_id.clone()),
        chapter_range: None,
    };
    let parent_mining = svc.mine_scene_canon(input()).await.unwrap();
    assert_eq!(parent_mining.staged.len(), 1);

    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            name: "Alternative Ending".into(),
            branch_type: "draft".into(),
            description: None,
            parent_branch_id: Some(main.id.clone()),
        })
        .await
        .unwrap();
    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: child.branch_id,
    })
    .await
    .unwrap();
    let child_first = svc.mine_scene_canon(input()).await.unwrap();
    assert_eq!(child_first.staged.len(), 1);
    let child_second = svc.mine_scene_canon(input()).await.unwrap();
    assert_eq!(child_second.superseded_count, 1);
    assert_eq!(child_second.staged.len(), 1);
    let child_queue = svc.list_canon_deltas(staged()).await.unwrap().deltas;
    assert_eq!(child_queue.len(), 1);
    assert_eq!(child_queue[0].id, child_second.staged[0].id);

    svc.switch_branch(SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: main.id,
    })
    .await
    .unwrap();
    let parent_queue = svc.list_canon_deltas(staged()).await.unwrap().deltas;
    assert_eq!(
        parent_queue.len(),
        1,
        "re-mining an inherited scene on a child must spare the parent's pending proposal"
    );
    assert_eq!(parent_queue[0].id, parent_mining.staged[0].id);
    assert_eq!(child_first.superseded_count, 0);
}

mod remine {
    use super::*;
    use spindle_core::models::{
        CanonDeltaDecisionInput, ChapterRange, CreateBranchInput, DecideCanonDeltasInput,
        ListCanonDeltasInput, MineSceneCanonInput, SwitchBranchInput,
    };

    async fn fixture() -> (TempDir, SqliteSpindleService, MineSceneCanonInput, String) {
        let (tmp, svc) = fresh_service_local().await;
        let (project, scene_id, _) = project_with_scene(&svc, "Mining scope").await;
        set_scene_prose(&svc, &scene_id, "The grey tower waits. MOCK_CANON_MINE").await;
        let input = MineSceneCanonInput {
            project_id: project.project_id,
            scene_id,
        };
        (tmp, svc, input, project.branch_id)
    }

    async fn switch(svc: &SqliteSpindleService, input: &MineSceneCanonInput, branch: &str) {
        svc.switch_branch(SwitchBranchInput {
            project_id: input.project_id.clone(),
            branch_id: branch.into(),
        })
        .await
        .unwrap();
    }

    async fn child(
        svc: &SqliteSpindleService,
        input: &MineSceneCanonInput,
        main: &str,
        name: &str,
    ) -> String {
        let id = svc
            .create_branch(CreateBranchInput {
                project_id: input.project_id.clone(),
                name: name.into(),
                branch_type: "draft".into(),
                description: None,
                parent_branch_id: Some(main.into()),
            })
            .await
            .unwrap()
            .branch_id;
        switch(svc, input, &id).await;
        id
    }

    fn decision(input: &MineSceneCanonInput, id: &str, action: &str) -> DecideCanonDeltasInput {
        DecideCanonDeltasInput {
            project_id: input.project_id.clone(),
            decided_by: Some("writer".into()),
            decisions: vec![CanonDeltaDecisionInput {
                delta_id: id.to_string(),
                action: action.into(),
                edit: None,
                note: None,
            }],
        }
    }

    fn history(tmp: &TempDir) -> Vec<(String, String, String)> {
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        conn.prepare("SELECT id,branch_id,status FROM canon_delta ORDER BY rowid")
            .unwrap()
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)))
            .unwrap()
            .collect::<rusqlite::Result<Vec<_>>>()
            .unwrap()
    }

    fn facts(tmp: &TempDir) -> i64 {
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        conn.query_row("SELECT count(*) FROM canonical_fact", [], |row| row.get(0))
            .unwrap()
    }

    #[tokio::test]
    async fn remine_late_insert_failure_rolls_back_supersession_and_entire_batch() {
        let (tmp, svc, input, main) = fixture().await;
        let prior = svc.mine_scene_canon(input.clone()).await.unwrap();
        assert_eq!(prior.staged.len(), 1);
        let before = history(&tmp);
        set_scene_prose(
            &svc,
            &input.scene_id,
            "MOCK_CANON_MINE MOCK_CANON_MINE_PROMISE[narrative_promise:target] the tower",
        )
        .await;
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER abort_second BEFORE INSERT ON canon_delta
          WHEN NEW.delta_class='promise_payoff_candidate'
          BEGIN SELECT RAISE(ABORT,'second proposal refused'); END;",
        )
        .unwrap();
        let error = svc.mine_scene_canon(input.clone()).await.unwrap_err();
        assert!(format!("{error:#}").contains("second proposal refused"));
        assert_eq!(
            history(&tmp),
            before,
            "a rejected batch must leave the user's prior proposal intact"
        );
        conn.execute_batch("DROP TRIGGER abort_second").unwrap();
        let retry = svc.mine_scene_canon(input.clone()).await.unwrap();
        assert_eq!((retry.superseded_count, retry.staged.len()), (1, 2));
        assert_eq!(
            history(&tmp),
            vec![
                (
                    prior.staged[0].id.clone(),
                    main.clone(),
                    "superseded".into()
                ),
                (retry.staged[0].id.clone(), main.clone(), "staged".into()),
                (retry.staged[1].id.clone(), main, "staged".into()),
            ]
        );
    }

    #[tokio::test]
    async fn remine_inherited_proposals_are_listed_in_the_effective_chapter_range() {
        let (_tmp, svc, input, main) = fixture().await;
        let branch = child(&svc, &input, &main, "Side").await;
        let row = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let list = svc
            .list_canon_deltas(ListCanonDeltasInput {
                project_id: input.project_id.clone(),
                status: Some("staged".into()),
                scene_id: None,
                chapter_range: Some(ChapterRange {
                    book_number: 1,
                    start: 1,
                    end: 1,
                }),
            })
            .await
            .unwrap();
        assert_eq!(list.deltas.len(), 1);
        assert_eq!(list.deltas[0].id, row.id);
        assert_eq!(list.deltas[0].branch_id, branch);
    }

    #[tokio::test]
    async fn remine_parent_child_sibling_and_empty_result_have_independent_histories() {
        let (tmp, svc, input, main) = fixture().await;
        let parent = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let first = child(&svc, &input, &main, "First").await;
        let a = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let second = child(&svc, &input, &main, "Second").await;
        let b = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        svc.decide_canon_deltas(decision(&input, &b.id, "reject"))
            .await
            .unwrap();
        switch(&svc, &input, &main).await;
        set_scene_prose(&svc, &input.scene_id, "The tower waits.").await;
        switch(&svc, &input, &first).await;
        let empty = svc.mine_scene_canon(input.clone()).await.unwrap();
        assert_eq!((empty.superseded_count, empty.staged.len()), (1, 0));
        assert_eq!(
            svc.mine_scene_canon(input).await.unwrap().superseded_count,
            0
        );
        assert_eq!(
            history(&tmp),
            vec![
                (parent.id, main, "staged".into()),
                (a.id, first, "superseded".into()),
                (b.id, second, "rejected".into()),
            ]
        );
    }

    #[tokio::test]
    async fn remine_a_physical_parent_shadowed_by_a_child_is_not_the_active_scene() {
        let (tmp, svc, input, main) = fixture().await;
        let prior = svc.mine_scene_canon(input.clone()).await.unwrap();
        let branch = child(&svc, &input, &main, "Local").await;
        set_scene_prose(
            &svc,
            &input.scene_id,
            "This local slot replaced the parent scene. MOCK_CANON_MINE",
        )
        .await;
        let local = svc
            .repository()
            .list_scenes_by_project_and_branch(&input.project_id, &branch)
            .await
            .unwrap();
        assert_eq!(local.len(), 1);
        assert_ne!(local[0].id, input.scene_id);
        let log = svc
            .repository()
            .model_router()
            .install_dispatch_recorder()
            .unwrap();
        let result = svc.mine_scene_canon(input.clone()).await;
        assert_eq!(
            log.lock().unwrap().len(),
            0,
            "hidden parent should not be dispatched"
        );
        assert!(result.is_err());
        assert_eq!(
            history(&tmp),
            vec![(prior.staged[0].id.clone(), main, "staged".into())]
        );
        let new = svc
            .mine_scene_canon(MineSceneCanonInput {
                scene_id: local[0].id.clone(),
                ..input
            })
            .await
            .unwrap();
        assert_eq!(new.staged[0].branch_id, branch);
        use crate::ai::DispatchRecord;
        let events = log.lock().unwrap();
        assert!(
            matches!(events.as_slice(),
              [DispatchRecord::Rejection { route: first, .. }, DispatchRecord::Dispatch {route: second,..}] if first=="mine"&&second=="review"
            ),
            "{events:?}"
        );
    }

    #[tokio::test]
    async fn remine_cannot_decide_a_sibling_proposal_by_id() {
        let (tmp, svc, input, main) = fixture().await;
        let parent = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let before = history(&tmp);
        child(&svc, &input, &main, "Off branch").await;
        let result = svc
            .decide_canon_deltas(decision(&input, &parent.id, "reject"))
            .await;
        assert_eq!(history(&tmp), before);
        assert!(result.is_err());
        switch(&svc, &input, &main).await;
        assert_eq!(
            svc.decide_canon_deltas(decision(&input, &parent.id, "reject"))
                .await
                .unwrap()
                .rejected_count,
            1
        );
    }

    #[tokio::test]
    async fn remine_between_decision_preflight_and_apply_never_commits_a_stale_fact() {
        let (tmp, svc, input, main) = fixture().await;
        let row = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let other = SqliteSpindleService::new(Repository::with_model_router(
            SqlitePool::open(&tmp.path().join("svc.db")).await.unwrap(),
            tmp.path().join("data"),
            crate::ai::ModelRouter::local_only(),
        ));
        assert_eq!(facts(&tmp), 0);
        let decision_request = decision(&input, &row.id, "apply");
        let result = svc
            .decide_canon_deltas_with_seam(decision_request, || async {
                let concurrent = other.mine_scene_canon(input.clone()).await.unwrap();
                assert_eq!(concurrent.superseded_count, 1);
            })
            .await;
        let rows = history(&tmp);
        assert_eq!(rows[0], (row.id, main, "superseded".into()));
        assert_eq!(rows[1].2, "staged");
        assert_eq!(
            facts(&tmp),
            0,
            "supersession must win before any stale apply side effect"
        );
        assert!(result.is_err() || result.unwrap().failed_count == 1);
        assert_eq!(
            svc.decide_canon_deltas(decision(&input, &rows[1].0, "apply"))
                .await
                .unwrap()
                .applied_count,
            1
        );
        assert_eq!(facts(&tmp), 1);
    }

    #[tokio::test]
    async fn remine_decision_failure_leaves_no_fact_without_an_applied_receipt() {
        let (tmp, svc, input, _) = fixture().await;
        let row = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        conn.execute_batch("CREATE TRIGGER reject_decision BEFORE UPDATE OF status ON canon_delta WHEN NEW.status='applied'
                BEGIN SELECT RAISE(ABORT,'decision write refused'); END;").unwrap();
        let result = svc
            .decide_canon_deltas(decision(&input, &row.id, "apply"))
            .await;
        assert!(format!("{result:?}").contains("decision write refused"));
        assert_eq!(history(&tmp)[0].2, "staged");
        assert_eq!(facts(&tmp), 0);
        conn.execute_batch("DROP TRIGGER reject_decision").unwrap();
        assert_eq!(
            svc.decide_canon_deltas(decision(&input, &row.id, "apply"))
                .await
                .unwrap()
                .applied_count,
            1
        );
        assert_eq!(facts(&tmp), 1);
    }

    #[derive(Clone, Copy)]
    enum DuringInference {
        Edit,
        Switch,
        Unchanged,
    }

    async fn mine_while(change: DuringInference) {
        use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
        let (tmp, svc, input, main) = fixture().await;
        let branch = child(&svc, &input, &main, "Other").await;
        switch(&svc, &input, &main).await;
        let prior = svc.mine_scene_canon(input.clone()).await.unwrap();
        assert_eq!(prior.staged.len(), 1);
        let before = history(&tmp);
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let config = tmp.path().join("mine.toml");
        std::fs::write(
            &config,
            format!(
                r#"
[health_check]
enabled = false
[[agents]]
id = "provider"
name = "Provider"
provider = "openai-compatible"
endpoint = "http://{}/v1"
model = "mine"
ratings = ["general"]
[[routing]]
route = "mine"
agent = "provider"
"#,
                listener.local_addr().unwrap()
            ),
        )
        .unwrap();
        svc.repository()
            .model_router()
            .configure(config.to_str())
            .unwrap();

        let respond = async {
            let (socket, _) = listener.accept().await.unwrap();
            let mut stream = BufReader::new(socket);
            let mut length = None;
            loop {
                let mut line = String::new();
                assert!(stream.read_line(&mut line).await.unwrap() > 0);
                if line.trim().is_empty() {
                    break;
                }
                if let Some(n) = line.to_lowercase().strip_prefix("content-length:") {
                    length = Some(n.trim().parse::<usize>().unwrap());
                }
            }
            let mut body = vec![0; length.unwrap()];
            stream.read_exact(&mut body).await.unwrap();
            assert!(
                String::from_utf8(body)
                    .unwrap()
                    .contains("The grey tower waits.")
            );
            match change {
                DuringInference::Edit => {
                    set_scene_prose(&svc, &input.scene_id, "The tower is gone.").await
                }
                DuringInference::Switch => switch(&svc, &input, &branch).await,
                DuringInference::Unchanged => {}
            }
            let response = serde_json::json!({
                "choices": [{"message":{"role":"assistant","content":"{\"deltas\":[]}"},"finish_reason":"stop"}]
            }).to_string();
            stream.write_all(format!("HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{response}", response.len()).as_bytes()).await.unwrap();
        };

        let (out, _) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
            tokio::join!(svc.mine_scene_canon(input.clone()), respond)
        })
        .await
        .expect("mining should not block a concurrent writer during inference");
        match change {
            DuringInference::Unchanged => {
                let result = out.unwrap();
                assert_eq!(
                    (result.status.as_str(), result.superseded_count),
                    ("staged", 1)
                );
                assert_eq!(history(&tmp)[0].2, "superseded");
            }
            _ => {
                assert_eq!(
                    history(&tmp),
                    before,
                    "a stale provider response replaced a valid batch"
                );
                assert!(
                    out.is_err(),
                    "stale provider response was accepted: {out:?}"
                );
            }
        }
    }

    #[tokio::test]
    async fn remine_discards_response_after_scene_edit() {
        mine_while(DuringInference::Edit).await;
    }

    #[tokio::test]
    async fn remine_discards_response_after_branch_switch() {
        mine_while(DuringInference::Switch).await;
    }

    #[tokio::test]
    async fn remine_publishes_response_for_unchanged_scene() {
        mine_while(DuringInference::Unchanged).await;
    }

    #[tokio::test]
    async fn remine_branch_change_between_preflight_and_decision_keeps_parent_staged() {
        let (tmp, svc, input, main) = fixture().await;
        let branch = child(&svc, &input, &main, "Other").await;
        switch(&svc, &input, &main).await;
        let row = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let before = history(&tmp);
        let result = svc
            .decide_canon_deltas_with_seam(decision(&input, &row.id, "reject"), || async {
                switch(&svc, &input, &branch).await;
            })
            .await;
        assert_eq!(history(&tmp), before);
        assert!(result.is_err() || result.unwrap().failed_count == 1);
    }

    #[tokio::test]
    async fn remine_cannot_apply_an_inherited_delta_after_its_scene_is_shadowed() {
        let (tmp, svc, input, main) = fixture().await;
        child(&svc, &input, &main, "Writer").await;
        let proposal = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let before = history(&tmp);
        let result = svc
            .decide_canon_deltas_with_seam(decision(&input, &proposal.id, "apply"), || async {
                set_scene_prose(&svc, &input.scene_id, "Child has replaced the grey tower.").await;
            })
            .await;
        assert_eq!(facts(&tmp), 0, "shadowed proposal applied: {result:?}");
        assert_eq!(history(&tmp), before);
        assert_eq!(result.unwrap().failed_count, 1);
        assert_eq!(
            svc.decide_canon_deltas(decision(&input, &proposal.id, "reject"))
                .await
                .unwrap()
                .rejected_count,
            1
        );
    }

    #[tokio::test]
    async fn remine_can_reject_but_cannot_apply_a_proposal_after_a_prose_change() {
        let (tmp, svc, input, _) = fixture().await;
        let proposal = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let before = history(&tmp);
        set_scene_prose(&svc, &input.scene_id, "The tower is gone.").await;
        let result = svc
            .decide_canon_deltas(decision(&input, &proposal.id, "apply"))
            .await;
        assert_eq!(facts(&tmp), 0, "outdated proposal applied: {result:?}");
        assert_eq!(history(&tmp), before);
        assert!(result.is_err());
        assert_eq!(
            svc.decide_canon_deltas(decision(&input, &proposal.id, "reject"))
                .await
                .unwrap()
                .rejected_count,
            1
        );
    }

    #[tokio::test]
    async fn remine_duplicate_decisions_fail_before_any_side_effects() {
        let (tmp, svc, input, _) = fixture().await;
        let proposal = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let before = history(&tmp);
        let mut request = decision(&input, &proposal.id, "apply");
        request
            .decisions
            .push(decision(&input, &proposal.id, "reject").decisions.remove(0));
        let result = svc.decide_canon_deltas(request).await;
        assert_eq!(facts(&tmp), 0, "duplicate decision applied: {result:?}");
        assert_eq!(history(&tmp), before);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn remine_cannot_redirect_a_decision_to_another_project_and_scene() {
        let (tmp, svc, input, _) = fixture().await;
        let proposal = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let (other, scene_id, _) = project_with_scene(&svc, "Another project").await;
        let before = history(&tmp);
        let mut request = decision(&input, &proposal.id, "apply");
        let mut edit = proposal.payload;
        edit["project_id"] = serde_json::json!(other.project_id);
        edit["scene_id"] = serde_json::json!(scene_id);
        request.decisions[0].edit = Some(edit);
        let result = svc.decide_canon_deltas(request).await;
        assert_eq!(facts(&tmp), 0, "redirected decision applied: {result:?}");
        assert_eq!(history(&tmp), before);
        assert!(result.is_err());
    }

    #[tokio::test]
    async fn remine_applying_a_child_proposal_does_not_pay_off_a_parent_promise() {
        use spindle_core::models::{CreateNarrativePromiseInput, StoryPlacement};
        let (tmp, svc, input, main) = fixture().await;
        let promise = svc
            .create_narrative_promise(CreateNarrativePromiseInput {
                project_id: input.project_id.clone(),
                promise_type: "mystery".into(),
                description: "Grey tower mystery".into(),
                planted_at: StoryPlacement {
                    book_number: 1,
                    chapter_number: 1,
                    scene_order: Some(1),
                    note: None,
                },
                planned_payoff: None,
                notes: vec![],
            })
            .await
            .unwrap()
            .narrative_promise_id;
        let initial = svc
            .repository()
            .get_narrative_promise(&promise)
            .await
            .unwrap();
        set_scene_prose(
            &svc,
            &input.scene_id,
            &format!("MOCK_CANON_MINE MOCK_CANON_MINE_PROMISE[{promise}]"),
        )
        .await;
        child(&svc, &input, &main, "Alternative").await;
        let candidate = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .into_iter()
            .find(|d| d.delta_class == "promise_payoff_candidate")
            .unwrap();
        let before = history(&tmp);
        let result = svc
            .decide_canon_deltas(decision(&input, &candidate.id, "apply"))
            .await;
        let current = svc
            .repository()
            .get_narrative_promise(&promise)
            .await
            .unwrap();
        assert_eq!(
            current.status, initial.status,
            "parent promise changed: {result:?}"
        );
        assert_eq!(history(&tmp), before);
        assert!(result.is_err());
    }

    async fn stage_proposal(
        svc: &SqliteSpindleService,
        input: &MineSceneCanonInput,
        branch: &str,
        class: &str,
        payload: serde_json::Value,
    ) -> String {
        svc.repository()
            .stage_canon_delta(crate::sqlite::repository::StageCanonDeltaParams {
                project_id: input.project_id.clone(),
                branch_id: branch.into(),
                scene_id: input.scene_id.clone(),
                authoring_run_id: None,
                delta_class: class.into(),
                target_id: None,
                payload,
                evidence: "The grey tower waits.".into(),
                confidence: "high".into(),
            })
            .await
            .unwrap()
            .id
    }

    #[tokio::test]
    async fn remine_inherited_beat_annotation_preserves_parent_annotation() {
        use spindle_core::models::AnnotateSceneBeatsInput;
        let (tmp, svc, input, main) = fixture().await;
        let old = svc
            .annotate_scene_beats(AnnotateSceneBeatsInput {
                project_id: input.project_id.clone(),
                scene_id: input.scene_id.clone(),
                beats: vec![],
                motif_ids: vec![],
                theme_ids: vec![],
                conflict_ids: vec![],
                intensity: Some(0.2),
            })
            .await
            .unwrap();
        let side = child(&svc, &input, &main, "Annotation alternative").await;
        let delta = stage_proposal(
            &svc,
            &input,
            &side,
            "beat_annotation",
            serde_json::json!({"intensity": 0.8}),
        )
        .await;
        let result = svc
            .decide_canon_deltas(decision(&input, &delta, "apply"))
            .await
            .unwrap();
        assert_eq!(result.applied_count, 1, "{result:?}");
        assert_eq!(history(&tmp), vec![(delta, side.clone(), "applied".into())]);
        let parent = svc
            .repository()
            .get_scene_beat_annotation(&main, &input.scene_id)
            .await
            .unwrap()
            .unwrap();
        assert_eq!(
            parent.intensity,
            Some(0.2),
            "child receipt committed after replacing parent annotation (prior id: {}, new id: {})",
            old.scene_annotation_id,
            parent.id
        );
        assert_eq!(parent.id, old.scene_annotation_id);
        let own = svc
            .repository()
            .get_scene_beat_annotation(&side, &input.scene_id)
            .await
            .unwrap()
            .expect("child annotation");
        assert_eq!(own.intensity, Some(0.8));
    }

    #[tokio::test]
    async fn remine_inherited_scene_supports_approval_of_child_owned_promise() {
        use spindle_core::models::{CreateNarrativePromiseInput, StoryPlacement};
        let (tmp, svc, input, main) = fixture().await;
        let side = child(&svc, &input, &main, "Promise alternative").await;
        let promise = svc
            .create_narrative_promise(CreateNarrativePromiseInput {
                project_id: input.project_id.clone(),
                promise_type: "mystery".into(),
                description: "Tower".into(),
                planted_at: StoryPlacement {
                    book_number: 1,
                    chapter_number: 1,
                    scene_order: Some(1),
                    note: None,
                },
                planned_payoff: None,
                notes: vec![],
            })
            .await
            .unwrap()
            .narrative_promise_id;
        assert_eq!(
            svc.repository()
                .get_narrative_promise(&promise)
                .await
                .unwrap()
                .branch_id,
            side
        );
        let delta = stage_proposal(
            &svc,
            &input,
            &side,
            "promise_payoff_candidate",
            serde_json::json!({"narrative_promise_id": promise}),
        )
        .await;
        let result = svc
            .decide_canon_deltas(decision(&input, &delta, "apply"))
            .await
            .unwrap();
        assert_eq!(result.applied_count, 1, "{result:?}");
        assert_eq!(history(&tmp), vec![(delta, side, "applied".into())]);
        let current = svc
            .repository()
            .get_narrative_promise(&promise)
            .await
            .unwrap();
        assert_eq!(current.status, "paid_off");
        let event = current.status_history.last().unwrap();
        assert_eq!(
            event.source_scene_id.as_deref(),
            Some(input.scene_id.as_str())
        );
        let at = event.at.as_ref().unwrap();
        assert_eq!(
            (at.book_number, at.chapter_number, at.scene_order),
            (1, 1, Some(1))
        );
    }

    #[tokio::test]
    async fn remine_distinct_same_scene_approvals_commit_and_retries_do_not_repeat() {
        let (tmp, svc, input, main) = fixture().await;
        let first = stage_proposal(&svc, &input, &main, "canonical_fact",
            serde_json::json!({"subject_table":"project", "predicate":"tower_colour", "value_text":"grey"})).await;
        let second = stage_proposal(&svc, &input, &main, "canonical_fact",
            serde_json::json!({"subject_table":"project", "predicate":"tower_shape", "value_text":"round"})).await;
        let mut request = decision(&input, &first, "apply");
        request
            .decisions
            .extend(decision(&input, &second, "apply").decisions);
        let result = svc.decide_canon_deltas(request).await.unwrap();
        assert_eq!(result.applied_count, 2, "{result:?}");
        assert_eq!(facts(&tmp), 2);
        assert!(
            svc.decide_canon_deltas(decision(&input, &second, "apply"))
                .await
                .is_err()
        );
        assert_eq!(facts(&tmp), 2);
        assert_eq!(
            history(&tmp),
            vec![
                (first, main.clone(), "applied".into()),
                (second, main, "applied".into())
            ]
        );
    }

    #[tokio::test]
    async fn remine_older_clock_scene_save_invalidates_staged_revision() {
        let (tmp, svc, input, main) = fixture().await;
        let proposal = svc
            .mine_scene_canon(input.clone())
            .await
            .unwrap()
            .staged
            .remove(0);
        let before = history(&tmp);
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        // Stage committed first, but the later writer had already captured its clock.
        conn.execute(
            "UPDATE scene SET full_text = 'The tower has fallen.',
             updated_at = (SELECT created_at - 1 FROM canon_delta WHERE id = ?1) WHERE id = ?2",
            rusqlite::params![proposal.id, input.scene_id],
        )
        .unwrap();
        let result = svc
            .decide_canon_deltas(decision(&input, &proposal.id, "apply"))
            .await;
        assert_eq!(
            facts(&tmp),
            0,
            "out-of-order scene save permitted an outdated approval: {result:?}"
        );
        assert_eq!(history(&tmp), before);
        assert!(result.is_err());
        assert_eq!(
            svc.decide_canon_deltas(decision(&input, &proposal.id, "reject"))
                .await
                .unwrap()
                .rejected_count,
            1
        );
        assert_eq!(history(&tmp), vec![(proposal.id, main, "rejected".into())]);
    }

    #[tokio::test]
    async fn remine_migrated_legacy_proposals_keep_timestamp_validation() {
        let (tmp, _warm) = fresh_service_local().await;
        let legacy_path = tmp.path().join("legacy.db");
        {
            let mut conn = rusqlite::Connection::open(&legacy_path).unwrap();
            crate::sqlite::migrations::runner()
                .set_target(refinery::Target::Version(65))
                .run(&mut conn)
                .unwrap();
            conn.execute_batch(r#"
                INSERT INTO project (id, name, project_type, genre, reader_contract, created_at, updated_at)
                VALUES ('project:legacy', 'Legacy', 'novel', 'fantasy', '{"promise":"P","style_notes":[],"boundaries":[]}', 1, 1);
                INSERT INTO bible_branch (id, project_id, name, status, created_at, updated_at)
                VALUES ('bible_branch:legacy', 'project:legacy', 'main', 'active', 1, 1);
                INSERT INTO book (id, project_id, book_number, created_at)
                VALUES ('book:legacy', 'project:legacy', 1, 1);
                INSERT INTO chapter (id, project_id, book_id, book_number, chapter_number, created_at)
                VALUES ('chapter:legacy', 'project:legacy', 'book:legacy', 1, 1, 1);
                INSERT INTO scene (id, project_id, branch_id, book_id, chapter_id, book_number, chapter_number,
                    scene_order, full_text, summary, content_rating, created_at, updated_at)
                VALUES ('scene:legacy', 'project:legacy', 'bible_branch:legacy', 'book:legacy', 'chapter:legacy',
                        1, 1, 1, 'The tower is grey.', 'A tower.', 'General', 1, 1);
                INSERT INTO canon_delta (id, project_id, branch_id, scene_id, delta_class, payload,
                    evidence, confidence, status, created_at, updated_at)
                VALUES ('canon_delta:legacy1', 'project:legacy', 'bible_branch:legacy', 'scene:legacy', 'canonical_fact',
                        '{"predicate":"tower_colour","value_text":"grey"}', 'The tower is grey.', 'high', 'staged', 2, 2),
                       ('canon_delta:legacy2', 'project:legacy', 'bible_branch:legacy', 'scene:legacy', 'canonical_fact',
                        '{"predicate":"tower_material","value_text":"stone"}', 'The tower is grey.', 'high', 'staged', 2, 2);
            "#).unwrap();
        }
        let pool = SqlitePool::open(&legacy_path).await.unwrap();
        let svc = SqliteSpindleService::new(Repository::with_model_router(
            pool,
            tmp.path().join("data"),
            crate::ai::ModelRouter::local_only(),
        ));
        let input = MineSceneCanonInput {
            project_id: "project:legacy".into(),
            scene_id: "scene:legacy".into(),
        };
        let conn = rusqlite::Connection::open(&legacy_path).unwrap();
        let unbound: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM canon_delta WHERE source_fingerprint IS NULL",
                [],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(unbound, 2);
        let accepted = svc
            .decide_canon_deltas(decision(&input, "canon_delta:legacy1", "apply"))
            .await
            .unwrap();
        assert_eq!(accepted.applied_count, 1, "{accepted:?}");
        conn.execute("UPDATE scene SET full_text = 'The tower is gone.', updated_at = 3 WHERE id = 'scene:legacy'", []).unwrap();
        assert!(
            svc.decide_canon_deltas(decision(&input, "canon_delta:legacy2", "apply"))
                .await
                .is_err()
        );
        let durable: (i64, String) = conn
            .query_row(
                "SELECT (SELECT COUNT(*) FROM canonical_fact),
            (SELECT status FROM canon_delta WHERE id = 'canon_delta:legacy2')",
                [],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        assert_eq!(durable, (1, "staged".into()));
    }

    #[tokio::test]
    async fn remine_failed_embedding_refresh_cannot_overwrite_a_direct_rename() {
        use spindle_core::models::UpdateEntityInput;
        let (tmp, svc, input, main) = fixture().await;
        let conn = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
        conn.execute_batch(
            "CREATE TRIGGER refuse_first_embedding BEFORE INSERT ON search_embedding
            WHEN NEW.title = 'Unrenamed Keeper'
            BEGIN SELECT RAISE(ABORT, 'search refresh refused'); END;",
        )
        .unwrap();
        let delta = stage_proposal(&svc, &input, &main, "entity_candidate", serde_json::json!({
            "kind": "character", "name": "Unrenamed Keeper", "description": "Keeper of the tower."
        })).await;
        let result = svc
            .decide_canon_deltas(decision(&input, &delta, "apply"))
            .await
            .unwrap();
        assert_eq!(result.applied_count, 1);
        let entity = result.results[0].applied_record_id.as_deref().unwrap();
        assert_eq!(history(&tmp), vec![(delta, main.clone(), "applied".into())]);
        let pending: String = conn
            .query_row(
                "SELECT title FROM planning_embedding_refresh
            WHERE project_id = ?1 AND branch_id = ?2 AND entity_id = ?3",
                rusqlite::params![input.project_id, main, entity],
                |row| row.get(0),
            )
            .unwrap();
        assert_eq!(pending, "Unrenamed Keeper");
        conn.execute_batch("DROP TRIGGER refuse_first_embedding;")
            .unwrap();
        svc.update_entity(UpdateEntityInput {
            entity_type: "character".into(),
            entity_id: entity.into(),
            changes: serde_json::json!({"name": "Renamed Keeper"}),
            allow_rename: Some(true),
        })
        .await
        .unwrap();
        let read_index = || {
            let db = rusqlite::Connection::open(tmp.path().join("svc.db")).unwrap();
            db.query_row("SELECT title FROM search_embedding WHERE project_id = ?1 AND branch_id = ?2 AND entity_id = ?3",
                rusqlite::params![input.project_id, main, entity], |row| row.get::<_, String>(0)).unwrap()
        };
        assert_eq!(read_index(), "Renamed Keeper");
        assert_eq!(
            svc.repository()
                .flush_planning_embeddings(&input.project_id)
                .await
                .unwrap(),
            0
        );
        assert_eq!(read_index(), "Renamed Keeper");
        assert_eq!(
            svc.repository().get_character(entity).await.unwrap().name,
            "Renamed Keeper"
        );
    }
}
