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
