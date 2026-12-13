use super::*;

#[tokio::test]
async fn quantity_scheme_and_state_round_trip() {
    use crate::sqlite::repository::AppendQuantityStateParams;
    use spindle_core::models::{QuantityBand, QuantityDenomination, QuantityScheme, QuantityState};

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "qty-roundtrip".into(),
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
    let repo = svc.repository();
    let branch_id = repo.get_active_branch(&proj.project_id).await.unwrap().id;

    // Additivity: a project with no scheme reads back None.
    assert!(
        repo.get_project_quantity_scheme(&proj.project_id, &branch_id, "wealth")
            .await
            .unwrap()
            .is_none()
    );

    let scheme = QuantityScheme {
        measure: "wealth".into(),
        denominations: vec![
            QuantityDenomination {
                name: "gold".into(),
                per_base: 100,
            },
            QuantityDenomination {
                name: "copper".into(),
                per_base: 1,
            },
        ],
        bands: vec![
            QuantityBand {
                name: "destitute".into(),
                lower_bound: Some(0),
            },
            QuantityBand {
                name: "comfortable".into(),
                lower_bound: Some(100),
            },
            QuantityBand {
                name: "wealthy".into(),
                lower_bound: Some(10_000),
            },
        ],
        max_band_jump: Some(1),
    };
    repo.upsert_project_quantity_scheme(&proj.project_id, &branch_id, &scheme)
        .await
        .unwrap();
    let loaded = repo
        .get_project_quantity_scheme(&proj.project_id, &branch_id, "wealth")
        .await
        .unwrap()
        .expect("scheme present after upsert");
    assert_eq!(loaded.scheme, scheme, "scheme round-trips losslessly");

    let pos = |book: i32, chapter: i32, scene_order: i32| -> i64 {
        book as i64 * 1_000_000 + chapter as i64 * 1_000 + scene_order as i64
    };
    let mk = |chapter: i32, band: &str| AppendQuantityStateParams {
        project_id: proj.project_id.clone(),
        branch_id: branch_id.clone(),
        subject_table: "character".into(),
        subject_id: "character:hero".into(),
        measure: "wealth".into(),
        state: QuantityState {
            band: Some(band.into()),
            ..Default::default()
        },
        scene_id: None,
        book_number: 1,
        chapter_number: chapter,
        scene_order: 1,
    };
    repo.append_quantity_state(mk(1, "destitute"))
        .await
        .unwrap();
    repo.append_quantity_state(mk(5, "comfortable"))
        .await
        .unwrap();

    // At ch3 the latest stamp is the ch1 'destitute' reading.
    let at_ch3 = repo
        .latest_quantity_state_at_or_before(
            &proj.project_id,
            &branch_id,
            "character",
            "character:hero",
            "wealth",
            pos(1, 3, 0),
        )
        .await
        .unwrap()
        .expect("state at or before ch3");
    assert_eq!(at_ch3.state.band.as_deref(), Some("destitute"));

    // At ch10 the latest stamp is the ch5 'comfortable' reading.
    let at_ch10 = repo
        .latest_quantity_state_at_or_before(
            &proj.project_id,
            &branch_id,
            "character",
            "character:hero",
            "wealth",
            pos(1, 10, 0),
        )
        .await
        .unwrap()
        .expect("state at or before ch10");
    assert_eq!(at_ch10.state.band.as_deref(), Some("comfortable"));
}

#[tokio::test]
async fn quantity_tools_validate_and_persist() {
    use spindle_core::models::{
        CommitQuantityStateInput, QuantityBand, QuantityScheme, QuantityState,
        SetProjectQuantitySchemeInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "qty-tools".into(),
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

    // An invalid scheme (empty measure) is rejected.
    assert!(
        svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
            project_id: proj.project_id.clone(),
            scheme: QuantityScheme {
                measure: String::new(),
                ..Default::default()
            },
        })
        .await
        .is_err(),
        "empty-measure scheme must be rejected"
    );

    let set = svc
        .set_project_quantity_scheme(SetProjectQuantitySchemeInput {
            project_id: proj.project_id.clone(),
            scheme: QuantityScheme {
                measure: "wealth".into(),
                denominations: Vec::new(),
                bands: vec![
                    QuantityBand {
                        name: "destitute".into(),
                        lower_bound: None,
                    },
                    QuantityBand {
                        name: "wealthy".into(),
                        lower_bound: None,
                    },
                ],
                max_band_jump: Some(1),
            },
        })
        .await
        .unwrap();
    assert_eq!(set.measure, "wealth");

    let commit = |band: &str| CommitQuantityStateInput {
        project_id: proj.project_id.clone(),
        subject_table: "character".into(),
        subject_id: "character:hero".into(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            band: Some(band.into()),
            ..Default::default()
        },
    };

    // A reading whose band is not in the scheme is rejected.
    assert!(
        svc.commit_quantity_state(commit("mythic")).await.is_err(),
        "undeclared band must be rejected against the scheme"
    );

    // A valid reading persists and returns a stamped id.
    let ok = svc
        .commit_quantity_state(commit("destitute"))
        .await
        .unwrap();
    assert!(ok.quantity_state_id.starts_with("quantity_state:"));
}

#[tokio::test]
async fn quantity_drift_flags_unexplained_band_jump() {
    let (_tmp, svc) = fresh_service().await;
    let project_id = project_with_wealth_scheme(&svc, "qty-drift").await;

    svc.commit_quantity_state(wealth_commit(&project_id, 1, "destitute", None))
        .await
        .unwrap();
    // destitute -> wealthy is a 2-tier jump with no reason: warned at commit.
    let jumped = svc
        .commit_quantity_state(wealth_commit(&project_id, 2, "wealthy", None))
        .await
        .unwrap();
    assert!(
        !jumped.warnings.is_empty(),
        "unexplained band jump should warn at commit"
    );

    let out = svc
        .check_consistency(quantity_drift_input(&project_id))
        .await
        .unwrap();
    assert!(
        out.issues.iter().any(|i| i.check_type == "quantity_drift"),
        "check_consistency should flag the unexplained band jump: {:?}",
        out.issues
    );
}

#[tokio::test]
async fn quantity_band_jump_with_reason_is_clean() {
    let (_tmp, svc) = fresh_service().await;
    let project_id = project_with_wealth_scheme(&svc, "qty-reason").await;

    svc.commit_quantity_state(wealth_commit(&project_id, 1, "destitute", None))
        .await
        .unwrap();
    // Same 2-tier jump, but with a change_reason: no warning, no drift.
    let ok = svc
        .commit_quantity_state(wealth_commit(
            &project_id,
            2,
            "wealthy",
            Some("inherited a fortune"),
        ))
        .await
        .unwrap();
    assert!(ok.warnings.is_empty(), "an explained jump must not warn");

    let out = svc
        .check_consistency(quantity_drift_input(&project_id))
        .await
        .unwrap();
    assert!(
        !out.issues.iter().any(|i| i.check_type == "quantity_drift"),
        "an explained jump must not be flagged: {:?}",
        out.issues
    );
}

#[tokio::test]
async fn derive_quantity_scheme_from_overlay_creates_band_scheme() {
    use spindle_core::models::{
        CommitQuantityStateInput, CreateSystemOverlayInput, DeriveQuantitySchemeFromOverlayInput,
        QuantityState,
    };

    let (_tmp, svc) = fresh_service().await;
    let (project, _scene_id, _text) = project_with_scene(&svc, "overlay-scheme").await;
    let overlay = svc
        .create_system_overlay(CreateSystemOverlayInput {
            project_id: project.project_id.clone(),
            system_name: "Cultivation".into(),
            system_type: "cultivation".into(),
            rules: "advance by breakthroughs".into(),
            visibility: "explicit".into(),
            progression_currency: None,
            stats: vec!["qi".into()],
            advancement_tiers: vec!["Mortal".into(), "Foundation".into(), "Core".into()],
        })
        .await
        .unwrap();

    let out = svc
        .derive_quantity_scheme_from_system_overlay(DeriveQuantitySchemeFromOverlayInput {
            project_id: project.project_id.clone(),
            system_overlay_id: overlay.system_overlay_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(out.measure, "Cultivation");
    assert_eq!(out.band_count, 3);

    let commit = |chapter: i32, band: &str| CommitQuantityStateInput {
        project_id: project.project_id.clone(),
        subject_table: "character".into(),
        subject_id: "character:hero".into(),
        measure: "Cultivation".into(),
        book_number: 1,
        chapter_number: chapter,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            band: Some(band.into()),
            ..Default::default()
        },
    };
    svc.commit_quantity_state(commit(1, "Mortal"))
        .await
        .unwrap();
    // Mortal -> Core skips Foundation (a 2-tier jump): warned by the derived scheme.
    let jumped = svc.commit_quantity_state(commit(2, "Core")).await.unwrap();
    assert!(!jumped.warnings.is_empty(), "skipping a tier should warn");
    // A tier the overlay never declared is hard-rejected.
    assert!(
        svc.commit_quantity_state(commit(3, "Immortal"))
            .await
            .is_err()
    );
}

#[tokio::test]
async fn scan_scene_prices_detects_mentions() {
    use spindle_core::models::{ContentRating, SaveSceneDraftInput, ScanScenePricesInput};

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "scan-prices".into(),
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
            full_text: "The merchant wanted 5 silver for bread and 2 gold for the blade.".into(),
            summary: "market".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();

    // No scheme declared: the default coinage vocabulary still finds prices.
    let out = svc
        .scan_scene_prices(ScanScenePricesInput {
            project_id: proj.project_id.clone(),
            scene_id: scene.scene_id.clone(),
        })
        .await
        .unwrap();
    assert_eq!(out.mentions.len(), 2, "mentions: {:?}", out.mentions);
    assert!(
        out.mentions
            .iter()
            .any(|m| m.amount == 5.0 && m.unit == "silver")
    );
    assert!(
        out.mentions
            .iter()
            .any(|m| m.amount == 2.0 && m.unit == "gold")
    );
}

#[tokio::test]
async fn currency_consistency_flags_denomination_mismatch() {
    use crate::sqlite::repository::CreateCanonicalFactParams;
    use spindle_core::models::{
        QuantityDenomination, QuantityScheme, SetProjectQuantitySchemeInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let (project, scene_id, _text) = project_with_scene(&svc, "currency-consistency").await;

    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: project.project_id.clone(),
        scheme: QuantityScheme {
            measure: "wealth".into(),
            denominations: vec![
                QuantityDenomination {
                    name: "silver".into(),
                    per_base: 10,
                },
                QuantityDenomination {
                    name: "copper".into(),
                    per_base: 1,
                },
            ],
            bands: Vec::new(),
            max_band_jump: None,
        },
    })
    .await
    .unwrap();

    let branch = svc
        .repository()
        .get_active_branch(&project.project_id)
        .await
        .unwrap();
    // bread = 5 silver (50 base) AND bread = 100 copper (100 base): a contradiction.
    for (number, unit) in [(5.0_f64, "silver"), (100.0_f64, "copper")] {
        svc.repository()
            .create_canonical_fact(CreateCanonicalFactParams {
                project_id: project.project_id.clone(),
                branch_id: branch.id.clone(),
                scene_id: Some(scene_id.clone()),
                book_number: 1,
                chapter_number: 1,
                subject_table: "economy".into(),
                subject_id: Some("economy:river".into()),
                predicate: "bread_price".into(),
                value_kind: "number".into(),
                value_text: None,
                value_number: Some(number),
                unit: Some(unit.into()),
                value_json: None,
                aliases: Vec::new(),
                scope: "evolving".into(),
                valid_from: None,
                valid_until: None,
                legacy_untyped: false,
                secret: false,
                concealment_note: None,
            })
            .await
            .unwrap();
    }

    let out = svc
        .check_consistency(spindle_core::models::CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: project.project_id.clone(),
            scope: spindle_core::models::ConsistencyScopeInput::full(),
            checks: vec!["currency_consistency".into()],
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(
        out.issues
            .iter()
            .any(|i| i.check_type == "currency_consistency"),
        "mismatched denominations must be flagged: {:?}",
        out.issues
    );
}

#[tokio::test]
async fn affordability_flags_unaffordable_named_price() {
    use spindle_core::models::{
        CommitQuantityStateInput, ContentRating, QuantityDenomination, QuantityScheme,
        QuantityState, SaveSceneDraftInput, SetProjectQuantitySchemeInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "affordability".into(),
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
    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: proj.project_id.clone(),
        scheme: QuantityScheme {
            measure: "wealth".into(),
            denominations: vec![
                QuantityDenomination {
                    name: "silver".into(),
                    per_base: 10,
                },
                QuantityDenomination {
                    name: "copper".into(),
                    per_base: 1,
                },
            ],
            bands: Vec::new(),
            max_band_jump: None,
        },
    })
    .await
    .unwrap();
    let mara = seed_character(&svc, &proj.project_id, "Mara").await;

    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "Mara bought the 100 silver blade she could not begin to afford.".into(),
        summary: "market".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();

    // Mara holds 5 silver (= 50 base); the blade is 100 silver (= 1000 base).
    svc.commit_quantity_state(CommitQuantityStateInput {
        project_id: proj.project_id.clone(),
        subject_table: "character".into(),
        subject_id: mara.clone(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            amount: Some(5.0),
            unit: Some("silver".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let out = svc
        .check_consistency(spindle_core::models::CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: proj.project_id.clone(),
            scope: spindle_core::models::ConsistencyScopeInput::full(),
            checks: vec!["affordability".into()],
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(
        out.issues.iter().any(|i| i.check_type == "affordability"),
        "an unaffordable named price should raise an advisory: {:?}",
        out.issues
    );
}

#[tokio::test]
async fn affordability_resolves_spelled_price_and_pronoun_but_keeps_ambiguity_info() {
    use spindle_core::models::{
        CommitQuantityStateInput, ContentRating, QuantityDenomination, QuantityScheme,
        QuantityState, SaveSceneDraftInput, SetProjectQuantitySchemeInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "affordability-resolution".into(),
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
    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: proj.project_id.clone(),
        scheme: QuantityScheme {
            measure: "wealth".into(),
            denominations: vec![QuantityDenomination {
                name: "silver".into(),
                per_base: 10,
            }],
            bands: Vec::new(),
            max_band_jump: None,
        },
    })
    .await
    .unwrap();
    let mara = seed_character(&svc, &proj.project_id, "Mara Voss").await;
    let _soren = seed_character(&svc, &proj.project_id, "Soren Pike").await;

    for (scene_order, full_text) in [
        (
            1,
            "Soren Pike left.\n\nMara Voss checked the stall. She paid twelve silver for the blade.",
        ),
        (
            2,
            "Mara Voss and Soren Pike paid twelve silver for the chart.",
        ),
    ] {
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order,
            full_text: full_text.into(),
            summary: "market".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();
    }

    svc.commit_quantity_state(CommitQuantityStateInput {
        project_id: proj.project_id.clone(),
        subject_table: "character".into(),
        subject_id: mara.clone(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            amount: Some(1.0),
            unit: Some("silver".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let out = svc
        .check_consistency(spindle_core::models::CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: proj.project_id.clone(),
            scope: spindle_core::models::ConsistencyScopeInput::full(),
            checks: vec!["affordability".into()],
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    let affordability: Vec<_> = out
        .issues
        .iter()
        .filter(|issue| issue.check_type == "affordability")
        .collect();
    assert!(
        affordability
            .iter()
            .any(|issue| issue.severity == "warning"
                && issue.entity_ids.iter().any(|id| id == &mara)),
        "resolved pronoun spend should warn: {affordability:?}"
    );
    assert!(
        affordability.iter().any(|issue| issue.severity == "info"),
        "two named spenders must stay advisory: {affordability:?}"
    );
}

#[tokio::test]
async fn affordability_first_person_protagonist_warns() {
    use spindle_core::models::{
        CommitQuantityStateInput, ContentRating, QuantityDenomination, QuantityScheme,
        QuantityState, SaveSceneDraftInput, SetProjectQuantitySchemeInput, UpdateCharacterInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "affordability-pov".into(),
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
    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: proj.project_id.clone(),
        scheme: QuantityScheme {
            measure: "wealth".into(),
            denominations: vec![QuantityDenomination {
                name: "silver".into(),
                per_base: 10,
            }],
            bands: Vec::new(),
            max_band_jump: None,
        },
    })
    .await
    .unwrap();
    let tamsin = seed_character(&svc, &proj.project_id, "Tamsin Okoro").await;
    let _mara = seed_character(&svc, &proj.project_id, "Mara Voss").await;
    svc.update_character(UpdateCharacterInput {
        character_id: tamsin.clone(),
        name: None,
        summary: None,
        role: Some("protagonist".into()),
        realm: None,
        appearance: None,
        aliases: None,
        allow_rename: None,
    })
    .await
    .unwrap();
    svc.save_scene_draft(SaveSceneDraftInput {
        project_id: proj.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        chapter_id: None,
        scene_order: 1,
        full_text: "I paid Mara twelve silver ✦ Élodie’s note was short.".into(),
        summary: "market".into(),
        content_rating: ContentRating::General,
        tone: None,
        generation_id: None,
        source_path: None,
        ..Default::default()
    })
    .await
    .unwrap();
    svc.commit_quantity_state(CommitQuantityStateInput {
        project_id: proj.project_id.clone(),
        subject_table: "character".into(),
        subject_id: tamsin.clone(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            amount: Some(1.0),
            unit: Some("silver".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let out = svc
        .check_consistency(spindle_core::models::CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: proj.project_id.clone(),
            scope: spindle_core::models::ConsistencyScopeInput::full(),
            checks: vec!["affordability".into()],
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(
        out.issues
            .iter()
            .any(|issue| issue.check_type == "affordability"
                && issue.severity == "warning"
                && issue.entity_ids.iter().any(|id| id == &tamsin)),
        "first-person protagonist spend should warn: {:?}",
        out.issues
    );
}

#[tokio::test]
async fn affordability_ignores_balances_negated_purchases_and_recipients() {
    use spindle_core::models::{
        CommitQuantityStateInput, ContentRating, QuantityDenomination, QuantityScheme,
        QuantityState, SaveSceneDraftInput, SetProjectQuantitySchemeInput,
    };

    let (_tmp, svc) = fresh_service().await;
    let proj = svc
        .create_project(CreateProjectInput {
            name: "affordability-negatives".into(),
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
    svc.set_project_quantity_scheme(SetProjectQuantitySchemeInput {
        project_id: proj.project_id.clone(),
        scheme: QuantityScheme {
            measure: "wealth".into(),
            denominations: vec![QuantityDenomination {
                name: "silver".into(),
                per_base: 1,
            }],
            bands: Vec::new(),
            max_band_jump: None,
        },
    })
    .await
    .unwrap();
    let mara = seed_character(&svc, &proj.project_id, "Mara Voss").await;

    for (scene_order, full_text) in [
        (
            1,
            "Mara Voss paid twelve silver for the blade and had ten silver left.",
        ),
        (2, "Mara Voss did not buy the thirty silver coat."),
        (3, "The merchant paid Mara Voss twelve silver."),
        (4, "Mara Voss was paid twelve silver by the merchant."),
    ] {
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: proj.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            chapter_id: None,
            scene_order,
            full_text: full_text.into(),
            summary: "market".into(),
            content_rating: ContentRating::General,
            tone: None,
            generation_id: None,
            source_path: None,
            ..Default::default()
        })
        .await
        .unwrap();
    }
    svc.commit_quantity_state(CommitQuantityStateInput {
        project_id: proj.project_id.clone(),
        subject_table: "character".into(),
        subject_id: mara.clone(),
        measure: "wealth".into(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 1,
        scene_id: None,
        state: QuantityState {
            amount: Some(15.0),
            unit: Some("silver".into()),
            ..Default::default()
        },
    })
    .await
    .unwrap();

    let out = svc
        .check_consistency(spindle_core::models::CheckConsistencyInput {
            deep_scan_offset: None,
            project_id: proj.project_id.clone(),
            scope: spindle_core::models::ConsistencyScopeInput::full(),
            checks: vec!["affordability".into()],
            severity_filter: Vec::new(),
            deep_check: Some(false),
            semantic_mode: None,
            semantic_host_reports: Vec::new(),
            subjects: Vec::new(),
            format: None,
            budget_tokens: None,
        })
        .await
        .unwrap();
    assert!(
        !out.issues
            .iter()
            .any(|issue| issue.check_type == "affordability" && issue.severity == "warning"),
        "balance, negation, and receipt must not warn: {:?}",
        out.issues
    );
}

struct NativePaymentCase {
    temp: TempDir,
    service: SqliteSpindleService,
    project_id: String,
    payer: String,
    opening_stamp: String,
    target_scene: String,
}

async fn native_payment_case(
    prose: &str,
    opening_balance: f64,
    replenishment_chapter: i32,
) -> NativePaymentCase {
    use spindle_core::models::{
        CommitQuantityStateInput, CreateChapterInput, QuantityState, SaveSceneDraftInput,
    };

    let (temp, service) = fresh_service_local().await;
    let (project, opening_scene, _) = project_with_scene(&service, "Lockbox").await;
    let project_id = project.project_id;
    let payer = seed_character(&service, &project_id, "Mira").await;
    let save_scene = |chapter, text: &str| {
        let request = SaveSceneDraftInput {
            project_id: project_id.clone(),
            book_number: 1,
            chapter_number: chapter,
            scene_order: 1,
            full_text: text.into(),
            summary: "Lockbox entry".into(),
            ..Default::default()
        };
        service.save_scene_draft(request)
    };
    for chapter in [3, replenishment_chapter] {
        service
            .create_chapter(CreateChapterInput {
                project_id: project_id.clone(),
                book_number: Some(1),
                book_id: None,
                chapter_number: Some(chapter),
                title: None,
            })
            .await
            .unwrap();
    }
    let target_scene = save_scene(3, prose).await.unwrap().scene_id;
    let replenishment_scene = save_scene(replenishment_chapter, "The lockbox was refilled.")
        .await
        .unwrap()
        .scene_id;
    let commit = |chapter, scene_id, amount| {
        service.commit_quantity_state(CommitQuantityStateInput {
            project_id: project_id.clone(),
            subject_table: "character".into(),
            subject_id: payer.clone(),
            measure: "lockbox".into(),
            book_number: 1,
            chapter_number: chapter,
            scene_order: 1,
            scene_id: Some(scene_id),
            state: QuantityState {
                amount: Some(amount),
                unit: Some("chit".into()),
                ..Default::default()
            },
        })
    };
    let opening_stamp = commit(1, opening_scene, opening_balance)
        .await
        .unwrap()
        .quantity_state_id;
    commit(replenishment_chapter, replenishment_scene, 12.0)
        .await
        .unwrap();
    NativePaymentCase {
        temp,
        service,
        project_id,
        payer,
        opening_stamp,
        target_scene,
    }
}

async fn check_native_payment(
    service: &SqliteSpindleService,
    project_id: &str,
) -> Vec<spindle_core::models::ConsistencyIssue> {
    let mut input = quantity_drift_input(project_id);
    input.scope = spindle_core::models::ConsistencyScopeInput::chapter_range(1, 3, 1, 3);
    service.check_consistency(input).await.unwrap().issues
}

#[tokio::test]
async fn native_unit_overspend_after_introductory_context_uses_opening_stamp() {
    assert_native_payment_spans(&[
        ("Mira paid five chits for a wick.", "Mira paid five chits"),
        (
            "The café opened. Mira paid five chits for a wick.",
            "Mira paid five chits",
        ),
        (
            "The café opened.\nAt the brûlé stall, Mira paid five chits for a wick.",
            "Mira paid five chits",
        ),
        (
            "After the last bell, Mira pays 5 CHITS for the lantern.",
            "Mira pays 5 CHITS",
        ),
        (
            "As the winch slowed, Mira paid the clerk five chit for a lantern.",
            "Mira paid the clerk five chit",
        ),
        (
            "When the bell rang, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While the rain fell, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "In the morning, Mira paid the clerk five chit for a lantern.",
            "Mira paid the clerk five chit",
        ),
        (
            "The café opened. Near Sol's jetée, Mira paid Sol five chits for a wick.",
            "Mira paid Sol five chits",
        ),
        (
            "At the stall, Mira paid five chits for a wick, and Sol counted the stock.",
            "Mira paid five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_accepts_a_temporal_state_or_a_modified_subject() {
    assert_native_payment_spans(&[
        (
            "When the gate was open, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While the ferry was at the dock, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "As the ferry from town arrived, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "As the notes fell from the shelf, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "After she rehearsed the scene, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_an_unambiguous_destination_in_the_purchase() {
    assert_native_payment_spans(&[
        (
            "Mira bought a ride to town for five chits for the trip.",
            "Mira bought a ride to town for five chits",
        ),
        (
            "Mira bought a ride to the village for five chits for the trip.",
            "Mira bought a ride to the village for five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_accepts_an_explicit_weekday_setting() {
    assert_native_payment_spans(&[(
        "The café opened. On Tuesday, Mira paid the clerk five chits for a wick.",
        "Mira paid the clerk five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_coordinated_objects_with_nominal_modifiers() {
    assert_native_payment_spans(&[
        (
            "Mira bought flour and dried beans for five chits for the trip.",
            "Mira bought flour and dried beans for five chits",
        ),
        (
            "Mira paid Sol and the ferry clerk five chits for the trip.",
            "Mira paid Sol and the ferry clerk five chits",
        ),
        (
            "Mira paid Sol and his younger sister five chits for the trip.",
            "Mira paid Sol and his younger sister five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_a_complete_parenthetical_recipient_annotation() {
    assert_native_payment_spans(&[(
        "Mira paid the clerk (an old friend) five chits for a wick.",
        "Mira paid the clerk (an old friend) five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_coordinated_purchase_objects_and_recipients() {
    assert_native_payment_spans(&[
        (
            "Mira purchased bread and butter for five chits for the trip.",
            "Mira purchased bread and butter for five chits",
        ),
        (
            "Mira bought a coat and a scarf for five chits for the trip.",
            "Mira bought a coat and a scarf for five chits",
        ),
        (
            "Mira paid the tailor and his clerk five chits for the trip.",
            "Mira paid the tailor and his clerk five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_accounts_for_a_payment_before_departure() {
    assert_native_payment_spans(&[
        (
            "Mira paid the clerk five chits before leaving.",
            "Mira paid the clerk five chits",
        ),
        (
            "Mira purchased bread and butter for five chits before leaving.",
            "Mira purchased bread and butter for five chits",
        ),
        (
            "Mira paid the clerk five chits for the wick before leaving.",
            "Mira paid the clerk five chits",
        ),
        (
            "Mira paid Sol five chits to count the cargo before leaving.",
            "Mira paid Sol five chits",
        ),
        (
            "Mira paid to the clerk five chits before leaving.",
            "Mira paid to the clerk five chits",
        ),
    ])
    .await;
}

async fn assert_native_payment_spans(examples: &[(&str, &str)]) {
    use spindle_core::semantic_continuity::scene_sha256;

    for &(prose, quote) in examples {
        let case = native_payment_case(prose, 2.0, 4).await;
        if prose.contains("Sol") {
            seed_character(&case.service, &case.project_id, "Sol").await;
        }
        let reopened = service_over_same_db(
            &case.temp.path().join("svc.db"),
            &case.temp.path().join("data"),
        )
        .await;
        for (mode, service) in [("fresh", &case.service), ("reopened", &reopened)] {
            let issues = check_native_payment(service, &case.project_id).await;
            assert_eq!(
                issues.len(),
                1,
                "{mode}: expected one localized overspend for {prose:?}, got {issues:?}"
            );
            let issue = &issues[0];
            assert_eq!(issue.check_type, "quantity_drift");
            assert_eq!(issue.severity, "warning");
            assert_eq!(
                issue.entity_ids,
                [
                    case.target_scene.as_str(),
                    case.payer.as_str(),
                    case.opening_stamp.as_str()
                ]
            );
            let evidence = issue.evidence.as_ref().expect("localized payment");
            let quote_start = prose.find(quote).unwrap();
            assert_eq!(evidence.scene_id, case.target_scene);
            assert_eq!(evidence.scene_sha256, scene_sha256(prose));
            assert_eq!(evidence.exact_quote, quote);
            assert_eq!(evidence.start_byte, quote_start);
            assert_eq!(evidence.end_byte, quote_start + quote.len());
            assert_eq!(
                &prose[evidence.start_byte..evidence.end_byte],
                evidence.exact_quote
            );
        }
    }
}

#[tokio::test]
async fn native_unit_overspend_after_introductory_context_respects_prior_funds() {
    let prose = "At the brûlé stall, Mira paid five chits for a wick.";
    for (opening, replenishment_chapter) in [(2.0, 2), (5.0, 4)] {
        let case = native_payment_case(prose, opening, replenishment_chapter).await;
        let reopened = service_over_same_db(
            &case.temp.path().join("svc.db"),
            &case.temp.path().join("data"),
        )
        .await;
        for service in [&case.service, &reopened] {
            let issues = check_native_payment(service, &case.project_id).await;
            assert!(
                issues.is_empty(),
                "unexpected overspend with opening balance {opening} and chapter {replenishment_chapter} replenishment: {issues:?}"
            );
        }
    }
}

#[tokio::test]
async fn native_unit_overspend_after_introductory_context_requires_direct_affirmative_payer() {
    for prose in [
        "At the stall, Sol paid Mira five chits for a wick.",
        "At the stall with Mira, the clerk paid five chits for a wick.",
        "At the stall, Mira and Sol paid five chits for a wick.",
        "If the stall was open, Mira paid five chits for a wick.",
        "At the stall, if the wick was dry, Mira paid five chits for it.",
        "At the stall, Mira paid five chits for a wick, but only if it caught.",
        "At the stall, Mira never paid five chits for a wick.",
        "At the stall, did Mira pay five chits for a wick?",
        "At the stall, “Mira paid five chits for the wick,” the clerk said.",
        "According to the clerk, Mira paid five chits for a wick.",
        "As the clerk claimed, Mira paid five chits for a wick.",
        "In the clerk's story, Mira paid five chits for a wick.",
        "The ledger was wrong, Mira paid five chits for a wick.",
        "The lockbox received ten chits. At the stall, Mira paid five chits for a wick.",
        "Mira paid the clerk, leaving only five chits.",
        "Mira paid the clerk with five chits left.",
        "Mira paid the clerk five chits for a wick, leaving only loose change.",
        "Mira paid the clerk five chits with only loose change left before leaving.",
    ] {
        let case = native_payment_case(prose, 2.0, 4).await;
        if prose.contains("Sol") {
            seed_character(&case.service, &case.project_id, "Sol").await;
        }
        let issues = check_native_payment(&case.service, &case.project_id).await;
        assert!(
            issues.is_empty(),
            "unexpected overspend for {prose:?}: {issues:?}"
        );
    }
}

#[tokio::test]
async fn native_unit_overspend_after_introductory_context_respects_qualifying_frames() {
    let mut unexpected = Vec::new();
    for prose in [
        "In case the stall opened, Mira paid five chits for a wick.",
        "In the event that the stall opened, Mira paid five chits for a wick.",
        "As long as the wick was dry, Mira paid five chits for it.",
        "In a written statement by the clerk, Mira paid five chits for a wick.",
        "In her mind, Mira paid the clerk five chits for a wick.",
        "In a hypothetical example, Mira paid the clerk five chits for a wick.",
        "In the ledger next to the till, Mira paid the clerk five chits for a wick.",
        "As the clerk recalled, Mira paid the clerk five chits for a wick.",
        "After hearing a rumor, Mira paid the clerk five chits for a wick.",
        "As a hypothetical example, Mira paid the clerk five chits for a wick.",
        "As written on the ledger, Mira paid the clerk five chits for a wick.",
        "When in doubt, Mira paid the clerk five chits for a wick.",
        "On paper, Mira paid the clerk five chits for a wick.",
        "Mira paid the clerk (or so Sol claimed) five chits for a wick.",
        "Mira paid the clerk (in her mind) five chits for a wick.",
        "Mira paid the clerk (a hypothetical transaction) five chits for a wick.",
        "As the ledger showed, Mira paid the clerk five chits for a wick.",
    ] {
        let case = native_payment_case(prose, 2.0, 4).await;
        let issues = check_native_payment(&case.service, &case.project_id).await;
        if !issues.is_empty() {
            unexpected.push((prose, issues));
        }
    }
    assert!(
        unexpected.is_empty(),
        "a qualifying frame leaves the payment unresolved: {unexpected:?}"
    );
}

#[tokio::test]
async fn native_unit_overspend_after_introductory_context_respects_account_boundaries() {
    use spindle_core::models::{
        CommitQuantityStateInput, QuantityDenomination, QuantityScheme, QuantityState,
        SetProjectQuantitySchemeInput,
    };

    let prose = "At the stall, Mira paid five chits for a wick.";
    let ambiguous = native_payment_case(prose, 2.0, 4).await;
    ambiguous
        .service
        .commit_quantity_state(CommitQuantityStateInput {
            project_id: ambiguous.project_id.clone(),
            subject_table: "character".into(),
            subject_id: ambiguous.payer,
            measure: "travel purse".into(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 1,
            scene_id: None,
            state: QuantityState {
                amount: Some(1.0),
                unit: Some("chit".into()),
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let issues = check_native_payment(&ambiguous.service, &ambiguous.project_id).await;
    assert!(
        issues.is_empty(),
        "multiple native-unit accounts leave the payer's source unresolved: {issues:?}"
    );

    let denominated = native_payment_case(prose, 2.0, 4).await;
    denominated
        .service
        .set_project_quantity_scheme(SetProjectQuantitySchemeInput {
            project_id: denominated.project_id.clone(),
            scheme: QuantityScheme {
                measure: "lockbox".into(),
                denominations: vec![QuantityDenomination {
                    name: "chit".into(),
                    per_base: 1,
                }],
                ..Default::default()
            },
        })
        .await
        .unwrap();
    let issues = check_native_payment(&denominated.service, &denominated.project_id).await;
    assert!(
        issues.is_empty(),
        "a denominated account falls outside the native-unit check: {issues:?}"
    );
}

#[tokio::test]
async fn native_unit_overspend_requires_amount_in_the_payment_clause() {
    let mut unexpected = Vec::new();
    for prose in [
        "At the stall, Mira paid the clerk, and Sol counted five chits.",
        "At the stall, Mira paid the clerk and Sol counted five chits.",
        "Mira paid the clerk, and Sol counted five chits.",
        "At the stall, Mira paid the clerk — then Sol counted five chits.",
        "At the stall, Mira paid the clerk who counted five chits.",
        "At the stall, Mira bought a coat and ran for five chits.",
        "Mira paid Sol and his sister would count five chits from the basket.",
        "Mira paid Sol and his sister counted five chits from the basket.",
        "Mira paid Sol for counting five chits from the basket.",
        "At the stall, Mira paid Sol to count five chits from the basket.",
        "Mira paid Sol to count five chits before leaving.",
        "Mira bought a box to hold five chits before leaving.",
        "Mira paid Sol so that he would count five chits from the basket.",
        "Mira paid the clerk (who carried five chits).",
    ] {
        let case = native_payment_case(prose, 2.0, 4).await;
        seed_character(&case.service, &case.project_id, "Sol").await;
        let reopened = service_over_same_db(
            &case.temp.path().join("svc.db"),
            &case.temp.path().join("data"),
        )
        .await;
        for (mode, service) in [("fresh", &case.service), ("reopened", &reopened)] {
            let issues = check_native_payment(service, &case.project_id).await;
            if !issues.is_empty() {
                unexpected.push((prose, mode, issues));
            }
        }
    }
    assert!(
        unexpected.is_empty(),
        "a later clause's quantity cannot supply the price of a payment: {unexpected:?}"
    );
}

#[tokio::test]
async fn native_unit_overspend_ignores_documentary_predicates_with_time_adjuncts() {
    assert_no_native_payment(&[
        "As the ledger showed yesterday, Mira paid the clerk five chits for a wick.",
        "As the ledger indicated, Mira paid the clerk five chits for a wick.",
        "As the ledger showed on the last page, Mira paid the clerk five chits for a wick.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_ignores_an_amount_owned_by_a_modified_purpose() {
    assert_no_native_payment(&[
        "Mira paid Sol for carefully counting five chits from the basket.",
        "Mira paid Sol for exchanging a token for five chits at the market.",
        "Mira paid Sol for counting out five chits from the basket.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "Mira paid Sol five chits for counting the cargo.",
        "Mira paid Sol five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_ignores_a_coordinated_modal_clause() {
    assert_no_native_payment(&[
        "Mira paid Sol and his sister’ll count five chits from the basket.",
        "Mira paid Sol and his sister'll count five chits from the basket.",
        "Mira paid Sol and his sister WILL count five chits from the basket.",
        "Mira paid Sol and his sister would count five chits from the basket.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "Mira paid Sol and his younger sister five chits for the trip.",
        "Mira paid Sol and his younger sister five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_ignores_a_nonactual_transaction_apposition() {
    assert_no_native_payment(&[
        "Mira paid the clerk (a pretend payment) five chits for a wick.",
        "Mira paid the clerk (a make-believe transaction) five chits for a wick.",
        "Mira paid the clerk (a mock transaction) five chits for a wick.",
        "Mira paid the clerk (an alleged payment) five chits for a wick.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "Mira paid the clerk (a family friend) five chits for a wick.",
        "Mira paid the clerk (a family friend) five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_nouns_that_spell_like_modals() {
    assert_native_payment_spans(&[
        (
            "Mira bought a can of paint for five chits for her boat.",
            "Mira bought a can of paint for five chits",
        ),
        (
            "As the can fell from the shelf, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "Mira paid May five chits for the trip.",
            "Mira paid May five chits",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "When the ferry will arrive, Mira paid the clerk five chits for a wick.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_product_and_recipient_descriptions() {
    assert_native_payment_spans(&[
        (
            "Mira bought a novel (a fictional account) for five chits at the market.",
            "Mira bought a novel (a fictional account) for five chits",
        ),
        (
            "Mira bought a portrait (an imaginary landscape) for five chits at the market.",
            "Mira bought a portrait (an imaginary landscape) for five chits",
        ),
        (
            "Mira paid the clerk (an alleged smuggler) five chits for a wick.",
            "Mira paid the clerk (an alleged smuggler) five chits",
        ),
        (
            "At the alleged smuggler's stall, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "As the alleged thief opened the door, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_a_price_after_a_service_description() {
    assert_native_payment_spans(&[
        (
            "Mira paid for painting lessons exactly five chits in cash.",
            "Mira paid for painting lessons exactly five chits",
        ),
        (
            "Mira paid for painting lessons a flat five chits in cash.",
            "Mira paid for painting lessons a flat five chits",
        ),
        (
            "Mira paid for docking exactly five chits in cash.",
            "Mira paid for docking exactly five chits",
        ),
        (
            "Mira paid for swimming lessons five chits in cash.",
            "Mira paid for swimming lessons five chits",
        ),
        (
            "Mira paid for shipping five chits in cash.",
            "Mira paid for shipping five chits",
        ),
        (
            "Mira paid for parking five chits in cash.",
            "Mira paid for parking five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_ignores_reports_with_a_modified_document_subject() {
    assert_no_native_payment(&[
        "As the notes demonstrated, Mira paid the clerk five chits for a wick.",
        "As the notes read, Mira paid the clerk five chits for a wick.",
        "As the entry in the ledger indicated, Mira paid the clerk five chits for a wick.",
        "As the figures on the board demonstrated, Mira paid the clerk five chits for a wick.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "As the porter at the dock counted the crates, Mira paid the clerk five chits for a wick.",
        "Mira paid the clerk five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_temporal_states_with_adjuncts() {
    assert_native_payment_spans(&[
        (
            "When the gate was locked for the night, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While the shop was closed for repairs, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While the gate was being opened, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_temporal_appearance_of_physical_subjects() {
    assert_native_payment_spans(&[
        (
            "As the boats showed on the horizon, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "As the cliffs showed in the distance, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "As the tide turned, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
    ])
    .await;
}

async fn assert_no_native_payment(proses: &[&str]) {
    let mut unexpected = Vec::new();
    for &prose in proses {
        let case = native_payment_case(prose, 2.0, 4).await;
        if prose.contains("Sol") {
            seed_character(&case.service, &case.project_id, "Sol").await;
        }
        let reopened = service_over_same_db(
            &case.temp.path().join("svc.db"),
            &case.temp.path().join("data"),
        )
        .await;
        for (mode, service) in [("fresh", &case.service), ("reopened", &reopened)] {
            let issues = check_native_payment(service, &case.project_id).await;
            if !issues.is_empty() {
                unexpected.push((prose, mode, issues));
            }
        }
    }
    assert!(
        unexpected.is_empty(),
        "the prose does not establish a payment: {unexpected:?}"
    );
}

#[tokio::test]
async fn native_unit_overspend_rejects_questions_ending_at_the_amount() {
    assert_no_native_payment(&[
        "Mira paid Sol five chits?",
        "Mira paid Sol five chits? It could not be.",
        "At the brûlé stall, Mira paid Sol five chits?",
        "At the stall, Mira paid Sol five chits for the fare?",
        "Mira paid Sol five chits, if the log was accurate.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_stops_at_the_amounts_sentence_boundary() {
    assert_native_payment_spans(&[
        (
            "Mira paid Sol five chits. “Hello,” Sol said.",
            "Mira paid Sol five chits.",
        ),
        (
            "At the brûlé stall, Mira paid Sol five chits. Was that enough?",
            "Mira paid Sol five chits.",
        ),
        (
            "Mira paid Sol five chits. If the boat was ready, she could go.",
            "Mira paid Sol five chits.",
        ),
        (
            "Mira paid Sol five chits for a wick. Was that enough?",
            "Mira paid Sol five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_respects_nested_context_qualifiers() {
    assert_no_native_payment(&[
        "At the quay in a dream, Mira paid the clerk five chits for a wick.",
        "When the clerk claimed yesterday, Mira paid the clerk five chits for a wick.",
        "As the chart confirmed earlier, Mira paid the clerk five chits for a wick.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "At the report desk, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While the clerk read the rules, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_distinguishes_the_service_price_from_its_object() {
    assert_no_native_payment(&[
        "Mira paid for carrying five chits in cash from the till.",
        "Mira paid for counting exactly five chits in cash.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "Mira paid Sol for parking the carriage exactly five chits in cash.",
        "Mira paid Sol for parking the carriage exactly five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_requires_amount_and_unit_in_the_same_sentence() {
    assert_no_native_payment(&[
        "At the pier, Mira paid five. Chits were scarce.",
        "Mira paid five? Chits were scarce.",
        "Mira paid twenty! Five chits could buy a meal.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "At the pier, Mira paid 5.5 chits. “Hello,” Sol said.",
            "Mira paid 5.5 chits.",
        ),
        (
            "Mira paid twenty five chits for the fare.",
            "Mira paid twenty five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_ignores_as_frames_that_supply_a_report() {
    assert_no_native_payment(&[
        "As Sol remembered it, Mira paid the clerk five chits for a wick.",
        "As Sol reported it, Mira paid the clerk five chits for a wick.",
        "As Sol recalled it from memory, Mira paid the clerk five chits for a wick.",
        "As Sol told it, Mira paid the clerk five chits for a wick.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "While Sol remembered the tune, Mira paid the clerk five chits for a wick.",
        "Mira paid the clerk five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_ordinary_temporal_reading_activity() {
    assert_native_payment_spans(&[
        (
            "While Sol read, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While Sol read silently, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While Sol read from the rulebook, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While Sol read the rules, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_respects_the_scope_of_dream_settings() {
    assert_no_native_payment(&[
        "As the gate opened in her dream, Mira paid the clerk five chits for a wick.",
        "While the pier was empty in her dream, Mira paid the clerk five chits for a wick.",
        "At the pier in her dream that night, Mira paid the clerk five chits for a wick.",
        "At the pier in her dreams, Mira paid the clerk five chits for a wick.",
        "As the gate opened in her dream yesterday, Mira paid the clerk five chits for a wick.",
        "While the gate in her dream opened, Mira paid the clerk five chits for a wick.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "As the gate opened at dawn, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "While the pier was empty at dawn, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "At the pier in the village that night, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "As the gate opened for the dream exhibit, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
        (
            "As the gate in her dream exhibit opened, Mira paid the clerk five chits for a wick.",
            "Mira paid the clerk five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_uses_the_apposition_head_before_its_adjunct() {
    assert_no_native_payment(&[
        "Mira paid the clerk (a hypothetical payment in the example) five chits for a wick.",
        "Mira paid the clerk (a hypothetical payment for practice) five chits for a wick.",
        "Mira paid the clerk (a disputed hypothetical exchange on the stage) five chits.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "Mira paid the clerk (a regular at the tavern) five chits for a wick.",
            "Mira paid the clerk (a regular at the tavern) five chits",
        ),
        (
            "Mira paid the clerk (a performer in a hypothetical play) five chits for a wick.",
            "Mira paid the clerk (a performer in a hypothetical play) five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_a_competing_actions_quantified_object() {
    assert_no_native_payment(&[
        "Mira paid Sol for counting the last five chits from the basket.",
        "Mira paid Sol for counting the first five chits from the basket.",
        "Mira paid Sol for counting her last five chits.",
        "Mira paid Sol for counting the final five chits from the basket.",
        "Mira paid for shipping all five chits to the far pier.",
        "Mira paid for shipping exactly five chits from the display case to the museum.",
        "Mira paid for shipping precisely five chits to the museum in a sealed parcel.",
        "Mira paid for shipping the last five chits in cash from the till.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "Mira paid Sol for counting the cargo exactly five chits in cash.",
            "Mira paid Sol for counting the cargo exactly five chits",
        ),
        (
            "Mira paid for shipping exactly five chits in cash.",
            "Mira paid for shipping exactly five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_an_explicitly_linked_service_price() {
    assert_native_payment_spans(&[
        (
            "Mira paid for printing the posters for five chits in cash.",
            "Mira paid for printing the posters for five chits",
        ),
        (
            "Mira paid the clerk for mending her boot for five chits in cash.",
            "Mira paid the clerk for mending her boot for five chits",
        ),
        (
            "Mira paid for parking for five chits in cash.",
            "Mira paid for parking for five chits",
        ),
        (
            "Mira paid for printing the posters for five chits.",
            "Mira paid for printing the posters for five chits.",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol for exchanging a token for five chits in cash.",
        "Mira paid for selling a token for five chits in cash.",
        "Mira paid Sol for looking for five chits in cash.",
        "Mira paid Sol for exchanging a token for five chits at the market.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_ignores_payments_inside_double_quoted_dialogue() {
    assert_no_native_payment(&[
        "“The ferry has departed. Mira paid Sol five chits.”",
        "\"The ferry has departed. Mira paid Sol five chits.\"",
        "“The ferry has departed. Mira paid Sol five chits!” The crowd gasped.",
        "\"The ferry has departed! Mira paid Sol five chits\" was his claim.",
        "“Mira paid Sol five chits.”",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_narration_after_closed_double_quoted_dialogue() {
    assert_native_payment_spans(&[
        (
            "“The ferry has departed.” Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "\"The ferry has departed.\" Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "“The ferry has departed,” Sol said. Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "“The ferry has departed.” At the café, Mira paid Sol five chits. “Hello,” Sol said.",
            "Mira paid Sol five chits.",
        ),
        (
            r#"The waves hit a 12" beam. Mira paid Sol five chits."#,
            "Mira paid Sol five chits.",
        ),
        (
            r#"“Sol said "Go!"” Mira paid Sol five chits."#,
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_keeps_wrapping_inside_a_paragraph() {
    assert_no_native_payment(&[
        "At the pier, Mira paid five\n\nChits were scarce.",
        "At the pier, Mira paid five\r\n \t\r\nChits were scarce.",
        "At the pier, Mira paid twenty\n\nfive chits.",
        "At the pier, Mira paid five\u{2029}chits.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "At the pier, Mira paid five\nchits for a day pass.",
            "Mira paid five\nchits",
        ),
        (
            "At the pier, Mira paid 5.5\nchits. Was that enough?",
            "Mira paid 5.5\nchits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_the_service_target_separate_from_its_price() {
    assert_no_native_payment(&[
        "Mira paid Sol for searching the hold for five chits hidden by the deckhand.",
        "Mira paid Sol for watching the docks for five chits that might wash up.",
        "Mira paid Sol for hunting the marshes for five chits dropped by the ferryman.",
        "Mira paid Sol for looking under the bridge for five chits lost by the ferryman.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "Mira paid Sol for cleaning the hold for five chits in cash.",
            "Mira paid Sol for cleaning the hold for five chits",
        ),
        (
            "Mira paid Sol for printing the notices for five chits.",
            "Mira paid Sol for printing the notices for five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_the_source_of_a_fee() {
    assert_native_payment_spans(&[
        (
            "Mira paid for parking exactly five chits from her own purse.",
            "Mira paid for parking exactly five chits",
        ),
        (
            "Mira paid for docking precisely five chits from her wages.",
            "Mira paid for docking precisely five chits",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid for shipping exactly five chits from the display case to the museum.",
        "Mira paid for shipping exactly five chits into the display case.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_fee_paid_in_change() {
    assert_native_payment_spans(&[(
        "Mira paid for parking exactly five chits in loose change.",
        "Mira paid for parking exactly five chits",
    )])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol five chits for the wick, leaving only loose change.",
        "Mira paid for shipping exactly five chits in a sealed parcel.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_closes_continued_dialogue_before_narration() {
    assert_native_payment_spans(&[
        (
            "“Wait on the quay.\n\n“The lamps will be lit.” At the café, Mira paid Sol 5.5 chits! Hurry back.",
            "Mira paid Sol 5.5 chits!",
        ),
        (
            "\"Wait on the quay.\r\n \t\r\n\"The lamps will be lit.\" Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "“Wait on the quay.\u{2029}“Then light the lamps.\u{2028}\u{2028}“Stay warm.” Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "“Wait on the quay.\n\n“The lamps will be lit. Mira paid Sol five chits.”",
        "\"Wait on the quay.\n\n\"The lamps will be lit. Mira paid Sol five chits.\"",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_narration_after_a_spaced_inch_mark() {
    assert_native_payment_spans(&[(
        "The mast measured 12 \". The quay fell quiet. Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
    assert_no_native_payment(&[
        "At midnight on the 12 \"Wait by the pier. Mira paid Sol five chits.\"",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_treats_unicode_and_cr_blank_lines_as_paragraphs() {
    assert_no_native_payment(&[
        "At the quay, Mira paid five\u{2028}\u{2028}Chits were scarce.",
        "At the quay, Mira paid five\r \t\rChits were scarce.",
        "Mira paid\u{2028}\u{2028}Five chits would suffice.",
        "Mira paid\r\rFive chits would suffice.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "At the quay, Mira paid 5.5\u{2028}chits!",
            "Mira paid 5.5\u{2028}chits!",
        ),
        (
            "At the quay, Mira paid five\r\nchits.",
            "Mira paid five\r\nchits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_distinguishes_a_telling_activity_from_its_content() {
    assert_native_payment_spans(&[
        (
            "While Sol told of the storm, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol told a tale of the storm, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_requires_a_telling_frame_to_name_its_content() {
    assert_no_native_payment(&[
        "As Sol told the stewards, Mira paid Sol five chits.",
        "As Sol told them, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "As Sol told a tale of the storm, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_distinguishes_an_artifact_from_its_account() {
    assert_native_payment_spans(&[
        (
            "While Sol signed his name in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "When Sol wrote his name in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol looked for a spelling error in his report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While the dancers moved in their fictional costumes, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While the dancers wore their fictional costumes, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "As the report showed, Mira paid Sol five chits.",
        "While the gate in her dream opened, Mira paid Sol five chits.",
        "While Sol signed his name in a dream, Mira paid Sol five chits.",
        "While the dancers moved in their fictional ballroom, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_linked_price_with_explicit_tender() {
    assert_native_payment_spans(&[(
        "Mira paid Sol for repairing the beam for five chits handed over in cash.",
        "Mira paid Sol for repairing the beam for five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_search_target_without_a_relative_clause() {
    assert_no_native_payment(&[
        "Mira paid Sol for checking the shed for five chits in a locked drawer.",
        "Mira paid Sol for searching the shed for five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_distinguishes_movement_from_a_fee_source() {
    assert_no_native_payment(&[
        "Mira paid for shipping exactly five chits from her purse to the exhibit.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "Mira paid for docking precisely five chits from her wages before sunrise.",
        "Mira paid for docking precisely five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_modifiers_scope_in_a_telling_frame() {
    assert_no_native_payment(&["As Sol told the group of stewards, Mira paid Sol five chits."])
        .await;
    assert_native_payment_spans(&[(
        "As Sol told the stewards about the storm, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_an_action_on_a_documents_heading() {
    assert_native_payment_spans(&[(
        "While Sol copied the heading in the report, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
    assert_no_native_payment(&["While the quay opened in the report, Mira paid Sol five chits."])
        .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_the_funds_for_a_linked_fee() {
    assert_native_payment_spans(&[(
        "Mira paid Sol for mending her boot for five chits transferred from her savings.",
        "Mira paid Sol for mending her boot for five chits",
    )])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol for searching the shed for five chits transferred from her savings.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_relative_clauses_that_source_a_fee() {
    assert_native_payment_spans(&[
        (
            "Mira paid Sol for cleaning the cabin for five chits that she took out of her purse.",
            "Mira paid Sol for cleaning the cabin for five chits",
        ),
        (
            "Mira paid Sol for sweeping the deck for five chits that came out of her wages.",
            "Mira paid Sol for sweeping the deck for five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_recognizes_an_explicit_fee_for_searching() {
    assert_native_payment_spans(&[(
        "Mira paid Sol for searching the bilge for five chits from her wages, as a fee.",
        "Mira paid Sol for searching the bilge for five chits",
    )])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol for searching the bilge for five chits that had fallen through the grating.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_requires_an_object_of_work_in_the_report() {
    assert_no_native_payment(&[
        "While the knight raised his shield in the fictional story, Mira paid Sol five chits.",
        "While Sol raised his hand in the fictional account, Mira paid Sol five chits.",
        "While Sol raised his hand in the report, Mira paid Sol five chits.",
        "While Sol corrected a date in the fictional report, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "While Sol corrected a date in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol raised his hand in the courtyard, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_the_payment_source_before_a_separate_adjunct() {
    assert_native_payment_spans(&[
        (
            "Mira paid for docking precisely five chits from her wages before returning to the boat.",
            "Mira paid for docking precisely five chits",
        ),
        (
            "Mira paid for docking precisely five chits from her wages to keep the ferry tied up.",
            "Mira paid for docking precisely five chits",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid for shipping exactly five chits from her purse to the exhibit.",
        "Mira paid for shipping precisely five chits from her purse into the display cabinet.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_distinguishes_explanations_from_attribution() {
    assert_no_native_payment(&[
        "As the report explained, Mira paid Sol five chits.",
        "As the ledger explained, Mira paid Sol five chits.",
        "As the report explained yesterday, Mira paid Sol five chits.",
        "As Sol explained, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "While Sol explained the rules, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "As the report fell to the floor, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol wrote his name in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_distinguishes_a_hidden_target_from_sourced_funds() {
    assert_no_native_payment(&[
        "Mira paid Sol for examining the drawer for five chits hidden beneath its lining.",
        "Mira paid Sol for inspecting the drawer for five chits hidden beneath its lining.",
        "Mira paid Sol for scouring the hold for five chits that rolled under a barrel.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "Mira paid Sol for inspecting the drawer for five chits transferred from her savings.",
            "Mira paid Sol for inspecting the drawer for five chits",
        ),
        (
            "Mira paid Sol for cleaning the cabin for five chits that she took out of her purse.",
            "Mira paid Sol for cleaning the cabin for five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_editing_work_inside_a_document() {
    assert_native_payment_spans(&[
        (
            "While Sol corrected a typo in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol corrected the caption in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol replaced the photo in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol corrected the dates in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "While Sol shouted his name in the story, Mira paid Sol five chits.",
        "While Sol raised his hand in the fictional account, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_an_explanation_with_an_addressee_and_topic() {
    assert_native_payment_spans(&[
        (
            "While Sol explained to the officers how the winch worked, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "As Sol explained to the officers how the winch worked, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol explained about the storm, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "As Sol explained to the officers, Mira paid Sol five chits.",
        "As the report explained how the winch worked, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_the_shipping_destination_after_a_time_noun() {
    assert_no_native_payment(&[
        "Mira paid for shipping precisely five chits from her purse before dawn directly to the exhibit.",
        "Mira paid for shipping precisely five chits from her purse after the bell into the display cabinet.",
        "Mira paid for shipping precisely five chits from her purse after polishing them to the exhibit.",
        "Mira paid for shipping precisely five chits from her purse to Drop Island.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "Mira paid for shipping precisely five chits from her wages before returning to the wharf.",
        "Mira paid for shipping precisely five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_distinguishes_a_represented_speech_action() {
    assert_no_native_payment(&[
        "While Sol shouted his name in the story, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "While Sol wrote his name in the report, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_fee_with_its_own_modifier() {
    assert_native_payment_spans(&[
        (
            "Mira paid Sol for searching the bilge for five chits from her wages, as the fee for the search.",
            "Mira paid Sol for searching the bilge for five chits",
        ),
        (
            "Mira paid Sol for searching the bilge for five chits from her wages, as the agreed fee.",
            "Mira paid Sol for searching the bilge for five chits",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol for searching the bilge for five chits that were to be used as a fee.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_edge_excludes_an_imaginary_price_label() {
    assert_no_native_payment(&[
        "Mira paid Sol for searching the bilge for five chits from her wages, as the imaginary price.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_edge_keeps_text_removal_in_a_document() {
    assert_native_payment_spans(&[
        (
            "While Sol redacted the name in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol erased the name in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_edge_distinguishes_content_from_an_addressee_relative() {
    assert_native_payment_spans(&[(
        "While Sol explained to the officers that the wire had snapped, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
    assert_no_native_payment(&[
        "As Sol explained to the officers that served on the ship, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_fee_with_a_detached_source() {
    let prose = "Mira paid Sol for searching the bilge for five chits, as a fee, from her wages.";
    assert_native_payment_spans(&[(
        prose,
        "Mira paid Sol for searching the bilge for five chits,",
    )])
    .await;

    let case = native_payment_case(prose, 2.0, 2).await;
    seed_character(&case.service, &case.project_id, "Sol").await;
    let reopened = service_over_same_db(
        &case.temp.path().join("svc.db"),
        &case.temp.path().join("data"),
    )
    .await;
    for service in [&case.service, &reopened] {
        let issues = check_native_payment(service, &case.project_id).await;
        assert!(
            issues.is_empty(),
            "prior funds covered this fee: {issues:?}"
        );
    }
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_fee_from_a_located_container() {
    assert_native_payment_spans(&[
        (
            "Mira paid Sol for mending her boot for five chits that she took from the money jar under her bed.",
            "Mira paid Sol for mending her boot for five chits",
        ),
        (
            "Mira paid Sol for mending her boot for five chits that she withdrew from the cashbox beneath the stairs.",
            "Mira paid Sol for mending her boot for five chits",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol for examining the drawer for five chits hidden beneath its lining.",
        "Mira paid Sol for searching the bilge for five chits that she took from the money jar under her bed.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_finite_time_clauses_own_route() {
    let expected = "Mira paid for shipping precisely five chits";
    assert_native_payment_spans(&[
        (
            "Mira paid for shipping precisely five chits from her wages before Sol carried the mail to the wharf.",
            expected,
        ),
        (
            "Mira paid for shipping precisely five chits from her wages while Sol was walking to the wharf.",
            expected,
        ),
        (
            "Mira paid for shipping precisely five chits from her wages before Sol walked back to the wharf.",
            expected,
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid for shipping precisely five chits from her purse after the lecture ended into the display case.",
        "Mira paid for shipping precisely five chits from her purse after the bell into the display case.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_text_edits_with_ordinary_verbs() {
    assert_native_payment_spans(&[
        (
            "While Sol changed the title in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol deleted the paragraph in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "While Sol removed the entry in the report, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_excludes_a_physical_change_in_a_story() {
    assert_no_native_payment(&[
        "While the fugitive erased his tracks in the story, Mira paid Sol five chits.",
        "While the dragon replaced its broken tooth in the story, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "While Sol erased his name in the report, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_excludes_an_audience_qualifier_from_the_topic() {
    assert_no_native_payment(&[
        "As Sol explained to the officers about to board the ship, Mira paid Sol five chits.",
        "As Sol explained to the officers that regularly worked aboard the cutter, Mira paid Sol five chits.",
        "As Sol explained to the officers that never left their posts, Mira paid Sol five chits.",
        "As Sol explained to the officers that could tow the ship, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "As Sol explained to the officers that the winch had broken, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "As Sol explained to the officers that the capstan regularly jammed, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
        (
            "As Sol explained to the officers about the capstan, Mira paid Sol five chits.",
            "Mira paid Sol five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_integration_keeps_a_textual_action_on_a_possessed_object() {
    assert_native_payment_spans(&[(
        "While Sol redacted his access code in the report, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
    assert_no_native_payment(&[
        "While the fugitive erased his tracks in the report, Mira paid Sol five chits.",
        "While Sol copied his opponent's stance in the story, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round4_keeps_a_separate_destination_in_a_time_clause() {
    let expected = "Mira paid for shipping precisely five chits";
    let swimming =
        "Mira paid for shipping precisely five chits from her wages before Sol swam to the harbor.";
    assert_native_payment_spans(&[
        (swimming, expected),
        (
            "Mira paid for shipping precisely five chits from her wages before Sol flew to the island.",
            expected,
        ),
        (
            "Mira paid for shipping precisely five chits from her wages before Sol rushed to the wharf.",
            expected,
        ),
        (
            "Mira paid for shipping precisely five chits from her wages before Sol scrambled onto the ferry.",
            expected,
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid for shipping precisely five chits from her purse after the bell into the display case.",
        "Mira paid for shipping precisely five chits from her purse after the lecture ended into the display case.",
    ])
    .await;

    let case = native_payment_case(swimming, 2.0, 2).await;
    seed_character(&case.service, &case.project_id, "Sol").await;
    let reopened = service_over_same_db(
        &case.temp.path().join("svc.db"),
        &case.temp.path().join("data"),
    )
    .await;
    for service in [&case.service, &reopened] {
        let issues = check_native_payment(service, &case.project_id).await;
        assert!(
            issues.is_empty(),
            "earlier funds covered this fee: {issues:?}"
        );
    }
}

#[tokio::test]
async fn native_unit_overspend_round4_keeps_the_shipment_destination_after_a_reduced_adjunct() {
    assert_no_native_payment(&[
        "Mira paid for shipping precisely five chits from her purse after polishing them to the exhibit.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round4_keeps_possessed_text_edits_in_a_report() {
    let expected = "Mira paid Sol five chits.";
    assert_native_payment_spans(&[
        (
            "While Sol corrected his equation in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "“Pas encore.” While Sol corrected his equation in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol erased his initials in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol replaced her handwritten footnote in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol replaced the handwritten footnote in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol changed her typed annotation in the report, Mira paid Sol five chits.",
            expected,
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round4_excludes_physical_edits_depicted_in_a_report() {
    assert_no_native_payment(&[
        "While the doctor removed the lodged bullet in the report, Mira paid Sol five chits.",
        "While the mechanic removed the damaged wheel in the report, Mira paid Sol five chits.",
        "While the mechanic removed his damaged wheel in the report, Mira paid Sol five chits.",
        "While Sol copied the opponent's stance in the report, Mira paid Sol five chits.",
        "While the technician replaced the printed circuit in the report, Mira paid Sol five chits.",
        "While the guard changed the lock in the report, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "While Sol removed the entry in the report, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round4_keeps_an_explanation_with_a_modified_subject() {
    let expected = "Mira paid Sol five chits.";
    assert_native_payment_spans(&[
        (
            "As Sol explained to the officers that the winch on the bow worked, Mira paid Sol five chits.",
            expected,
        ),
        (
            "As Sol explained to the officers that some of the passengers were injured, Mira paid Sol five chits.",
            expected,
        ),
        (
            "As Sol explained to the officers that the winch worked, Mira paid Sol five chits.",
            expected,
        ),
        (
            "As Sol explained to the officers that the family left, Mira paid Sol five chits.",
            expected,
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "As Sol explained to the officers that regularly worked on the bow, Mira paid Sol five chits.",
        "As Sol explained to the officers that worked on the bow, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_leaves_a_route_with_the_shipment_after_an_event() {
    assert_no_native_payment(&[
        "Mira paid for shipping precisely five chits from her wages after the clock struck noon to the wharf.",
        "Mira paid for shipping precisely five chits from her wages after the bell rang to the wharf.",
        "Mira paid for shipping precisely five chits from her wages after the lecture began to the wharf.",
        "Mira paid for shipping precisely five chits from her wages to the wharf after the clock struck noon.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "Mira paid for shipping precisely five chits from her wages after the clock struck noon.",
        "Mira paid for shipping precisely five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_routes_governed_by_modal_motion() {
    let expected = "Mira paid for shipping precisely five chits";
    assert_native_payment_spans(&[
        (
            "Mira paid for shipping precisely five chits from her wages before Sol could carry the mail to the wharf.",
            expected,
        ),
        (
            "Mira paid for shipping precisely five chits from her wages before Sol would return to the wharf.",
            expected,
        ),
        (
            "Mira paid for shipping precisely five chits from her wages before Sol could have carried the mail to the wharf.",
            expected,
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid for shipping precisely five chits from her wages after the lecture might start to the wharf.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_documentary_deletion() {
    let expected = "Mira paid Sol five chits.";
    assert_native_payment_spans(&[
        (
            "While Sol deleted the bibliography in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol deleted the citation in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol deleted the illustration in the report, Mira paid Sol five chits.",
            expected,
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "While Sol copied the opponent's stance in the report, Mira paid Sol five chits.",
        "While Sol deleted the bibliography in the fictional report, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_a_documentary_copy() {
    assert_native_payment_spans(&[(
        "“Déjà vu.” While Sol copied the transcript in the report, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_a_subject_with_an_ing_noun() {
    let expected = "Mira paid Sol five chits.";
    assert_native_payment_spans(&[
        (
            "As Sol explained to the officers that the rigging failed, Mira paid Sol five chits.",
            expected,
        ),
        (
            "As Sol explained to the officers that the lighting failed, Mira paid Sol five chits.",
            expected,
        ),
        (
            "As Sol explained to the officers that the visiting engineer had resigned, Mira paid Sol five chits.",
            expected,
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_a_source_with_a_participial_subject() {
    let expected = "Mira paid Sol for mending her boot for five chits";
    assert_native_payment_spans(&[
        (
            "Mira paid Sol for mending her boot for five chits that the visiting engineer took from the cashbox beneath the stairs.",
            expected,
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol for examining the drawer for five chits that the visiting engineer hid beneath its lining.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_a_source_after_a_perfect_auxiliary() {
    assert_native_payment_spans(&[(
        "“Déjà vu.” Mira paid Sol for mending her boot for five chits that the visiting engineer had taken from the cashbox beneath the stairs.",
        "Mira paid Sol for mending her boot for five chits",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_a_time_adjunct_with_the_audience() {
    assert_no_native_payment(&[
        "As Sol explained to the officers that earlier in the day had seen him, Mira paid Sol five chits.",
        "As Sol explained to the officers that later in the evening saw him, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_keeps_a_subject_after_a_time_adjunct() {
    assert_native_payment_spans(&[(
        "As Sol explained to the officers that earlier in the day the watch had seen him, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_distinguishes_a_calendar_adjunct_from_a_subject() {
    assert_no_native_payment(&[
        "As Sol explained to the officers that earlier that day had seen him, Mira paid Sol five chits.",
    ])
    .await;
    assert_native_payment_spans(&[(
        "As Sol explained to the officers that earlier that day the watch had seen him, Mira paid Sol five chits.",
        "Mira paid Sol five chits.",
    )])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_round5_distinguishes_a_source_auxiliary_from_a_balance() {
    assert_native_payment_spans(&[(
        "“Déjà vu.” Mira paid Sol for mending her boot for six chits that the visiting engineer had taken from the cashbox beneath the stairs.",
        "Mira paid Sol for mending her boot for six chits",
    )])
    .await;
    assert_no_native_payment(&[
        "Mira paid Sol for mending her boot for six chits that the visiting engineer had beneath the stairs.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_final_keeps_a_destination_with_the_other_movement() {
    let expected = "Mira paid for shipping precisely five chits";
    assert_native_payment_spans(&[
        ("Mira paid for shipping precisely five chits from her wages before Sol sailed his skiff to the island.", expected),
        ("Mira paid for shipping precisely five chits from her wages while Sol jumped into the lifeboat.", expected),
        ("Mira paid for shipping precisely five chits from her wages before Sol could escort the visitors to the pier.", expected),
        ("Mira paid for shipping precisely five chits from her wages before Sol escorted the visitors to the pier.", expected),
        ("Mira paid for shipping precisely five chits from her wages before Sol circled back to the island.", expected),
        ("Mira paid for shipping precisely five chits from her wages after Sol climbed onto his skiff.", expected),
        ("Mira paid for shipping precisely five chits from her wages after Sol applauded.", expected),
        ("Mira paid for shipping precisely five chits from her wages before Sol brought the letters to the pier.", expected),
        ("Mira paid for shipping precisely five chits from her wages before Sol brought the opened letters to the pier.", expected),
    ]).await;
    assert_no_native_payment(&[
        "Mira paid for shipping precisely five chits from her wages after Sol applauded to the wharf.",
        "Mira paid for shipping precisely five chits from her wages to the wharf before Sol sailed his skiff.",
        "Mira paid for shipping precisely five chits from her wages after polishing the deck to the wharf.",
    ]).await;
}

#[tokio::test]
async fn native_unit_overspend_final_distinguishes_document_work_from_represented_deletion() {
    assert_no_native_payment(&[
        "While Sol deleted the entire production database in the incident report, Mira paid Sol five chits.",
        "“Déjà vu.” While Sol deleted the entire production database in the incident report, Mira paid Sol five chits.",
    ]).await;
    let expected = "Mira paid Sol five chits.";
    assert_native_payment_spans(&[
        (
            "While Sol deleted the bibliography in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol deleted the citation in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol deleted the illustration in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol deleted the chapter in the report, Mira paid Sol five chits.",
            expected,
        ),
        (
            "While Sol copied the transcript in the report, Mira paid Sol five chits.",
            expected,
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_final_keeps_complete_modifiers_with_the_audience() {
    assert_no_native_payment(&[
        "As Sol explained to the officers that at precisely the same moment had seen him, Mira paid Sol five chits.",
        "“Déjà vu.” As Sol explained to the officers that at precisely the same moment had seen him, Mira paid Sol five chits.",
        "As Sol explained to the officers that in roughly the same place had seen him, Mira paid Sol five chits.",
        "As Sol explained to the officers that in both the sessions had questioned him, Mira paid Sol five chits.",
        "As Sol explained to the officers that on all the previous trips had seen him, Mira paid Sol five chits.",
        "As Sol explained to the officers that with only his authority could arrest him, Mira paid Sol five chits.",
        "As Sol explained to the officers that during lunch that day had seen him, Mira paid Sol five chits.",
        "As Sol explained to the officers that before noon on Tuesday saw him, Mira paid Sol five chits.",
        "As Sol explained to the officers that earlier this month had seen him, Mira paid Sol five chits.",
        "As Sol explained to the officers that earlier this month only had seen him, Mira paid Sol five chits.",
        "As Sol explained to the officers that earlier this month apparently had seen him, Mira paid Sol five chits.",
    ]).await;
    let expected = "Mira paid Sol five chits.";
    assert_native_payment_spans(&[
        ("As Sol explained to the officers that at precisely the same moment the watch had seen him, Mira paid Sol five chits.", expected),
        ("As Sol explained to the officers that during lunch that day the crew had seen him, Mira paid Sol five chits.", expected),
        ("As Sol explained to the officers that earlier this month the crew had seen him, Mira paid Sol five chits.", expected),
        ("As Sol explained to the officers that earlier this month only the watch had seen him, Mira paid Sol five chits.", expected),
        ("As Sol explained to the officers that earlier this month apparently the watch had seen him, Mira paid Sol five chits.", expected),
        ("As Sol explained to the officers that the mooring had failed, Mira paid Sol five chits.", expected),
    ]).await;
}

#[tokio::test]
async fn native_unit_overspend_final_keeps_direct_purchases_after_bounded_openers() {
    let payment = "Mira paid Sol five chits.";
    let purchases = [
        "At the market",
        "For the broken latch",
        "For two lengths of muslin",
        "In exchange for the quilt",
        "Alongside the canal",
        "Beneath the mural",
        "Across the courtyard",
    ]
    .map(|opening| format!("Été. {opening}, {payment}"));
    let examples = purchases.each_ref().map(|prose| (prose.as_str(), payment));
    assert_native_payment_spans(&examples).await;
    for prose in &purchases {
        let case = native_payment_case(prose, 2.0, 2).await;
        let reopened = service_over_same_db(
            &case.temp.path().join("svc.db"),
            &case.temp.path().join("data"),
        )
        .await;
        for service in [&case.service, &reopened] {
            assert!(
                check_native_payment(service, &case.project_id)
                    .await
                    .is_empty(),
                "{prose}"
            );
        }
    }
    assert_no_native_payment(&[
        "For all Sol knew, Mira paid Sol five chits.",
        "If the bridge survived, Mira paid Sol five chits.",
        "Beneath the arch in a dream, Mira paid Sol five chits.",
        "Alongside the canal in the report, Mira paid Sol five chits.",
        "For the latch if it worked, Mira paid Sol five chits.",
        "For an imagined purchase in a dream, Mira paid Sol five chits.",
        "For two chits of muslin, Mira paid Sol five chits.",
        "With no real explanation, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_final_distinguishes_other_locations_from_qualified_frames() {
    let payment = "Mira paid Sol five chits.";
    assert_native_payment_spans(&[
        ("Inside the warehouse, Mira paid Sol five chits.", payment),
        ("Behind the awning, Mira paid Sol five chits.", payment),
    ])
    .await;
    assert_no_native_payment(&[
        "Inside the warehouse in his dream, Mira paid Sol five chits.",
        "Behind the awning in the report, Mira paid Sol five chits.",
        "Behind the awning perhaps, Mira paid Sol five chits.",
        "For the record, Mira paid Sol five chits.",
        "For the sake of argument, Mira paid Sol five chits.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_quantity_separates_ellipsis_closed_speech_from_narration() {
    assert_no_native_payment(&[
        "“I could finish the embroidery… Mira paid the porter five chits.”",
        "“I could finish the embroidery… At the café, Mira paid the porter five chits.”",
        "“I could finish the embroidery…\n\n“Mira paid the porter five chits.”",
        "\"I could finish the embroidery…\n\n\"Mira paid the porter five chits.\"",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "“I could finish the embroidery…” At the café, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
        (
            "“Listen carefully.\n\n“I could finish the embroidery…” At the café, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
        (
            "\"Listen carefully.\n\n\"I could finish the embroidery…\" At the café, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_quantity_distinguishes_a_stationary_ledger_from_attribution() {
    assert_no_native_payment(&[
        "As the ledger recorded under the receipt number, Mira paid the porter five chits.",
        "While the ledger lay open in a dream, Mira paid the porter five chits.",
        "While the ledger had lain open in a dream, Mira paid the porter five chits.",
        "While the ledger had recorded the charge in the fictional manuscript, Mira paid the porter five chits.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "While the ledger lay open on the treasurer’s desk, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
        (
            "While the ledger had lain open at the café, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
        (
            "While the ledger had long lain open on the treasurer’s desk, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_quantity_distinguishes_editing_fiction_from_depicted_action() {
    assert_no_native_payment(&[
        "As the queen polished a ring in the fictional story, Mira paid the porter five chits.",
        "As the proofreader corrected a typo in the imagined manuscript, Mira paid the porter five chits.",
        "While the ledger lay open in the fictional manuscript Sol wrote, Mira paid the porter five chits.",
        "While the ledger lay open in the fictional manuscript he wrote, Mira paid the porter five chits.",
        "While the editor corrected a typo in the imagined manuscript Sol wrote, Mira paid the porter five chits.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "As the proofreader corrected a typo in the fictional story, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
        (
            "While the editor corrected a typo in the fictional manuscript she had drafted, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
        (
            "While the editor corrected a typo in the fictional manuscript Sol wrote, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
        (
            "While the typesetter corrected a typo in the fictional novel Éva Lyon had drafted, Mira paid the porter five chits.",
            "Mira paid the porter five chits.",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_quantity_distinguishes_an_imaginary_fee_label_from_a_real_fee() {
    assert_native_payment_spans(&[
        (
            "Mira paid the porter five chits, as the fee for the rehearsal.",
            "Mira paid the porter five chits,",
        ),
        (
            "Mira paid the porter five chits, as the fee for the imaginary voyage.",
            "Mira paid the porter five chits,",
        ),
        (
            "At the café, Mira paid the porter five chits, as the fee for the imaginary voyage.",
            "Mira paid the porter five chits,",
        ),
        (
            "Mira paid the porter five chits, as the alleged fee for the rehearsal.",
            "Mira paid the porter five chits,",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid the porter five chits, as an imaginary fee for the rehearsal.",
        "Mira paid for mooring a flat five chits, as a pretend payment.",
        "At the café, Mira paid the porter five chits, as a pretend fee for the voyage.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_quantity_distinguishes_reserved_fees_from_balances_and_search_targets()
 {
    assert_no_native_payment(&[
        "Mira paid the porter for wrapping the parcels for five chits that she had left in her pouch.",
        "Mira paid the porter for searching the cupboard for five chits that she had reserved from her earnings.",
        "Mira paid the porter for searching the cupboard for five chits hidden behind the lining.",
    ])
    .await;
    let prose = "Mira paid the porter for wrapping the parcels for five chits that she had reserved from her earnings.";
    assert_native_payment_spans(&[
        (prose, "Mira paid the porter for wrapping the parcels for five chits"),
        (
            "Mira paid the porter for wrapping the parcels for five chits that she had reserved to pay his fee.",
            "Mira paid the porter for wrapping the parcels for five chits",
        ),
        (
            "Mira paid the porter for wrapping the parcels for five chits that she had set aside to cover his charge.",
            "Mira paid the porter for wrapping the parcels for five chits",
        ),
        (
            "Mira paid the porter for wrapping the parcels for five chits that she had set aside beneath the shelf for the porter’s fee.",
            "Mira paid the porter for wrapping the parcels for five chits",
        ),
        (
            "Mira paid the porter for wrapping the parcels for five chits that she had set aside beneath the shelf.",
            "Mira paid the porter for wrapping the parcels for five chits",
        ),
    ])
    .await;
    let funded = native_payment_case(prose, 2.0, 2).await;
    let reopened = service_over_same_db(
        &funded.temp.path().join("svc.db"),
        &funded.temp.path().join("data"),
    )
    .await;
    for service in [&funded.service, &reopened] {
        assert!(
            check_native_payment(service, &funded.project_id)
                .await
                .is_empty()
        );
    }
}

#[tokio::test]
async fn native_unit_overspend_quantity_distinguishes_the_cargo_destination_from_a_separate_mover()
{
    assert_native_payment_spans(&[
        (
            "Mira paid for shipping a flat five chits from her earnings before Sol carried the mail to the depot.",
            "Mira paid for shipping a flat five chits",
        ),
        (
            "Mira paid for shipping a flat five chits from her earnings, after Sol sent the parcels to Gannet Port.",
            "Mira paid for shipping a flat five chits",
        ),
        (
            "Mira paid for shipping a flat five chits from her earnings, after the show finished, and Sol went to Gannet Port.",
            "Mira paid for shipping a flat five chits",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid for shipping a flat five chits from her earnings after the recital ended to the depot.",
        "Mira paid for shipping a flat five chits from her earnings, after the rehearsal wrapped, into the loading bay.",
        "Mira paid for shipping a flat five chits from her earnings, after the show finished, into the mail depot.",
        "Mira paid for shipping a flat five chits from her earnings, after the show finished, to Gannet Port.",
        "Mira paid for shipping a flat five chits from her earnings, after the show finished, to Éperon.",
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_quantity_keeps_a_purpose_after_a_temporal_supplement() {
    assert_no_native_payment(&[
        "Mira paid for shipping a flat five chits from her earnings, after the rehearsal wrapped, to the loading bay.",
        "Mira paid for shipping a flat five chits from her earnings, after the show finished, to the mail depot.",
    ])
    .await;
    assert_native_payment_spans(&[
        (
            "Mira paid for shipping a flat five chits from her earnings, after the rehearsal wrapped, to cover delivery.",
            "Mira paid for shipping a flat five chits",
        ),
        (
            "Mira paid for shipping a flat five chits from her earnings, after the show finished, to keep the queue moving.",
            "Mira paid for shipping a flat five chits",
        ),
    ])
    .await;
}

#[tokio::test]
async fn native_unit_overspend_quantity_distinguishes_reserved_search_targets_from_the_inspection_fee()
 {
    assert_native_payment_spans(&[
        (
            "Mira paid the porter for examining the cupboard for five chits that she had reserved beneath the shelf, as the inspection fee.",
            "Mira paid the porter for examining the cupboard for five chits",
        ),
        (
            "Mira paid the porter for examining the cupboard for five chits that she had set aside beneath the shelf, as the inspection fee.",
            "Mira paid the porter for examining the cupboard for five chits",
        ),
    ])
    .await;
    assert_no_native_payment(&[
        "Mira paid the porter for examining the cupboard for five chits that she had reserved beneath the shelf for her toll.",
        "Mira paid the porter for examining the cupboard for five chits that she had set aside beneath the shelf for her toll.",
        "Mira paid the porter for examining the cupboard for five chits that she had reserved to pay her toll.",
    ])
    .await;
}
