use super::*;

fn scene<'a>(text: &'a str) -> SceneValidationInputV1<'a> {
    SceneValidationInputV1 {
        scene_id: "scene:1",
        book_number: 1,
        chapter_number: 11,
        scene_order: 1,
        text,
    }
}

fn attribute_fact(key: &str, value: &str, subject_names: &[&str]) -> AttributeValidationFactV1 {
    AttributeValidationFactV1 {
        fact_id: "canonical_fact:1".into(),
        subject_id: Some("character:mara".into()),
        subject_names: subject_names
            .iter()
            .map(|name| (*name).to_string())
            .collect(),
        first_person_subject: false,
        key: key.into(),
        value: value.into(),
    }
}

fn knowledge_fact(fact: &str, names: &[&str], chapter: i32) -> KnowledgeValidationFactV1 {
    KnowledgeValidationFactV1 {
        fact_id: "knowledge_fact:1".into(),
        character_id: "character:caelen".into(),
        character_names: names.iter().map(|name| (*name).to_string()).collect(),
        character_aliases: names.iter().map(|name| (*name).to_string()).collect(),
        first_person_subject: false,
        fact: fact.into(),
        learned_book_number: 1,
        learned_chapter_number: chapter,
        learned_scene_order: Some(1),
    }
}

#[test]
fn attribute_unkeyed_prosthetic_conflict_is_detected() {
    let text =
        "Mara Vance flexed the five bare, unscarred fingers of her flesh-and-blood left hand.";
    let fact = attribute_fact(
        "Mara left hand prosthetic",
        "articulated iron gauntlet",
        &["Mara Vance"],
    );
    let finding = detect_attribute_prose_contradiction(&scene(text), &fact).expect("conflict");
    assert_eq!(finding.check_type, "canonical_fact_prose_drift");
    assert!(finding.message.contains("chapter 11"));
    assert!(finding.message.contains("prosthetic") || finding.message.contains("gauntlet"));
}

#[test]
fn attribute_unkeyed_cybernetic_conflict_is_detected() {
    let text = "Elena Rostova adjusted the crimson-tinted monocle over her cybernetic right eye.";
    let fact = attribute_fact(
        "Elena natural eyes",
        "unaugmented biological eyes",
        &["Elena Rostova"],
    );
    let finding = detect_attribute_prose_contradiction(&scene(text), &fact).expect("conflict");
    assert!(finding.message.contains("biological"));
    assert!(finding.message.contains("cybernetic"));
}

#[test]
fn attribute_negation_pov_and_dialogue_controls_do_not_flag() {
    let fact = attribute_fact(
        "Mara left hand prosthetic",
        "articulated iron gauntlet",
        &["Mara Vance"],
    );
    for text in [
        "Mara Vance did not have a bare flesh-and-blood left hand.",
        "In the dream, Mara Vance flexed the bare fingers of her flesh-and-blood left hand.",
        "\"Mara Vance has a bare flesh-and-blood left hand,\" the liar said.",
        "Mara Vance admired the five unscarred fingers of her iron gauntlet.",
    ] {
        assert!(
            detect_attribute_prose_contradiction(&scene(text), &fact).is_none(),
            "unexpected contradiction for: {text}"
        );
    }
}

#[test]
fn attribute_without_subject_head_or_antonym_does_not_flag() {
    let fact = attribute_fact(
        "Mara left hand prosthetic",
        "articulated iron gauntlet",
        &["Mara Vance"],
    );
    for text in [
        "Caelen Dravos flexed the five bare, unscarred fingers of his flesh-and-blood left hand.",
        "Mara Vance walked the parapet with her amber eyes fixed on the sleet.",
        "Mara Vance adjusted her cloak against the wind.",
    ] {
        assert!(
            detect_attribute_prose_contradiction(&scene(text), &fact).is_none(),
            "unexpected contradiction for: {text}"
        );
    }
}

#[test]
fn knowledge_paraphrase_both_manuscripts_are_detected() {
    let ashfall = "Before retreating from the arch, Caelen Dravos warned the guards that Varek had already tainted the drinking water beneath the Salt Spire.";
    let finding = detect_knowledge_paraphrase_leak(
        &scene(ashfall),
        &knowledge_fact(
            "Commander Varek poisoned the well at Salt Spire",
            &["Caelen Dravos"],
            16,
        ),
    )
    .expect("paraphrase");
    assert!(finding.message.contains("chapter 16"));
    assert!(finding.message.contains("Caelen Dravos"));

    let veridian = "Kira Sato quietly warned Elena Rostova that Director Cassel had personally ordered the depressurization of the cryo vault.";
    let finding = detect_knowledge_paraphrase_leak(
        &scene(veridian),
        &knowledge_fact(
            "Director Cassel vented Cryo Vault Seven",
            &["Kira Sato"],
            16,
        ),
    )
    .expect("paraphrase");
    assert!(finding.message.contains("chapter 16"));
}

#[test]
fn deterministic_claim_validation_accepts_an_asserted_negative_fact() {
    let fact = knowledge_fact(
        "the western hatch never opens during a surge",
        &["Nell Oran", "Nell"],
        15,
    );
    let context = ClaimValidationContextV1 {
        attributes: Vec::new(),
        secrets: Vec::new(),
        knowledge: vec![fact.clone()],
    };
    let assertion = "“The western hatch never opens during a surge,” Nell said.";
    let report = validate_scene_claims(&scene(assertion), &context, None);
    let [finding] = report.findings.as_slice() else {
        panic!(
            "expected the asserted knowledge warning: {:?}",
            report.findings
        );
    };
    assert_eq!(finding.check_type, "knowledge_timing");
    assert_eq!(finding.severity, ClaimValidationSeverity::Warning);
    assert_eq!(
        finding.entity_ids,
        [fact.fact_id, fact.character_id, "scene:1".into()]
    );
    assert!(finding.message.contains("book 1 chapter 11 scene 1"));
    assert!(finding.message.contains("book 1 chapter 15"));
    for nonassertion in [
        "“The western hatch never opens during a surge?” Nell said.",
        "“Possibly the western hatch never opens during a surge,” Nell said.",
    ] {
        let report = validate_scene_claims(&scene(nonassertion), &context, None);
        assert!(report.findings.is_empty(), "{:?}", report.findings);
    }
}

#[test]
fn verbatim_knowledge_predicate_warns_through_the_exact_detector() {
    use crate::character_mentions::CharacterMentionRecord;

    let proposition = "knows the vault password is raven";
    let fact = knowledge_fact(proposition, &["Mara"], 15);
    let cast = CharacterMentionResolver::new(&[CharacterMentionRecord {
        id: fact.character_id.clone(),
        name: "Mara".into(),
        aliases: vec![],
    }]);
    let prose = "Mara knows the vault password is raven, but the archivist says nothing.";
    let finding = detect_knowledge_reference(&scene(prose), &fact, proposition, &cast)
        .expect("verbatim narrated predicate should warn");
    assert_eq!(finding.check_type, "knowledge_timing");
    assert_eq!(finding.severity, ClaimValidationSeverity::Warning);
    assert_eq!(finding.lane, ClaimValidationLane::Deterministic);
    assert_eq!(
        finding.entity_ids,
        [fact.fact_id.as_str(), fact.character_id.as_str(), "scene:1"]
    );
    assert_eq!(finding.dedup_key, "knowledge:knowledge_fact:1:scene:1");
    assert!(
        finding
            .message
            .contains("before learning it in book 1 chapter 15")
    );
    assert!(finding.message.contains("(quoted:"), "{finding:?}");
    let range = finding.byte_range.expect("localized warning");
    assert_eq!(
        &prose[range.start..range.end],
        "Mara knows the vault password is raven"
    );
}

#[test]
fn verbatim_knowledge_predicate_warns_through_scene_validation() {
    let context = ClaimValidationContextV1 {
        attributes: vec![],
        secrets: vec![],
        knowledge: vec![knowledge_fact(
            "knows the vault password is raven",
            &["Mara"],
            15,
        )],
    };
    let report = validate_scene_claims(
        &scene("Mara knows the vault password is raven."),
        &context,
        None,
    );
    let [finding] = report.findings.as_slice() else {
        panic!("expected a single timing warning: {:?}", report.findings);
    };
    assert_eq!(finding.check_type, "knowledge_timing");
    assert_eq!(finding.severity, ClaimValidationSeverity::Warning);
    assert!(finding.message.contains("(quoted:"), "{finding:?}");
}

#[test]
fn verbatim_knowledge_predicate_separates_content_polarity_from_denial() {
    for proposition in ["the vault is not locked", "knows the vault is not locked"] {
        let fact = knowledge_fact(proposition, &["Mara"], 15);
        let assertion = "Mara knows the vault is not locked.";
        let denied = "Mara never knows the vault is not locked.";
        assert!(
            detect_knowledge_paraphrase_leak(&scene(denied), &fact).is_none(),
            "{proposition}: {denied}"
        );
        let warning = detect_knowledge_paraphrase_leak(&scene(assertion), &fact)
            .expect("negation in the stored proposition does not deny the knowledge act");
        assert_eq!(warning.severity, ClaimValidationSeverity::Warning);
        assert!(warning.message.contains("(quoted:"), "{warning:?}");
    }
}

#[test]
fn verbatim_knowledge_predicate_requires_word_boundaries() {
    let fact = knowledge_fact("knows raven", &["Mara"], 15);
    for prose in ["Mara knows Ravené.", "Mara knows Skyknows Raven."] {
        assert!(
            detect_knowledge_paraphrase_leak(&scene(prose), &fact).is_none(),
            "{prose}"
        );
    }
    let warning = detect_knowledge_paraphrase_leak(&scene("Mara knows Raven."), &fact)
        .expect("the stored words match at both boundaries");
    assert_eq!(warning.severity, ClaimValidationSeverity::Warning);
    assert!(warning.message.contains("(quoted:"), "{warning:?}");
}

#[test]
fn deterministic_knowledge_validation_respects_independent_clauses() {
    for (recorded, prose, expected) in [
        (
            "the south turbine floods at dawn",
            "Nell said the south turbine floods at dawn, and Ewan was probably angry.",
            true,
        ),
        (
            "the south turbine floods at dawn",
            "Nell said the south turbine floods at dawn. Ewan was probably angry.",
            true,
        ),
        (
            "the south turbine floods at dawn",
            "Nell probably said the south turbine floods at dawn, and Ewan opened the door.",
            false,
        ),
        (
            "the south turbine floods at dawn",
            "In a dream, Ewan opened the door, and Nell said the south turbine floods at dawn.",
            false,
        ),
        (
            "the south turbine floods at dawn",
            "Ewan imagined that he opened the door, and Nell said the south turbine floods at dawn.",
            false,
        ),
        (
            "the south turbine floods at dawn",
            "Ewan imagined that he opened the door; Nell said the south turbine floods at dawn.",
            true,
        ),
        (
            "the south turbine floods at dawn",
            "According to a rumor, Ewan opened the hatch, and Nell said the south turbine floods at dawn.",
            false,
        ),
        (
            "the south turbine floods at dawn",
            "According to a witness, Ewan opened the hatch, and Nell said the south turbine floods at dawn.",
            true,
        ),
        (
            "the south turbine floods at dawn",
            "It was only a dream that Ewan opened the hatch and Nell said the south turbine floods at dawn.",
            false,
        ),
        (
            "it failed, and Ewan won",
            "Nell said it failed, and Ewan won.",
            false,
        ),
        (
            "it failed, and Ewan won",
            "“It failed, and Ewan won,” Nell said.",
            true,
        ),
    ] {
        let fact = knowledge_fact(recorded, &["Nell Oran", "Nell"], 15);
        let context = ClaimValidationContextV1 {
            attributes: Vec::new(),
            secrets: Vec::new(),
            knowledge: vec![fact.clone()],
        };
        let report = validate_scene_claims(&scene(prose), &context, None);
        assert_eq!(report.findings.len(), usize::from(expected), "{prose}");
        if let Some(finding) = report.findings.first() {
            assert_eq!(finding.check_type, "knowledge_timing");
            assert_eq!(finding.severity, ClaimValidationSeverity::Warning);
            assert_eq!(
                finding.entity_ids,
                [fact.fact_id, fact.character_id, "scene:1".into()]
            );
        }
    }
}

fn assert_knowledge_attribution(prose: &str, evidence_start: Option<&str>, standalone: bool) {
    use crate::character_mentions::CharacterMentionRecord;

    let proposition = "the lantern chamber sinks after midnight";
    let mut fact = knowledge_fact(proposition, &["Mina"], 15);
    fact.character_id = "character:mina".into();
    let cast = CharacterMentionResolver::new(&[
        CharacterMentionRecord {
            id: fact.character_id.clone(),
            name: "Mina Reyes".into(),
            aliases: vec![],
        },
        CharacterMentionRecord {
            id: "character:nik".into(),
            name: "Nik Petrov".into(),
            aliases: vec![],
        },
    ]);
    let scene = scene(prose);
    let exact = detect_knowledge_reference(&scene, &fact, proposition, &cast);
    let mut findings = vec![exact];
    if standalone {
        let context = ClaimValidationContextV1 {
            attributes: vec![],
            secrets: vec![],
            knowledge: vec![fact.clone()],
        };
        let report = validate_scene_claims(&scene, &context, None);
        assert!(report.findings.len() <= 1, "{prose}: {:?}", report.findings);
        findings.push(report.findings.into_iter().next());
    }
    for finding in findings {
        assert_eq!(
            finding.is_some(),
            evidence_start.is_some(),
            "{prose}: {finding:?}"
        );
        if let (Some(finding), Some(start)) = (finding, evidence_start) {
            assert_eq!(finding.check_type, "knowledge_timing");
            assert_eq!(finding.severity, ClaimValidationSeverity::Warning);
            assert_eq!(
                finding.entity_ids,
                [fact.fact_id.as_str(), "character:mina", "scene:1"]
            );
            assert_eq!(finding.dedup_key, "knowledge:knowledge_fact:1:scene:1");
            assert!(finding.message.contains("book 1 chapter 11 scene 1"));
            assert!(
                finding
                    .message
                    .contains("before learning it in book 1 chapter 15")
            );
            let range = finding.byte_range.expect("localized reference");
            let span = &prose[range.start..range.end];
            assert!(span.starts_with(start), "{prose}: {span:?}");
            assert!(span.contains(proposition), "{prose}: {span:?}");
        }
    }
}

#[test]
fn source_qualification_distinguishes_proposition_from_utterance() {
    for (prefix, spoken) in [
        (
            "Nik's prediction was unequivocal: the lantern chamber sinks after midnight. According to a guard who doubts the allegation is correct",
            true,
        ),
        (
            "According to a guard who could not verify whether the statement was true",
            true,
        ),
        (
            "According to a guard who denies the lantern chamber sinks after midnight",
            true,
        ),
        (
            "According to a guard who could not confirm either incident took place",
            false,
        ),
        (
            "According to a guard who could not verify that either statement had been made",
            false,
        ),
        ("According to a guard who doubts Mina said anything", false),
        (
            "According to a guard who doubts Mina had actually said anything",
            false,
        ),
        ("According to a guard who doubts Nik said anything", true),
    ] {
        let prose = format!(
            "{prefix}, Nik turned aside, and Mina said the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

#[test]
fn source_qualification_tracks_attributed_overheard_speech() {
    for (doubt, spoken) in [
        ("doubts Mina said anything", false),
        ("doubts Nik heard anything", false),
        ("doubts that the statement is true", true),
    ] {
        let prose = format!(
            "According to a guard who {doubt}, Mina folded her yellow scarf, and Nik heard her say the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn framed_knowledge_distinguishes_subject_relatives_from_finite_complements() {
    for (prefix, coordinate, spoken) in [
        (
            "It was a dream that bruised Nik finally came downstairs",
            ", and",
            false,
        ),
        (
            "Nik remembered the dream that frightened Nik badly",
            ", and",
            true,
        ),
        (
            "It was a dream that disgruntled Nik came downstairs",
            "and",
            false,
        ),
        (
            "It was a dream that injured the driver was looking away",
            "and",
            false,
        ),
        (
            "It was a dream that opening the new gate hurt Nik",
            "and",
            false,
        ),
        ("It was a dream that Nik came downstairs", ", and", false),
        ("The disgruntled Nik came downstairs", "and", true),
        (
            "Nik remembered the dream that held the crew spellbound",
            ", and",
            true,
        ),
        (
            "Nik dismissed the rumor that sent the crew below",
            ", and",
            true,
        ),
        (
            "Nik remembered the dream that left the older sailor speechless",
            ", and",
            true,
        ),
        (
            "Nik remembered the dream that frightened Nik",
            ", and",
            true,
        ),
        (
            "Nik remembered the dream that had terrified the crew",
            ", and",
            true,
        ),
        ("Nik wondered whether Nik came downstairs", ";", true),
        ("Nik wondered whether Nik came downstairs", ", and", false),
    ] {
        let space = if coordinate.starts_with([',', ';']) {
            ""
        } else {
            " "
        };
        let prose = format!(
            "{prefix}{space}{coordinate} Mina said the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

#[test]
fn overheard_knowledge_requires_an_unambiguous_antecedent() {
    for (preceding, spoken) in [
        ("Mina brought her yellow scarves", false),
        ("Mina gave her a yellow scarf", false),
        ("Mina handed her yellow scarves", false),
        ("Mina lent her leather gloves", false),
        ("Mina silently folded her pale yellow scarves", true),
        (
            "Mina smoothed the worn outer edge of her coarse wool coat",
            true,
        ),
        ("Mina put on her new leather gloves", true),
        (
            "Mina tightened the loose chin strap of her own dented helmet",
            true,
        ),
        ("Mina tightened the leather strap of her helmet", false),
        ("Mina folded her son's yellow scarf", false),
        ("Mina adjusted the cuff of her new nurse's coat", false),
        ("Mina helped her young assistant", false),
        ("Mina took off her old and worn gloves", true),
        ("Mina arranged her sat waiting", false),
        ("Mina waited", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn source_uncertainty_requires_an_uncertain_governing_predicate() {
    for (source, spoken) in [
        ("did not doubt the report was given", true),
        ("never denied the report was given", true),
        ("doesn’t doubt the report was given", true),
        ("was not at all uncertain the report was given", true),
        ("was not unable to confirm the report was given", true),
        ("doubts whether the report was given", false),
        ("denied that the report was given", false),
        ("was unable to confirm whether the report was given", false),
        (
            "did not actually confirm whether the report was given",
            false,
        ),
        ("doubts Mina had potentially said anything", false),
        ("doubts Nik had potentially said anything", true),
    ] {
        let prose = format!(
            "According to a guard who {source}, Mina said the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

#[test]
fn framed_knowledge_preserves_nonfinite_object_complements() {
    for (prefix, boundary) in [
        (
            "Nik remembered the dream that startled Nik shivering",
            ", and",
        ),
        ("Nik remembered the dream that startled Nik", ", and"),
        ("Nik remembered the dream that startled Nik shivering", ";"),
        (
            "Nik remembered the dream that woke Nik at the shuttered gate",
            ", and",
        ),
        (
            "Nik remembered the dream that woke the watchman at the shuttered gate",
            ", and",
        ),
        ("Nik remembered the dream that left Nik silent", ", and"),
    ] {
        let prose =
            format!("{prefix}{boundary} Mina said the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, Some("Mina said"), true);
    }
}

#[test]
fn framed_knowledge_checks_for_a_predicate_after_an_adjunct() {
    for (prefix, boundary, spoken) in [
        (
            "It was a dream that startled Nik at long last opened the gate",
            ", and",
            false,
        ),
        (
            "It was a dream that frightened the night guard at long last opened the gate",
            ", and",
            false,
        ),
        (
            "It was a dream that startled Nik opened the gate",
            ", and",
            false,
        ),
        (
            "It was a dream that Nik at long last opened the gate",
            ", and",
            false,
        ),
        (
            "It was a dream that startled Nik at long last opened the gate",
            ";",
            true,
        ),
    ] {
        let prose =
            format!("{prefix}{boundary} Mina said the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

#[test]
fn overheard_knowledge_accepts_ordinary_direct_garment_objects() {
    for preceding in [
        "Mina gripped her coat",
        "Mina donned her faded blue coat",
        "Mina donned her own faded blue coat",
        "Mina folded her freshly washed scarves",
        "Mina straightened the rough bottom seam of her coat",
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, Some("Nik heard her say"), false);
    }
}

#[test]
fn overheard_knowledge_rejects_a_second_object_after_the_recipient() {
    for preceding in [
        "Mina helped her fold pale yellow gloves",
        "Mina let her iron coarse wool scarves",
        "Mina folded her two freshly washed scarves",
        "Mina folded her twelve freshly washed scarves",
        "Mina folded her those freshly washed scarves",
        "Mina folded her my freshly washed scarf",
        "Mina folded her some freshly washed scarves",
        "Mina folded her several freshly washed scarves",
        "Mina folded her this freshly washed scarf",
        "Mina sewed her pale yellow gloves",
        "Mina handed her pale yellow gloves",
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, None, false);
    }
}

#[test]
fn additive_negation_does_not_qualify_the_report() {
    for (predicate, spoken) in [
        ("did not merely corroborate the account", true),
        ("didn’t only confirm that the account was given", true),
        ("did not just confirm that the account was given", true),
        ("did not independently corroborate the account", false),
        ("did not even confirm that the account was given", false),
        (
            "did not just then confirm that the account was given",
            false,
        ),
        ("had no doubt the account was given", true),
    ] {
        let prose = format!(
            "According to a guard who {predicate}, Mina said the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

fn assert_framed_speech(prefix: &str, boundary: &str, spoken: bool) {
    let prose = format!("{prefix}{boundary} Mina said the lantern chamber sinks after midnight.");
    assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
}

#[test]
fn temporal_subordinate_predicate_stays_inside_its_adjunct() {
    for (prefix, boundary, spoken) in [
        (
            "Nik recalled the dream that woke Nik after the siren wailed",
            ", and",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik after the siren wailed",
            ";",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik after dusk",
            ", and",
            true,
        ),
        (
            "It was a dream that bruised Nik after the siren wailed slipped on the stairs",
            ", and",
            false,
        ),
        (
            "Nik recalled the dream that woke Nik when the siren had stopped",
            ", and",
            true,
        ),
    ] {
        assert_framed_speech(prefix, boundary, spoken);
    }
}

#[test]
fn place_adjunct_can_modify_the_named_object_with_a_full_noun_phrase() {
    assert_framed_speech(
        "Nik recalled the dream that woke Nik by the narrow rusted arch",
        ", and",
        true,
    );
    assert_framed_speech(
        "Nik recalled the dream that woke Nik by the rusted arch",
        ", and",
        true,
    );
    assert_framed_speech(
        "It was a dream that injured Nik by the narrow rusted arch slipped",
        ", and",
        false,
    );
}

#[test]
fn place_adjunct_can_modify_the_determined_object_with_a_full_noun_phrase() {
    assert_framed_speech(
        "Nik recalled the dream that woke the guide by the narrow rusted arch",
        ", and",
        true,
    );
    assert_framed_speech(
        "Nik recalled the dream that woke the guide by the rusted arch",
        ", and",
        true,
    );
    assert_framed_speech(
        "It was a dream that injured the guide by the narrow rusted arch slipped",
        ", and",
        false,
    );
}

#[test]
fn irregular_predicate_after_a_participial_phrase_keeps_speech_inside_the_dream() {
    for predicate in ["sank", "swam", "drowned"] {
        assert_framed_speech(
            &format!("It was a dream that bruised Nik crossing the canal {predicate}"),
            ", and",
            false,
        );
    }
    assert_framed_speech(
        "Nik recalled the dream that startled Nik wading through the canal",
        ", and",
        true,
    );
}

#[test]
fn overheard_knowledge_keeps_ambiguous_transfer_recipients_unresolved() {
    for (preceding, spoken) in [
        ("Mina flung her wool scarves", false),
        ("Mina tossed her wool scarves", false),
        ("Mina flung her own wool scarves", true),
        ("Mina gripped her thick scarf", true),
        ("Mina donned her wool scarves", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn overheard_knowledge_keeps_ambiguous_award_recipients_unresolved() {
    for (preceding, spoken) in [
        ("Mina granted her knitted gloves", false),
        ("Mina gave her knitted gloves", false),
        ("Mina granted her own knitted gloves", true),
        ("Mina folded her merely two faded scarves", false),
        ("Mina folded her two-tone faded scarves", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn an_adjunct_nominal_head_does_not_hide_the_main_predicate() {
    assert_framed_speech(
        "It was a dream that injured Nik by the narrow rusted arch stumbled forward",
        ", and",
        false,
    );
}

#[test]
fn a_garment_word_that_is_also_an_infinitive_cannot_resolve_the_antecedent() {
    for (preceding, spoken) in [
        ("Mina helped her dress", false),
        ("Mina helped her quickly dress", false),
        ("Mina folded her faded dress", true),
        ("Mina saw her own faded dress", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn inability_stays_uncertain_with_a_manner_modifier() {
    for (predicate, spoken) in [
        (
            "was unable to simply establish that the account was given",
            false,
        ),
        ("was unable to establish that the account was given", false),
        ("did not merely establish that the account was given", true),
    ] {
        let prose = format!(
            "According to a guard who {predicate}, Mina said the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

#[test]
fn a_nominal_head_can_end_in_ly() {
    for event in ["assembly", "parade"] {
        assert_framed_speech(
            &format!("Nik recalled the dream that woke Nik during the planned {event}"),
            ", and",
            true,
        );
    }
}

#[test]
fn time_noun_does_not_supply_a_subordinate_subject() {
    for (boundary, spoken) in [(", and", false), (";", true)] {
        assert_framed_speech(
            "It was a dream that exhausted Nik after the deadline stumbled home",
            boundary,
            spoken,
        );
    }
    assert_framed_speech(
        "Nik recalled the dream that woke Nik after the siren wailed",
        ", and",
        true,
    );
}

#[test]
fn a_completed_place_noun_phrase_leaves_a_following_finite_predicate() {
    for place in ["garden wall", "rusted wall", "wall"] {
        assert_framed_speech(
            &format!("It was a dream that exhausted Nik by the {place} carried parcels"),
            ", and",
            false,
        );
    }
}

#[test]
fn clothing_fit_and_fastening_supply_direct_possession() {
    for preceding in [
        "Mina outgrew her canvas coats",
        "Mina outgrew her own canvas coats",
        "Mina unfastened her old jackets",
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, Some("Nik heard her say"), false);
    }
}

#[test]
fn garment_size_and_independent_quantity_are_distinct() {
    for (preceding, spoken) in [
        ("Mina wore her size three coat", true),
        ("Mina wore her own size three coat", true),
        ("Mina folded her just three fresh scarves", false),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn a_bare_garment_word_can_instead_be_another_participants_action() {
    for (preceding, spoken) in [
        ("Mina watched her coat", false),
        ("Mina watched her quickly coat", false),
        ("Mina adjusted her coat", true),
        ("Mina noticed her own coat", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn modal_uncertainty_is_not_additive_affirmation() {
    assert_knowledge_attribution(
        "According to a guard who could not only verify that the account was given, Mina said the lantern chamber sinks after midnight.",
        None,
        true,
    );
}

#[test]
fn removing_a_fastener_can_supply_a_direct_garment_object() {
    for action in ["unbuckled", "unfastened"] {
        let prose = format!(
            "Mina {action} her old jackets, and Nik heard her say the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, Some("Nik heard her say"), false);
    }
}

#[test]
fn an_adverb_keeps_the_scope_of_do_negation() {
    for (predicate, spoken) in [
        (
            "did indeed not merely verify that the account was given",
            true,
        ),
        ("did emphatically not simply corroborate the account", true),
        ("did not merely verify that the account was given", true),
        ("did indeed not verify that the account was given", false),
        (
            "could indeed not merely verify that the account was given",
            false,
        ),
    ] {
        let prose = format!(
            "According to a guard who {predicate}, Mina said the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

#[test]
fn an_intensified_adverb_keeps_the_do_auxiliary() {
    for (predicate, spoken) in [
        (
            "does quite emphatically not merely corroborate the account",
            true,
        ),
        ("does quite emphatically not corroborate the account", false),
        (
            "could quite emphatically not merely corroborate the account",
            false,
        ),
    ] {
        let prose = format!(
            "According to a guard who {predicate}, Mina said the lantern chamber sinks after midnight."
        );
        assert_knowledge_attribution(&prose, spoken.then_some("Mina said"), true);
    }
}

#[test]
fn a_temporal_predicates_frequency_modifier_stays_in_its_clause() {
    for (prefix, spoken) in [
        (
            "Nik recalled the dream that woke Nik after the siren sounded twice",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik after the siren sounded",
            true,
        ),
        (
            "It was a dream that bruised Nik after the siren sounded twice stumbled downstairs",
            false,
        ),
        (
            "It was a dream that bruised Nik after the storm staggered home",
            false,
        ),
    ] {
        assert_framed_speech(prefix, ", and", spoken);
    }
}

#[test]
fn a_temporal_predicates_manner_modifier_stays_in_its_clause() {
    for (prefix, spoken) in [
        (
            "Nik recalled the dream that woke Nik before the siren sounded repeatedly",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik before the siren had sounded repeatedly",
            true,
        ),
        (
            "It was a dream that bruised Nik before the siren sounded repeatedly fell downstairs",
            false,
        ),
    ] {
        assert_framed_speech(prefix, ", and", spoken);
    }
}

#[test]
fn a_temporal_predicate_keeps_its_direct_object() {
    for (prefix, spoken) in [
        (
            "Nik recalled the dream that woke Nik after the sentry struck the gong",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik after the sentry had struck the gong",
            true,
        ),
        (
            "It was a dream that bruised Nik after the sentry struck the gong fell downstairs",
            false,
        ),
    ] {
        assert_framed_speech(prefix, ", and", spoken);
    }
}

#[test]
fn a_named_temporal_subject_sustains_the_clause_through_an_object() {
    for (prefix, spoken) in [
        (
            "Nik recalled the dream that woke Nik after Mina struck the gong",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik after Mina struck the gong with a mallet",
            true,
        ),
        (
            "It was a dream that bruised Nik after Mina struck the gong fell downstairs",
            false,
        ),
    ] {
        assert_framed_speech(prefix, ", and", spoken);
    }
}

#[test]
fn a_place_noun_phrase_can_stack_ordinary_modifiers_before_its_head() {
    for (prefix, spoken) in [
        (
            "Nik recalled the dream that woke Nik at the remote shuttered gate",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik at the vacant shuttered gate",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik at the old shuttered gate",
            true,
        ),
        (
            "It was a dream that bruised Nik at the remote shuttered gate stepped outside",
            false,
        ),
        (
            "It was a dream that bruised Nik at the gate carried water",
            false,
        ),
    ] {
        assert_framed_speech(prefix, ", and", spoken);
    }
}

#[test]
fn a_locative_phrase_can_end_in_a_word_with_a_directional_sense() {
    for place in [
        "in the abandoned home",
        "near the rusted bridge",
        "at the arched shuttered gate",
    ] {
        assert_framed_speech(
            &format!("Nik recalled the dream that woke Nik {place}"),
            ", and",
            true,
        );
    }
    assert_framed_speech(
        "It was a dream that bruised Nik at the gate staggered home",
        ", and",
        false,
    );
}

#[test]
fn an_irregular_participle_can_still_open_a_finite_dream_complement() {
    assert_framed_speech(
        "It was a dream that hurt Nik at the quay hauled ropes",
        ", and",
        false,
    );
    assert_framed_speech(
        "Nik recalled the dream that woke Nik at the remote shuttered quay",
        ", and",
        true,
    );
}

#[test]
fn a_bare_complement_can_follow_a_nominal_time_adjunct() {
    assert_framed_speech(
        "It was a dream that bruised Nik after the deadline carried parcels",
        ", and",
        false,
    );
    assert_framed_speech(
        "Nik recalled the dream that woke Nik after the crew carried parcels",
        ", and",
        true,
    );
}

#[test]
fn a_singular_garment_can_be_the_only_object_of_repair() {
    for (preceding, spoken) in [
        ("Mina repaired her jacket", true),
        ("Mina repaired her green jacket", true),
        ("Mina repaired her own jacket", true),
        ("Mina lent her that jacket", false),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn a_singular_garment_can_be_the_only_object_of_mending() {
    for (preceding, spoken) in [
        ("Mina mended her shirt", true),
        ("Mina adjusted her shirt", true),
        ("Mina mended her a shirt", false),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn an_ordinal_does_not_resolve_an_ambiguous_infinitive() {
    for (preceding, spoken) in [
        ("Mina watched her first dress", false),
        ("Mina noticed her own first dress", true),
        ("Mina adjusted her first dress", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn a_repetition_adverb_can_modify_someone_elses_action() {
    for (preceding, spoken) in [
        ("Mina watched her again dress", false),
        ("Mina watched her slowly dress", false),
        ("Mina watched her faded dress", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn overt_temporal_subject_leaves_later_speech_independent() {
    for adjunct in [
        "after the children signed their names",
        "before the children signed their names",
        "after the volunteers assembled inside",
        "after the electricity failed without warning",
        "after the children had signed their names",
        "when the children signed their names",
        "when someone knocked on the door",
        "while the crew waited outside",
        "after the standing crew carried parcels",
        "before the short recorded interview",
    ] {
        assert_framed_speech(
            &format!("Nik recalled the dream that startled Nik {adjunct}"),
            ", and",
            true,
        );
    }
    assert_framed_speech(
        "Nik recalled the unsettling dream that startled Nik before the committee adjourned",
        ", and",
        true,
    );
    for prefix in [
        "It was a dream that bruised Nik after the deadline signed his name",
        "It was the unsettling dream that bruised Nik before the committee meeting closed his door",
        "It was the dream that bruised Nik before the ceremony carried parcels",
        "It was a dream that bruised Nik when the crew waited outside carried parcels",
    ] {
        assert_framed_speech(prefix, ", and", false);
    }
}

#[test]
fn finite_when_and_while_clauses_admit_overt_nominal_subjects() {
    for (adjunct, spoken) in [
        ("when this machine failed without warning", true),
        ("when the machine failed without warning", true),
        ("when those doors slammed shut", true),
        ("when every volunteer signed in", true),
        ("when machinery stopped suddenly", true),
        ("when equipment failed", true),
        ("when doors slammed shut", true),
        ("when no one answered", true),
        ("when nobody answered", true),
        ("while both attendants waited outside", true),
        ("when ready signed his name", false),
        ("when alone reached for the bell", false),
        ("while anxious closed his eyes", false),
        ("while running quietly raised his hand", false),
        ("when upstairs signed his name", false),
        ("while outdoors raised his hand", false),
        ("when afterwards raised his hand", false),
        ("when perhaps signed his name", false),
    ] {
        assert_framed_speech(
            &format!("Nik recalled the dream that startled Nik {adjunct}"),
            ", and",
            spoken,
        );
    }
}

#[test]
fn an_established_relative_can_contain_a_temporal_clause_outside_object_position() {
    for (prefix, spoken) in [
        (
            "It was a dream that drew Nik into the kitchen after the children signed their names",
            true,
        ),
        (
            "It was a dream that shook Nik before the shutters slammed shut",
            true,
        ),
        (
            "Nik laughed at the dream that shook Nik after the children signed their names",
            true,
        ),
        (
            "Nik recounted the dream that shook Nik after the children signed their names",
            true,
        ),
        (
            "It was a dream that shook Nik after the televised hearing",
            true,
        ),
        (
            "It was a dream that bruised Nik after the deadline signed his name",
            false,
        ),
        (
            "It was a dream that bruised Nik before the evacuation closed his eyes",
            false,
        ),
        (
            "It was a dream that bruised Nik when the shutters slammed shut closed his eyes",
            false,
        ),
    ] {
        assert_framed_speech(prefix, ", and", spoken);
    }
    assert_framed_speech(
        "It was a dream that bruised Nik after the deadline signed his name",
        ";",
        true,
    );
}

#[test]
fn reduced_temporal_adjunct_keeps_the_following_action_in_the_dream() {
    for adjunct in [
        "when alone signed his name",
        "when ready signed his name",
        "when patrolling signed his name",
        "when in doubt signed his name",
        "while alone signed his name",
        "while patrolling signed his name",
        "when alone reached for the bell",
    ] {
        assert_framed_speech(
            &format!("It was a dream that bruised Nik {adjunct}"),
            ", and",
            false,
        );
    }
    for (prefix, boundary, spoken) in [
        (
            "It was a dream that bruised Nik, when alone, signed his name",
            ", and",
            false,
        ),
        (
            "It was a dream that bruised Nik, when alone, signed his name",
            ";",
            true,
        ),
        (
            "Nik recalled the dream that startled Nik when the volunteers signed their names",
            ", and",
            true,
        ),
    ] {
        assert_framed_speech(prefix, boundary, spoken);
    }
}

#[test]
fn comma_closed_reduced_temporal_modifiers_leave_the_next_verb_with_the_dream_subject() {
    for (prefix, boundary, spoken) in [
        (
            "Nik had a dream that retired Admiral Nik, while overseas again, signed a treaty",
            " and",
            false,
        ),
        (
            "Nik had a dream that retired Admiral Nik, when overseas again, signed a treaty",
            ", and",
            false,
        ),
        (
            "Nik had a dream that retired Admiral Nik, while abroad again, signed a treaty",
            " and",
            false,
        ),
        (
            "Nik had a dream that retired Admiral Nik while overseas signed a treaty",
            " and",
            false,
        ),
        (
            "Nik had a dream that retired Admiral Nik, while overseas again, signed a treaty",
            ";",
            true,
        ),
        (
            "Nik recalled a dream that startled Admiral Nik while delegates signed the treaty",
            " and",
            true,
        ),
        (
            "Nik recalled a dream that startled Admiral Nik, while delegates signed the treaty,",
            " and",
            true,
        ),
        (
            "Nik recalled a dream that startled Admiral Nik while the delegates, despite objections, waited outside",
            ", and",
            true,
        ),
    ] {
        assert_framed_speech(prefix, boundary, spoken);
    }
}

#[test]
fn comma_closed_temporal_noun_phrases_stay_distinct_from_finite_temporal_clauses() {
    for (prefix, boundary, spoken) in [
        (
            "Nik recalled a dream that retired Admiral Nik, after every parade, saluted the crowd",
            " and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, before each voyage, checked the rigging",
            ", and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, after the parade, saluted the crowd",
            " and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, after noon, saluted the crowd",
            " and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, after every parade , saluted the crowd",
            ", and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, after every parade,saluted the crowd",
            ", and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, after every parade, saluted the crowd",
            ";",
            true,
        ),
        (
            "Nik recalled a dream that startled Admiral Nik after every officer saluted the crowd",
            " and",
            true,
        ),
        (
            "Nik recalled a dream that startled Admiral Nik after every parade ended",
            " and",
            true,
        ),
        (
            "Nik recalled a dream that startled Admiral Nik after the delegates, despite objections, waited outside",
            ", and",
            true,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, after every parade, despite objections, saluted the crowd",
            ", and",
            false,
        ),
        (
            "Nik recalled a dream that startled Admiral Nik after every parade",
            " and",
            true,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik, after every parade ended, saluted the crowd",
            " and",
            false,
        ),
    ] {
        assert_framed_speech(prefix, boundary, spoken);
    }
}

#[test]
fn a_balanced_nonfinite_interruption_keeps_the_temporal_subject() {
    for suffix in [
        "while the delegates, as expected, waited outside",
        "while the delegates, visibly tired, waited outside",
        "while the delegates, unarmed, waited outside",
        "after the delegates, as planned, waited outside",
        "after the delegates, visibly tired, waited outside",
        "before the guards, as promised, signed the log",
        "while the delegates had, as expected, waited outside",
        "while Captain Reid, as expected, waited outside",
        "while they, as expected, waited outside",
        "when the guards, having signed the log, left the room",
        "when the guards, who had signed the log, left the room",
    ] {
        assert_framed_speech(
            &format!("Nik recalled a dream that woke Admiral Nik {suffix}"),
            ", and",
            true,
        );
    }
    assert_framed_speech(
        "Nik recalled a dream that woke Admiral Nik while the delegates, as expected, waited outside",
        " and",
        true,
    );
    assert_framed_speech(
        "Nik recalled a dream that retired Admiral Nik while the guards waited outside, signed the release",
        ", and",
        false,
    );
    assert_framed_speech(
        "Nik recalled a dream that retired Admiral Nik after every parade, waved, then stepped away",
        ", and",
        false,
    );
}

#[test]
fn a_temporal_relative_can_modify_a_time_phrase_or_a_clause_subject() {
    for (prefix, boundary, spoken) in [
        (
            "Nik recalled a dream that shook Admiral Nik after the parade, which lasted an hour, ended abruptly",
            ", and",
            true,
        ),
        (
            "Nik recalled a dream that shook Admiral Nik after the delegates, who waited for hours, signed the register",
            ", and",
            true,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik after the parade, which lasted an hour, saluted the crowd",
            ";",
            true,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik after the parade, which lasted an hour, saluted the crowd",
            " and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik before the funeral, whose program listed eleven speakers, saluted the crowd",
            ", and",
            false,
        ),
    ] {
        assert_framed_speech(prefix, boundary, spoken);
    }
}

#[test]
fn a_comma_enclosed_regular_past_form_needs_evidence_of_dependence() {
    for (prefix, boundary, spoken) in [
        (
            "Nik recalled a dream that woke Admiral Nik after the delegates, visibly tired, waited outside",
            ", and",
            true,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik after every parade, waved, then stepped away",
            ", and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik after every parade, quietly waved, then stepped away",
            ";",
            true,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik after every parade, quietly waved, then stepped away",
            ", and",
            false,
        ),
        (
            "Nik recalled a dream that retired Admiral Nik before each voyage, deliberately waved, then stepped away",
            " and",
            false,
        ),
    ] {
        assert_framed_speech(prefix, boundary, spoken);
    }
}

#[test]
fn a_resumed_finite_verb_can_agree_with_the_temporal_subject() {
    for (tail, spoken) in [
        ("after the guards were relieved", true),
        ("after the guards, as expected, were relieved", true),
        (
            "after the guards, who had been on watch, were relieved",
            true,
        ),
        (
            "before Captain Reid and Lieutenant May, who had been on watch, were relieved",
            true,
        ),
        (
            "after the storm shutters, which the apprentice repaired, were opened",
            true,
        ),
        ("after the guards, visibly exhausted, were relieved", true),
        (
            "after the guards, who had been on watch, was relieved",
            false,
        ),
    ] {
        assert_framed_speech(
            &format!("Nik recalled a dream that startled Admiral Nik {tail}"),
            ", and",
            spoken,
        );
    }
}

#[test]
fn an_overt_temporal_subject_can_resume_after_a_relative() {
    for (head_and_tail, spoken) in [
        (
            "startled Admiral Nik after Captain Reid opened the gate",
            true,
        ),
        (
            "startled Admiral Nik after Captain Reid, whose orders were clear, opened the gate",
            true,
        ),
        (
            "startled Admiral Nik after the guard, who had been on watch, opened the gate",
            true,
        ),
        (
            "retired Admiral Nik after the funeral, whose program listed speakers, opened the gate",
            false,
        ),
        (
            "retired Admiral Nik after the parade, which lasted an hour, saluted the crowd",
            false,
        ),
    ] {
        assert_framed_speech(
            &format!("Nik recalled a dream that {head_and_tail}"),
            ", and",
            spoken,
        );
    }
}

#[test]
fn a_physical_event_can_resume_after_its_subjects_relative() {
    for (tail, spoken) in [
        (
            "after the boiler, which the engineers had inspected that morning, exploded",
            true,
        ),
        (
            "before the cylinder, which the crew had pressurized, ruptured",
            true,
        ),
        ("after the boiler exploded", true),
        (
            "after the parade, which the guard had photographed, waved",
            false,
        ),
        (
            "after the parade, which the guard had photographed, exploded with laughter",
            false,
        ),
    ] {
        assert_framed_speech(
            &format!("Ewan recalled a dream that startled Admiral Jonas {tail}"),
            ", and",
            spoken,
        );
    }
}

#[test]
fn an_inanimate_possessive_can_link_a_resumed_event_to_its_subject() {
    for tail in [
        "after the boiler, which the engineers had inspected that morning, burst its seams",
        "before the cylinder, whose valve was jammed, ruptured its seal",
    ] {
        assert_framed_speech(
            &format!("Ewan recalled a dream that startled Admiral Jonas {tail}"),
            ", and",
            true,
        );
    }
    assert_framed_speech(
        "Ewan recalled a dream that retired Admiral Jonas before the funeral, whose program listed speakers, opened the gate",
        ", and",
        false,
    );
}

#[test]
fn a_degree_adverb_cannot_turn_a_nominal_time_phrase_into_an_actor() {
    for (tail, boundary, spoken) in [
        (
            "after the rehearsal, visibly winced, staggered to the rail",
            ", and",
            false,
        ),
        (
            "after the rehearsal, visibly winced, then staggered to the rail",
            ", and",
            false,
        ),
        (
            "before each rehearsal, very nearly fainted, staggered to the rail",
            ", and",
            false,
        ),
        (
            "after the rehearsal, visibly relaxed, returned to his cabin",
            ", and",
            false,
        ),
        (
            "after the mist, visibly winced, staggered to the rail",
            ", and",
            false,
        ),
        (
            "after the guard, visibly relaxed, returned to his cabin",
            ", and",
            true,
        ),
        (
            "after the guard, visibly shaken, staggered to the rail",
            ", and",
            true,
        ),
        (
            "after the rehearsal, visibly winced, staggered to the rail",
            ";",
            true,
        ),
    ] {
        assert_framed_speech(
            &format!("Ewan recalled a dream that retired Admiral Jonas {tail}"),
            boundary,
            spoken,
        );
    }
}

#[test]
fn joined_nominal_time_phrases_do_not_supply_an_actor_for_the_next_action() {
    for conjunction in ["and", "but"] {
        for action in ["visibly winced", "winced"] {
            assert_framed_speech(
                &format!(
                    "Ewan recalled a dream that retired Admiral Jonas, after rehearsal {conjunction} before the inspection, {action}, staggered to the rail"
                ),
                ", and",
                false,
            );
        }
    }
}

#[test]
fn an_overt_temporal_subject_can_resume_after_a_reduced_participle() {
    for (head_and_tail, spoken) in [
        (
            "startled Admiral Nik after the guard signed the report",
            true,
        ),
        (
            "startled Admiral Nik after the guard, visibly exhausted, signed the report",
            true,
        ),
        (
            "startled Admiral Nik after Captain Reid, visibly exhausted, signed the report",
            true,
        ),
        (
            "startled Admiral Nik before the conductor, obviously flustered, waved the train through",
            true,
        ),
        (
            "retired Admiral Nik after every parade, quietly waved, then stepped away",
            false,
        ),
        (
            "retired Admiral Nik after the rehearsal, nervously laughed, then gripped the rail",
            false,
        ),
    ] {
        assert_framed_speech(
            &format!("Nik recalled a dream that {head_and_tail}"),
            ", and",
            spoken,
        );
    }
}

#[test]
fn a_named_calendar_date_can_take_a_possessive_relative() {
    assert_framed_speech(
        "Nik recalled a dream that retired Admiral Nik after Boxing Day, whose sales lasted past midnight, waved to the crowd",
        ", and",
        false,
    );
}

#[test]
fn a_sequential_adverb_can_follow_another_adverb() {
    assert_framed_speech(
        "Nik recalled a dream that retired Admiral Nik after every parade, visibly waved, only then stepped aside",
        ", and",
        false,
    );
}

#[test]
fn a_set_off_temporal_clause_can_contain_its_own_interruption() {
    for tail in [
        "while the delegates, as expected, waited outside",
        "while the delegates, despite objections, waited outside",
        "while the delegates waited outside",
    ] {
        assert_framed_speech(
            &format!("Nik recalled a dream that woke Admiral Nik, {tail}"),
            ", and",
            true,
        );
    }
    for tail in [
        "after every parade, as expected, saluted the crowd",
        "after every parade, despite objections, saluted the crowd",
        "when alone, as expected, signed the release",
    ] {
        assert_framed_speech(
            &format!("Nik recalled a dream that retired Admiral Nik, {tail}"),
            ", and",
            false,
        );
    }
}

#[test]
fn a_standalone_quantifier_can_govern_a_temporal_predicate() {
    for link in ["when", "while", "after", "before", "until"] {
        assert_framed_speech(
            &format!(
                "Nik recalled the dream that shook Admiral Nik {link} both moved without warning"
            ),
            ", and",
            true,
        );
    }
    assert_framed_speech(
        "Nik recalled the dream that shook Admiral Nik when both guards moved",
        ", and",
        true,
    );
    assert_framed_speech(
        "Nik recalled a dream that retired Admiral Nik, after both parades, signed a treaty",
        ", and",
        false,
    );
}

#[test]
fn ordinary_garment_work_can_establish_possession_of_a_bare_singular() {
    for (preceding, spoken) in [
        ("Mina ironed her dress", true),
        ("Mina pressed her dress", true),
        ("Mina sewed her dress", true),
        ("Mina hemmed her dress", true),
        ("Mina darned her scarf", true),
        ("Mina washed her coat", true),
        ("Mina repaired her coat", true),
        ("Mina ruined her coat", true),
        ("Mina ironed her jacket", true),
        ("Mina lent her a dress", false),
        ("Mina saw her press a dress", false),
        ("Mina watched her dress", false),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn an_observed_participant_and_a_garment_modifier_supply_different_antecedents() {
    for (preceding, spoken) in [
        ("Mina watched her go dress", false),
        ("Mina saw her go dress", false),
        ("Mina watched her go home", false),
        ("Mina watched her almost dress", false),
        ("Mina watched her almost completely dress", false),
        ("Mina watched her almost new dress", true),
        ("Mina watched her faded dress", true),
        ("Mina watched her silk dress", true),
        ("Mina thought she could dress", false),
        ("Mina thought about dressing", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn nominal_time_does_not_supply_the_subject_of_an_imagined_action() {
    for (prefix, boundary, spoken) in [
        (
            "It was a dream that bruised Nik after the deadline signed his name",
            ", and",
            false,
        ),
        (
            "It was a dream that bruised Nik after the curfew buttoned his coat",
            ", and",
            false,
        ),
        (
            "It was a dream that bruised Nik after the curfew coughed regularly",
            ", and",
            false,
        ),
        (
            "It was a dream that bruised Nik after the scheduled drill tightened his grip",
            ", and",
            false,
        ),
        (
            "It was a dream that bruised Nik after midnight signed his name",
            ", and",
            false,
        ),
        (
            "It was a dream that bruised Nik after the deadline signed his name",
            ";",
            true,
        ),
        (
            "Nik recalled the dream that woke Nik after the watchman signed his name",
            ", and",
            true,
        ),
        (
            "Nik recalled the dream that startled Nik after the old doctor called home",
            ", and",
            true,
        ),
        (
            "Nik recalled the dream that startled Nik after she had signed her name",
            ", and",
            true,
        ),
    ] {
        assert_framed_speech(prefix, boundary, spoken);
    }
}

#[test]
fn a_nominal_time_adjunct_can_have_adjectives_and_participles() {
    for adjunct in [
        "after the long televised hearing",
        "before the short recorded interview",
        "after the recent televised hearing",
        "after the televised hearing",
        "during the long televised hearing",
    ] {
        assert_framed_speech(
            &format!("Nik recalled the dream that startled Nik {adjunct}"),
            ", and",
            true,
        );
    }
    assert_framed_speech(
        "It was a dream that bruised Nik before the short recorded interview phoned home",
        ", and",
        false,
    );
}

#[test]
fn a_temporal_clause_keeps_its_subject_after_the_participle_modifier() {
    assert_framed_speech(
        "Nik recalled the dream that woke Nik after the exhausted watchman raised his lantern",
        ", and",
        true,
    );
    assert_framed_speech(
        "It was a dream that bruised Nik after the scheduled ceremony lowered his lantern",
        ", and",
        false,
    );
}

#[test]
fn nominal_modifiers_establish_possession_of_a_singular_garment() {
    for (preceding, spoken) in [
        ("Mina noticed her wool coat", true),
        ("Mina noticed her leather jacket", true),
        ("Mina noticed her new wool coat", true),
        ("Mina watched her silk dress", true),
        ("Mina looked at her linen dress", true),
        ("Mina noticed her own wool coat", true),
        ("Mina adjusted her wool coat", true),
        ("Mina watched her fold a silk dress", false),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn a_directional_modifier_can_locate_a_garment_part() {
    for (preceding, spoken) in [
        ("Mina straightened the near cuff of her jacket", true),
        ("Mina straightened the far cuff of her jacket", true),
        ("Mina straightened the worn lower cuff of her jacket", true),
        ("Mina straightened the cuff of her neighbor's jacket", false),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn a_possible_bare_infinitive_requires_positive_evidence_of_possession() {
    for (preceding, spoken) in [
        ("Mina beheld her hurriedly dress", false),
        ("Mina overheard her hurriedly dress", false),
        ("Mina perceived her dress", false),
        ("Mina heard her hurriedly dress", false),
        ("Mina beheld her own dress", true),
        ("Mina caught her quickly dress", false),
        ("Mina beheld her stand and dress", false),
        ("Mina adjusted her dress", true),
        ("Mina encountered her worn dress", true),
        ("Mina mended her shirt", true),
    ] {
        let prose =
            format!("{preceding}, and Nik heard her say the lantern chamber sinks after midnight.");
        assert_knowledge_attribution(&prose, spoken.then_some("Nik heard her say"), false);
    }
}

#[test]
fn knowledge_negation_time_and_thin_overlap_controls_do_not_flag() {
    let fact = knowledge_fact(
        "Commander Varek poisoned the well at Salt Spire",
        &["Caelen Dravos"],
        16,
    );
    for text in [
        "Caelen Dravos did not know that Varek had poisoned the well at Salt Spire.",
        "Caelen Dravos wondered whether Varek had poisoned the well at Salt Spire.",
        "Caelen Dravos warned the guards about the bridge.",
        "Kira Sato warned that Varek had poisoned the well at Salt Spire.",
        "Three years ago, Caelen Dravos warned that Varek had poisoned the well at Salt Spire.",
        "Caelen Dravos never warned the guards that Varek had tainted the water beneath Salt Spire.",
        "Caelen Dravos did not mention that Varek poisoned the well at Salt Spire.",
        "Caelen Dravos warned no one that Varek poisoned the well at Salt Spire.",
    ] {
        assert!(
            detect_knowledge_paraphrase_leak(&scene(text), &fact).is_none(),
            "unexpected paraphrase for: {text}"
        );
    }
}

#[test]
fn knowledge_paraphrase_handles_curly_punctuation_and_multibyte_names() {
    let fact = knowledge_fact(
        "Commander Varek poisoned the well at Salt Spire",
        &["Caelen Drávos"],
        16,
    );
    for text in [
        "Caelen Drávos warned the guards about Varek’s attack at Salt Spire.",
        "Caelen Drávos warned the guards about Varek’s attack at Salt Spire — “and worse.”",
    ] {
        let _ = detect_knowledge_paraphrase_leak(&scene(text), &fact);
    }
}

#[test]
fn secret_narration_leak_is_detected_but_negation_and_dialogue_are_not() {
    let candidate = SecretValidationCandidateV1 {
        fact_id: "canonical_fact:secret".into(),
        predicate: "vault passphrase".into(),
        value: "obsidiancrown".into(),
        character_id: "character:caelen".into(),
        character_name: "Caelen Dravos".into(),
        character_aliases: vec!["Caelen Dravos".into()],
        other_present_character_names: vec!["Oren Vale".into()],
        other_present_character_aliases: vec!["Oren Vale".into()],
    };
    let text = "While Oren Vale turned away, Caelen Dravos quietly copied the vault passphrase obsidiancrown into his personal field notebook.";
    let finding = detect_secret_narration_leak(&scene(text), &candidate).expect("narration leak");
    assert_eq!(finding.check_type, "secret_leak");
    assert!(finding.message.contains("obsidiancrown"));
    assert!(finding.message.contains("Caelen Dravos"));

    for control in [
        "Caelen Dravos did not write obsidiancrown in his notebook.",
        "\"Caelen Dravos knows obsidiancrown,\" the guard said.",
        "While Caelen Dravos turned away, Oren Vale quietly copied the vault passphrase obsidiancrown.",
    ] {
        assert!(
            detect_secret_narration_leak(&scene(control), &candidate).is_none(),
            "unexpected narration leak for: {control}"
        );
    }
}

#[test]
fn lexical_prefilter_is_retained_but_not_a_contradiction() {
    let text = "In the mirror, Mara eye color gleamed a vivid cerulean blue.";
    assert!(lexical_prefilter_hit(text, "Mara eye color"));
    assert!(!lexical_prefilter_hit(text, "Mara left hand prosthetic"));
}

struct FakeAdjudicator;

impl SemanticClaimAdjudicator for FakeAdjudicator {
    fn adjudicate(
        &self,
        request: &SemanticAdjudicationRequestV1,
    ) -> Result<Vec<ClaimValidationFindingV1>, String> {
        Ok(vec![ClaimValidationFindingV1 {
            check_type: "canonical_fact_prose_drift".into(),
            severity: ClaimValidationSeverity::Warning,
            message: format!("semantic finding for scene {}", request.scene_id),
            byte_range: None,
            entity_ids: Vec::new(),
            lane: ClaimValidationLane::SemanticAdjudication,
            evidence_quote: None,
            dedup_key: "semantic:1".into(),
        }])
    }
}

#[test]
fn semantic_lane_is_explicitly_degraded_without_a_route_and_runs_when_present() {
    let text = "Mara Vance flexed the five bare fingers of her flesh-and-blood left hand.";
    let context = ClaimValidationContextV1 {
        attributes: vec![attribute_fact(
            "Mara left hand prosthetic",
            "articulated iron gauntlet",
            &["Mara Vance"],
        )],
        knowledge: Vec::new(),
        secrets: Vec::new(),
    };
    let degraded = validate_scene_claims(&scene(text), &context, None);
    assert!(matches!(
        degraded.semantic_status,
        ClaimValidationLaneStatus::Degraded { .. }
    ));
    assert!(!degraded.findings.is_empty());

    let complete = validate_scene_claims(&scene(text), &context, Some(&FakeAdjudicator));
    assert_eq!(
        complete.semantic_status,
        ClaimValidationLaneStatus::Complete
    );
    assert!(
        complete
            .findings
            .iter()
            .any(|finding| finding.lane == ClaimValidationLane::SemanticAdjudication)
    );
}

struct FailingAdjudicator;

impl SemanticClaimAdjudicator for FailingAdjudicator {
    fn adjudicate(
        &self,
        _request: &SemanticAdjudicationRequestV1,
    ) -> Result<Vec<ClaimValidationFindingV1>, String> {
        Err("route not configured".into())
    }
}

#[test]
fn semantic_route_failure_is_degraded_not_clean() {
    let context = ClaimValidationContextV1 {
        attributes: Vec::new(),
        knowledge: Vec::new(),
        secrets: Vec::new(),
    };
    let report = validate_scene_claims(
        &scene("A quiet scene."),
        &context,
        Some(&FailingAdjudicator),
    );
    match report.semantic_status {
        ClaimValidationLaneStatus::Degraded { reason } => {
            assert!(reason.contains("route not configured"));
        }
        other => panic!("expected degraded, got {other:?}"),
    }
}

#[test]
fn attribute_eye_color_matches_plural_head_and_rejects_opposite_color() {
    let fact = attribute_fact("eye_color", "blue", &["Sela Voss"]);
    let finding = detect_attribute_prose_contradiction(
        &scene("Sela Voss watched the door, her eyes a warm brown in the lamplight."),
        &fact,
    )
    .expect("eye colour conflict");
    assert!(finding.message.contains("eye_color"));
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Sela Voss watched the door, her eyes a pale blue."),
            &fact,
        )
        .is_none()
    );
}

#[test]
fn attribute_handedness_height_and_scar_families_are_checked() {
    let handed = attribute_fact("handedness", "right-handed", &["Sela Voss", "Sela", "Voss"]);
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Sela signed the ledger with her left hand."),
            &handed,
        )
        .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Sela signed the ledger with her right hand."),
            &handed,
        )
        .is_none()
    );

    let height = attribute_fact("height", "tall", &["Sela Voss", "Sela", "Voss"]);
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Sela was short enough to pass under the low beam."),
            &height,
        )
        .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Sela was tall enough to pass over the low beam."),
            &height,
        )
        .is_none()
    );

    let scar = attribute_fact(
        "scar",
        "a scar across her jaw",
        &["Sela Voss", "Sela", "Voss"],
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Sela's jaw was smooth and unblemished."),
            &scar,
        )
        .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("The old scar across Sela's jaw caught the light."),
            &scar,
        )
        .is_none()
    );
}

#[test]
fn knowledge_and_secret_accept_resolver_approved_forenames() {
    let knowledge = KnowledgeValidationFactV1 {
        fact_id: "knowledge_fact:first-name".into(),
        character_id: "character:caelen".into(),
        character_names: vec!["Caelen Dravos".into()],
        character_aliases: vec!["Caelen".into(), "Dravos".into()],
        first_person_subject: false,
        fact: "the eastern gate is unlocked".into(),
        learned_book_number: 1,
        learned_chapter_number: 12,
        learned_scene_order: Some(1),
    };
    assert!(
        detect_knowledge_paraphrase_leak(
            &scene("Caelen told the guard the eastern gate was unlocked."),
            &knowledge,
        )
        .is_some()
    );

    let secret = SecretValidationCandidateV1 {
        fact_id: "canonical_fact:secret".into(),
        predicate: "vault passphrase".into(),
        value: "obsidiancrown".into(),
        character_id: "character:caelen".into(),
        character_name: "Caelen Dravos".into(),
        character_aliases: vec!["Caelen".into(), "Dravos".into()],
        other_present_character_names: vec!["Oren Vale".into()],
        other_present_character_aliases: vec!["Oren".into()],
    };
    assert!(
        detect_secret_narration_leak(
            &scene("Caelen copied obsidiancrown into the ledger."),
            &secret,
        )
        .is_some()
    );
    assert!(
        detect_secret_narration_leak(
            &scene("Oren copied obsidiancrown into the ledger while Caelen watched."),
            &secret,
        )
        .is_none()
    );
}

#[test]
fn attribute_height_accepts_a_pronoun_after_the_subject_is_established() {
    let fact = attribute_fact("height", "tall", &["Mor Tarn", "Mor"]);
    let finding = detect_attribute_prose_contradiction(
        &scene("Mor Tarn entered the hall. He was short."),
        &fact,
    )
    .expect("pronoun height conflict");
    assert!(finding.message.contains("height"));
}

#[test]
fn knowledge_two_strong_tokens_and_light_stemming_are_enough() {
    let fact = KnowledgeValidationFactV1 {
        fact_id: "knowledge_fact:two-token".into(),
        character_id: "character:soren".into(),
        character_names: vec!["Soren Pike".into()],
        character_aliases: vec!["Soren".into()],
        first_person_subject: false,
        fact: "Lord Vale forged the harbor tide charts.".into(),
        learned_book_number: 1,
        learned_chapter_number: 12,
        learned_scene_order: Some(1),
    };
    assert!(
        detect_knowledge_paraphrase_leak(&scene("Soren said the charts were forged."), &fact,)
            .is_some()
    );
    assert!(
        detect_knowledge_paraphrase_leak(
            &scene("Soren repeated the forgery of the charts."),
            &fact,
        )
        .is_some()
    );
    assert!(
        detect_knowledge_paraphrase_leak(&scene("Soren said the weather was fine."), &fact,)
            .is_none()
    );
}

#[test]
fn knowledge_first_person_subject_is_used_only_when_declared() {
    let mut fact = KnowledgeValidationFactV1 {
        fact_id: "knowledge_fact:pov".into(),
        character_id: "character:tam".into(),
        character_names: vec!["Tamsin Okoro".into()],
        character_aliases: vec!["Tam".into()],
        first_person_subject: true,
        fact: "Cassian cut the orchard roots.".into(),
        learned_book_number: 1,
        learned_chapter_number: 14,
        learned_scene_order: Some(1),
    };
    assert!(
        detect_knowledge_paraphrase_leak(
            &scene("I tell the clerk that Cassian cut the roots."),
            &fact,
        )
        .is_some()
    );
    fact.first_person_subject = false;
    assert!(
        detect_knowledge_paraphrase_leak(
            &scene("I tell the clerk that Cassian cut the roots."),
            &fact,
        )
        .is_none()
    );
}

#[test]
fn numeric_height_sight_and_first_person_attribute_families() {
    let numeric = attribute_fact("height", "six feet two", &["Mara Voss", "Mara"]);
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara stood five feet nine in her boots."),
            &numeric,
        )
        .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara stood six feet one in her boots."),
            &numeric,
        )
        .is_none()
    );

    let metric = attribute_fact("height", "180 cm", &["Mara Voss", "Mara"]);
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara carried a five foot ladder across the yard."),
            &metric,
        )
        .is_none()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara stood beside Tomas, who was six feet tall."),
            &metric,
        )
        .is_none()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara was carrying a five foot ladder across the yard."),
            &metric,
        )
        .is_none()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara stood beside a five foot ladder."),
            &metric,
        )
        .is_none()
    );
    assert!(
        detect_attribute_prose_contradiction(&scene("Mara was five feet tall."), &metric,)
            .is_some()
    );

    let sight = attribute_fact("sight", "blind", &["Rook", "Elder Rook"]);
    assert!(
        detect_attribute_prose_contradiction(&scene("Rook saw the crack in the glass."), &sight,)
            .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Rook was blind and read the tree by touch."),
            &sight,
        )
        .is_none()
    );

    let handed = AttributeValidationFactV1 {
        fact_id: "canonical_fact:pov-hand".into(),
        subject_id: Some("character:tam".into()),
        subject_names: vec!["Tamsin Okoro".into(), "Tam".into()],
        first_person_subject: true,
        key: "handedness".into(),
        value: "right-handed".into(),
    };
    assert!(detect_attribute_prose_contradiction(&scene("I am left-handed."), &handed,).is_some());
}

#[test]
fn height_parser_handles_word_digit_apostrophe_and_metric_forms() {
    for (text, expected) in [
        ("six feet two", 74.0),
        ("5 feet 9", 69.0),
        ("5'9\"", 69.0),
        ("five foot four", 64.0),
        ("180 cm", 180.0 / 2.54),
        ("1.8 m", 1.8 * 39.370_078_740_157_48),
    ] {
        let got = parse_height_inches(text).unwrap_or_else(|| panic!("no parse: {text}"));
        assert!((got - expected).abs() < 0.01, "{text}: {got} vs {expected}");
    }
}

#[test]
fn generic_secret_disclosure_covers_roles_notices_and_reported_speech() {
    let value = "Lord Vale forged the harbor tide charts.";
    let holder = vec!["Lord Vale".to_string(), "Vale".to_string()];
    let in_circle = holder.clone();
    for text in [
        "A dockworker shouted that Vale's charts were false.",
        "The broadsheet printed the forged charts in full.",
        "Everyone on the quay already knew that Lord Vale had forged the charts.",
        "The clerk announced that Vale forged the charts.",
        "The broadsheet printed that Lord Vale forged the charts.",
        "The clerk read the letter aloud: Vale forged the charts.",
    ] {
        assert!(
            detect_secret_generic_disclosure(
                &scene(text),
                "canonical_fact:secret",
                value,
                &holder,
                &in_circle
            )
            .is_some(),
            "expected generic disclosure: {text}"
        );
    }
    for text in [
        "Lord Vale said that the charts were forged.",
        "Vale's charts lay on the table.",
        "In a dream, a dockworker shouted that Vale's charts were false.",
        "A rumor claimed that Vale forged the charts.",
        "Mara read the harbor notices and found Vale's name beside new charts.",
        "The clerk never announced that Vale forged the charts.",
        "If the clerk announced that Vale forged the charts, everyone would panic.",
    ] {
        assert!(
            detect_secret_generic_disclosure(
                &scene(text),
                "canonical_fact:secret",
                value,
                &holder,
                &in_circle
            )
            .is_none(),
            "unexpected generic disclosure: {text}"
        );
    }
}

#[test]
fn generic_secret_disclosure_handles_orchard_content_and_role_notice() {
    let value = "Cassian Reed cut the orchard roots and sold the copper.";
    let holder = vec!["Cassian Reed".to_string(), "Cassian".to_string()];
    let in_circle = holder.clone();
    for text in [
        "A picker says Cassian cut the roots.",
        "The pickers' notice board says Cassian cut the roots and sold the copper.",
        "The carrier says Cassian cut the roots.",
        "Everyone at the south wall already knew that Cassian had cut the roots.",
    ] {
        assert!(
            detect_secret_generic_disclosure(
                &scene(text),
                "canonical_fact:secret",
                value,
                &holder,
                &in_circle
            )
            .is_some(),
            "expected orchard disclosure: {text}"
        );
    }
}

#[test]
fn named_secret_narration_accepts_paraphrased_content() {
    let candidate = SecretValidationCandidateV1 {
        fact_id: "canonical_fact:secret".into(),
        predicate: "root_cause".into(),
        value: "Lord Vale forged the harbor tide charts.".into(),
        character_id: "character:soren".into(),
        character_name: "Soren Pike".into(),
        character_aliases: vec!["Soren".into()],
        other_present_character_names: Vec::new(),
        other_present_character_aliases: Vec::new(),
    };
    assert!(
        detect_secret_narration_leak(
            &scene("Soren said the tide charts were forged."),
            &candidate,
        )
        .is_some()
    );
    assert!(
        detect_secret_narration_leak(&scene("Soren said the weather was fine."), &candidate,)
            .is_none()
    );
}

#[test]
fn keyed_composite_eye_color_still_detects_conflicting_color() {
    let fact = attribute_fact("Mira eye color", "amber", &["Mira Vale", "Mira"]);
    let finding = detect_attribute_prose_contradiction(
        &scene("In the mirror, Mira eye color gleamed a vivid cerulean blue."),
        &fact,
    )
    .expect("keyed composite eye colour conflict");
    assert!(finding.message.contains("eye color"));
}

#[test]
fn credential_value_swap_is_a_contradiction() {
    let fact = attribute_fact(
        "Elena badge clearance",
        "silver-inspector",
        &["Elena Rostova", "Elena"],
    );
    let finding = detect_attribute_prose_contradiction(
        &scene("Under the console lamp, Elena badge clearance read bronze-provisional instead of its registered tier."),
        &fact,
    )
    .expect("credential conflict");
    assert!(finding.message.contains("badge") || finding.message.contains("clearance"));
}

#[test]
fn scar_absence_sight_clearance_and_side_swap_are_contradictions() {
    let scar = attribute_fact(
        "burn scar",
        "on her left forearm",
        &["Iris Calloway", "Iris"],
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Iris's burn scar on her right forearm is gone."),
            &scar,
        )
        .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Iris's burn scar on her left forearm shows pale in the lamplight."),
            &scar,
        )
        .is_none()
    );

    let eye = attribute_fact("left eye", "blind and milky", &["Tobin Sarrow", "Tobin"]);
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Tobin's blind left eye was clear and brown."),
            &eye,
        )
        .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Tobin's blind left eye was milky and pale."),
            &eye,
        )
        .is_none()
    );

    let colors = attribute_fact("Mara eye color", "amber", &["Mara Vance", "Mara"]);
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara eye color appeared in the ledger with no value stated."),
            &colors,
        )
        .is_none()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Mara's eyes were amber in the lantern light."),
            &colors,
        )
        .is_none()
    );

    let glass = attribute_fact("glass eye", "his left eye", &["Vey", "Magistrate Vey"]);
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Vey stood there with his right eye gleaming."),
            &glass,
        )
        .is_some()
    );

    let fingers = attribute_fact(
        "left hand",
        "two fingers missing",
        &["Kestrel", "Kestrel Vane"],
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Kestrel counted the crates on the fingers of his left hand, all five of them."),
            &fingers,
        )
        .is_some()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene(
                "Kestrel counted the crates on the fingers of his right hand, all five of them."
            ),
            &fingers,
        )
        .is_none()
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Kestrel still had two fingers missing from his left hand."),
            &fingers,
        )
        .is_none(),
        "a matching missing-finger count is consistent"
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Kestrel still had three fingers on his left hand."),
            &fingers,
        )
        .is_none(),
        "the matching remaining count is consistent"
    );

    let whole_hand = attribute_fact(
        "fingers",
        "ten fingers missing",
        &["Kestrel", "Kestrel Vane"],
    );
    assert!(
        detect_attribute_prose_contradiction(
            &scene("Kestrel showed all ten fingers to the guard."),
            &whole_hand,
        )
        .is_some(),
        "a ten-finger whole-character loss must not wrap or miss"
    );
}

fn recipient_dialogue_cast() -> CharacterMentionResolver {
    use crate::character_mentions::CharacterMentionRecord;

    CharacterMentionResolver::new(&[
        CharacterMentionRecord {
            id: "character:ines".into(),
            name: "Inés Vidal".into(),
            aliases: vec!["Scout".into()],
        },
        CharacterMentionRecord {
            id: "character:celia".into(),
            name: "Celia Barr".into(),
            aliases: vec![],
        },
        CharacterMentionRecord {
            id: "character:nora".into(),
            name: "Nora Pike".into(),
            aliases: vec![],
        },
    ])
}

#[test]
fn secret_dialogue_with_named_recipient_credits_the_named_speaker() {
    let cast = recipient_dialogue_cast();
    let prose = "“The signal is silver acorn,” Inés quietly told Celia.";
    let range =
        secret_dialogue_assertion(prose, cast.aliases_for("character:ines"), "silver acorn")
            .expect("the named speaker disclosed the value");
    assert_eq!(
        &prose[range.start..range.end],
        "The signal is silver acorn,"
    );
    assert_eq!(
        secret_dialogue_assertion(prose, cast.aliases_for("character:celia"), "silver acorn"),
        None,
        "the reporting verb's recipient did not speak"
    );

    let verb_before_name = "“The signal is silver acorn,” told Celia.";
    assert_eq!(
        secret_dialogue_assertion(
            verb_before_name,
            cast.aliases_for("character:celia"),
            "silver acorn",
        ),
        None,
        "a transitive reporting verb cannot identify its recipient as the speaker"
    );
}

#[test]
fn knowledge_dialogue_with_named_recipient_uses_the_local_pronoun_antecedent() {
    let cast = recipient_dialogue_cast();
    let proposition = "the signal is silver acorn";
    let mut fact = knowledge_fact(proposition, &["Inés", "Inés Vidal"], 15);
    fact.character_id = "character:ines".into();
    let prose = "“Close the shutters,” Celia said. Inés drew closer. “The signal is silver acorn,” she told Celia.";
    let finding = detect_knowledge_reference(&scene(prose), &fact, proposition, &cast)
        .expect("the immediately preceding subject owns the pronoun");
    let range = finding.byte_range.expect("dialogue evidence range");
    assert_eq!(
        &prose[range.start..range.end],
        "The signal is silver acorn,"
    );
    assert_eq!(
        finding.entity_ids,
        ["knowledge_fact:1", "character:ines", "scene:1"]
    );
}

#[test]
fn knowledge_dialogue_with_named_recipient_preserves_qualification() {
    let cast = recipient_dialogue_cast();
    let proposition = "the signal is silver acorn";
    let mut fact = knowledge_fact(proposition, &["Inés"], 15);
    fact.character_id = "character:ines".into();

    for prose in [
        "Inés drew closer. “The signal is silver acorn,” she might tell Celia.",
        "Inés drew closer. “The signal is silver acorn,” she told Celia if the bell rang.",
        "Inés drew closer. “The signal is silver acorn,” she supposedly told Celia.",
        "Inés drew closer. “The signal is silver acorn,” she told Celia, perhaps.",
        "Inés drew closer. “Is the signal silver acorn?” she asked Celia.",
    ] {
        assert!(
            detect_knowledge_reference(&scene(prose), &fact, proposition, &cast).is_none(),
            "{prose}"
        );
    }
}

#[test]
fn secret_dialogue_with_named_recipient_uses_the_cast_and_local_subject() {
    let cast = recipient_dialogue_cast();
    let value = "silver acorn";
    for (prose, quote) in [
        (
            "Inés took a breath. “Use silver acorn at dusk,” she reminded Celia Barr.",
            "Use silver acorn at dusk,",
        ),
        (
            "\"Can we go?\" Nora called. At the door, Scout raised a hand. \"The signal is silver acorn,\" she told Celia.",
            "The signal is silver acorn,",
        ),
        (
            "Inés pushed back her chair. “The signal is silver acorn,” she informed Celia.",
            "The signal is silver acorn,",
        ),
    ] {
        let range = secret_dialogue_assertion_with_resolver(prose, &cast, "character:ines", value)
            .unwrap_or_else(|| panic!("missing disclosure by Inés: {prose}"));
        assert_eq!(&prose[range.start..range.end], quote);
        for other in ["character:celia", "character:nora"] {
            assert_eq!(
                secret_dialogue_assertion_with_resolver(prose, &cast, other, value),
                None,
                "attributed {prose} to {other}"
            );
        }
    }
}

#[test]
fn secret_dialogue_with_named_recipient_requires_an_unambiguous_subject() {
    let cast = recipient_dialogue_cast();
    let value = "silver acorn";
    for prose in [
        "Celia shut the shutters. “The signal is silver acorn,” she told Inés.",
        "Inés and Nora shut the shutters. “The signal is silver acorn,” she told Celia.",
        "Inés and a companion shut the shutters. “The signal is silver acorn,” she told Celia.",
        "The chill unsettled Inés. “The signal is silver acorn,” she told Celia.",
        "Inés’s sister pulled up a chair. “The signal is silver acorn,” she told Celia.",
        "Rain pattered on the sill. “The signal is silver acorn,” she told Celia.",
        "Inés drew closer. Nora put down the glass. “The signal is silver acorn,” she told Celia.",
        "Inés drew closer. Rain pattered on the sill. “The signal is silver acorn,” she told Celia.",
        "Inés drew closer. “The signal is silver acorn,” she told Celia if the bell rang.",
        "Inés drew closer. “The signal is silver acorn,” she would have told Celia.",
        "Inés drew closer. “Is the signal silver acorn?” she asked Celia.",
    ] {
        assert_eq!(
            secret_dialogue_assertion_with_resolver(prose, &cast, "character:ines", value),
            None,
            "{prose}"
        );
    }

    // A bounded quote window can start at a name that was actually an object.
    let lead = "Inés to wait by the door.";
    let clipped = format!(
        "The rain forced {lead}{}“The signal is silver acorn,” she told Celia.",
        " ".repeat(140 - lead.len())
    );
    assert_eq!(
        secret_dialogue_assertion_with_resolver(&clipped, &cast, "character:ines", value),
        None
    );
}

#[test]
fn secret_dialogue_with_named_recipient_cannot_use_that_recipient_as_antecedent() {
    let prose = "Inés put down her cup. “The signal is silver acorn,” she told Inés.";
    assert_eq!(
        secret_dialogue_assertion_with_resolver(
            prose,
            &recipient_dialogue_cast(),
            "character:ines",
            "silver acorn",
        ),
        None,
        "the unnamed speaker addresses Inés"
    );
}

#[test]
fn secret_dialogue_with_named_recipient_cannot_use_a_wrapped_object_as_antecedent() {
    let prose =
        "The rain forced\nInés to wait by the door. “The signal is silver acorn,” she told Celia.";
    assert_eq!(
        secret_dialogue_assertion_with_resolver(
            prose,
            &recipient_dialogue_cast(),
            "character:ines",
            "silver acorn",
        ),
        None,
        "the line break does not make the object a subject"
    );
}

#[test]
fn secret_dialogue_with_named_recipient_rejects_an_interrogative_tag() {
    let prose = "Inés put down her cup. “The signal is silver acorn,” she told Celia?";
    assert_eq!(
        secret_dialogue_assertion_with_resolver(
            prose,
            &recipient_dialogue_cast(),
            "character:ines",
            "silver acorn",
        ),
        None,
        "the narration questions whether the line was spoken"
    );
}

fn assert_recipient_dialogue_checks(
    prose: &str,
    cast: &CharacterMentionResolver,
    expected: Option<&str>,
) {
    let value = "silver acorn";
    let mut fact = knowledge_fact(value, &["Inés Vidal"], 15);
    fact.character_id = "character:ines".into();
    fact.character_aliases = cast.aliases_for(&fact.character_id).to_vec();

    let disclosure =
        secret_dialogue_assertion_with_resolver(prose, cast, &fact.character_id, value);
    let timing = detect_knowledge_reference(&scene(prose), &fact, value, cast)
        .map(|finding| finding.byte_range.expect("anchored timing finding"));
    let snippets =
        [disclosure, timing].map(|range| range.map(|range| &prose[range.start..range.end]));
    assert_eq!(snippets, [expected; 2], "{prose:?}");
}

#[test]
fn dialogue_with_named_recipient_keeps_a_condition_across_soft_wraps() {
    let cast = recipient_dialogue_cast();
    let report = "Inés checked the hinges. “The signal is silver acorn,” she told Celia";
    for line_break in [" ", "\n", "\r\n"] {
        let conditional = format!("{report}{line_break}if the door was locked.");
        assert_recipient_dialogue_checks(&conditional, &cast, None);
    }
    let separate = format!("{report}.\nIf the door was locked, the others would wait.");
    assert_recipient_dialogue_checks(&separate, &cast, Some("The signal is silver acorn,"));
}

#[test]
fn dialogue_with_named_recipient_distinguishes_paragraphs_from_wrapped_objects() {
    let cast = recipient_dialogue_cast();
    for separator in ["\n\n", "\r\n  \r\n"] {
        let prose = format!(
            "Second watch{separator}Inés checked the hinges. “The signal is silver acorn,” she said to Celia."
        );
        assert_recipient_dialogue_checks(&prose, &cast, Some("The signal is silver acorn,"));
    }
    assert_recipient_dialogue_checks(
        "The wind forced\nInés to wait. “The signal is silver acorn,” she told Celia.",
        &cast,
        None,
    );
}

#[test]
fn dialogue_with_named_recipient_treats_a_standalone_shared_alias_as_a_possible_antecedent() {
    use crate::character_mentions::CharacterMentionRecord;

    let cast = CharacterMentionResolver::new(&[
        CharacterMentionRecord {
            id: "character:ines".into(),
            name: "Inés Vidal".into(),
            aliases: vec!["Lark".into()],
        },
        CharacterMentionRecord {
            id: "character:celia".into(),
            name: "Celia Barr".into(),
            aliases: vec![],
        },
        CharacterMentionRecord {
            id: "character:nora".into(),
            name: "Nora Vidal".into(),
            aliases: vec!["Lark".into()],
        },
    ]);
    assert_recipient_dialogue_checks(
        "Inés Vidal checked the hinges. “The signal is silver acorn,” she told Celia.",
        &cast,
        Some("The signal is silver acorn,"),
    );
    assert_recipient_dialogue_checks(
        "Inés touched Nora’s shoulder. “The signal is silver acorn,” she told Celia.",
        &cast,
        None,
    );
    assert_recipient_dialogue_checks(
        "Inés Vidal touched Lark’s shoulder. “The signal is silver acorn,” she told Celia.",
        &cast,
        None,
    );
}

#[test]
fn dialogue_with_named_recipient_keeps_a_hedge_after_manner() {
    let cast = recipient_dialogue_cast();
    let report = "Inés checked the hinges. “The signal is silver acorn,” she told Celia";
    for suffix in [
        ", apparently.",
        " quietly, apparently.",
        " softly and calmly, maybe.",
        " quietly if the door was locked.",
        " quietly?",
    ] {
        assert_recipient_dialogue_checks(&format!("{report}{suffix}"), &cast, None);
    }
    assert_recipient_dialogue_checks(
        &format!("{report} quietly."),
        &cast,
        Some("The signal is silver acorn,"),
    );
    for suffix in [
        ". Apparently the others had left.",
        " quietly, which apparently startled the others.",
    ] {
        assert_recipient_dialogue_checks(
            &format!("{report}{suffix}"),
            &cast,
            Some("The signal is silver acorn,"),
        );
    }
}

#[test]
fn dialogue_with_named_recipient_keeps_a_fictional_reporting_frame() {
    let cast = recipient_dialogue_cast();
    let report = "Inés checked the hinges. “The signal is silver acorn,” she told Celia";
    for suffix in [" in a dream.", " in a flashback.", " in flashback."] {
        assert_recipient_dialogue_checks(&format!("{report}{suffix}"), &cast, None);
    }
    assert_recipient_dialogue_checks(
        &format!("{report} in a whisper."),
        &cast,
        Some("The signal is silver acorn,"),
    );
}

#[test]
fn dialogue_with_named_recipient_rejects_the_antecedent_under_normalized_whitespace() {
    let cast = recipient_dialogue_cast();
    let report = "Inés checked the hinges. “The signal is silver acorn,” she told";
    for recipient in ["Inés Vidal", "Inés  Vidal", "Inés\tVidal"] {
        assert_recipient_dialogue_checks(&format!("{report} {recipient}."), &cast, None);
    }
    assert_recipient_dialogue_checks(
        &format!("{report} Celia  Barr."),
        &cast,
        Some("The signal is silver acorn,"),
    );
}

fn folded_dialogue_cast(shared_forename: bool) -> CharacterMentionResolver {
    use crate::character_mentions::CharacterMentionRecord;

    CharacterMentionResolver::new(&[
        CharacterMentionRecord {
            id: "character:ines".into(),
            name: "Inés Vidal".into(),
            aliases: vec![],
        },
        CharacterMentionRecord {
            id: "character:celia".into(),
            name: "Celia Barr".into(),
            aliases: vec![],
        },
        CharacterMentionRecord {
            id: "character:nora".into(),
            name: "Nora Vidal".into(),
            aliases: vec!["Night Lark".into()],
        },
        CharacterMentionRecord {
            id: "character:meris".into(),
            name: "Meris Wynn".into(),
            aliases: std::iter::once("Night Lark")
                .chain(shared_forename.then_some("Inés"))
                .map(str::to_owned)
                .collect(),
        },
    ])
}

#[test]
fn dialogue_with_named_recipient_matches_the_whole_folded_recipient() {
    let cast = folded_dialogue_cast(true);
    let report = "Inés Vidal checked the hinges. “The signal is silver acorn,” she told";
    for separator in [" ", "  ", "\t", "\n", "\r\n", "\u{a0}", "\u{202f}"] {
        assert_recipient_dialogue_checks(&format!("{report} Inés{separator}Vidal."), &cast, None);
        for (first, last) in [("Celia", "Barr"), ("Nora", "Vidal")] {
            assert_recipient_dialogue_checks(
                &format!("{report} {first}{separator}{last}."),
                &cast,
                Some("The signal is silver acorn,"),
            );
        }
    }
}

#[test]
fn dialogue_with_named_recipient_stops_recipient_matching_at_hard_breaks() {
    let cast = folded_dialogue_cast(true);
    let report = "Inés Vidal checked the hinges. “The signal is silver acorn,” she told";
    for separator in ["\n\n", "\r\n \r\n", "\n\u{a0}\n", "\u{2029}"] {
        assert_recipient_dialogue_checks(
            &format!("{report} Inés{separator}Vidal crossed the bridge."),
            &cast,
            Some("The signal is silver acorn,"),
        );
        assert_recipient_dialogue_checks(
            &format!("{report}{separator}Celia Barr crossed the bridge."),
            &cast,
            None,
        );
    }
}

#[test]
fn dialogue_with_named_recipient_counts_folded_shared_aliases_as_ambiguity() {
    let cast = folded_dialogue_cast(false);
    for separator in [" ", "  ", "\t", "\n", "\r\n", "\u{a0}", "\u{202f}"] {
        let prose = format!(
            "Inés looked toward Night{separator}Lark. “The signal is silver acorn,” she said to Celia."
        );
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
    assert_recipient_dialogue_checks(
        "Night Lark waited outside.\n\nInés checked the hinges. “The signal is silver acorn,” she said to Celia.",
        &cast,
        Some("The signal is silver acorn,"),
    );
}

#[test]
fn dialogue_with_named_recipient_resolves_the_folded_full_name_of_the_subject() {
    let cast = folded_dialogue_cast(false);
    for separator in [" ", "  ", "\t", "\n", "\r\n", "\u{a0}", "\u{202f}"] {
        let prose = format!(
            "Inés{separator}Vidal checked the hinges. “The signal is silver acorn,” she said to Celia."
        );
        assert_recipient_dialogue_checks(&prose, &cast, Some("The signal is silver acorn,"));
    }
}

#[test]
fn dialogue_with_named_recipient_preserves_hard_unicode_line_boundaries() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn,";
    let report = format!("Inés Vidal checked the hinges. “{quote}” she told");
    for separator in ["\u{2028}\u{2028}", "\r\r", "\u{85}\u{85}"] {
        assert_recipient_dialogue_checks(
            &format!("{report} Scout{separator}Celia crossed the bridge."),
            &cast,
            None,
        );
        assert_recipient_dialogue_checks(
            &format!("{report}{separator}Celia crossed the bridge."),
            &cast,
            None,
        );
        assert_recipient_dialogue_checks(
            &format!("Nora crossed the bridge{separator}{report} Celia."),
            &cast,
            Some(quote),
        );
    }
    assert_recipient_dialogue_checks(&format!("{report} Celia\u{2028}Barr."), &cast, Some(quote));
}

#[test]
fn dialogue_with_named_recipient_does_not_join_a_tag_across_paragraphs() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn,";
    for separator in ["\n\n", "\u{2028}\u{2028}"] {
        for tag in [
            format!("”{separator}she told Celia."),
            format!("” she{separator}told Celia."),
        ] {
            assert_recipient_dialogue_checks(
                &format!("Inés Vidal checked the hinges. “{quote}{tag}"),
                &cast,
                None,
            );
        }
    }
    assert_recipient_dialogue_checks(
        &format!("Inés Vidal checked the hinges. “{quote}”\nshe\ntold Celia."),
        &cast,
        Some(quote),
    );
}

#[test]
fn dialogue_with_named_recipient_preserves_a_capitalized_wrapped_condition() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn,";
    let report = format!("Inés Vidal checked the hinges. “{quote}” she told Celia");
    for word in ["if", "IF"] {
        assert_recipient_dialogue_checks(&format!("{report}\n{word} the bell rang."), &cast, None);
    }
    assert_recipient_dialogue_checks(
        &format!("{report}.\nIF the bell rang, the others would leave."),
        &cast,
        Some(quote),
    );
}

#[test]
fn dialogue_with_named_recipient_preserves_a_capitalized_wrapped_hedge() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn,";
    let report = format!("Inés Vidal checked the hinges. “{quote}” she told Celia");
    for word in ["apparently", "Apparently"] {
        assert_recipient_dialogue_checks(
            &format!("{report}\n{word}, which nobody believed."),
            &cast,
            None,
        );
    }
    assert_recipient_dialogue_checks(
        &format!("{report}.\nApparently the others had already left."),
        &cast,
        Some(quote),
    );
}

#[test]
fn dialogue_attribution_named_colon_introduces_a_displayed_quote() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for separator in [
        " ",
        "\n",
        "\n\n",
        "\r\n\r\n",
        "\u{2029}",
        "\u{2028}\u{2028}",
        "\u{85}\u{85}",
    ] {
        for tag in ["Inés Vidal said", "Inés Vidal told Celia Barr"] {
            assert_recipient_dialogue_checks(
                &format!("{tag}:{separator}“{quote}”"),
                &cast,
                Some(quote),
            );
        }
    }
    for prose in [
        format!("Inés Vidal said the quay was closed.\n\n“{quote}”"),
        format!("Inés Vidal said\n\n: “{quote}”"),
        format!("Inés Vidal checked the hinges.\n\n“{quote}” she told Celia."),
        "Inés Vidal said: “Is the signal silver acorn?”".to_owned(),
    ] {
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
}

#[test]
fn dialogue_attribution_colon_preserves_the_introducing_claim_across_wraps() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for separator in [
        " ",
        "\n",
        "\r\n",
        "\n\n",
        "\r\n \r\n",
        "\r\r",
        "\u{2029}",
        "\u{2028}\u{2028}",
        "\u{85}\u{85}",
    ] {
        for tag in ["Inés Vidal said", "Inés Vidal told Celia Barr"] {
            let report = format!("{tag}:{separator}“{quote}”");
            for (frame, expected) in [
                ("Perhaps ", None),
                ("Celia wondered whether ", None),
                ("If ", None),
                ("In a flashback, ", None),
                ("Perhaps the tide would rise. ", Some(quote)),
                ("", Some(quote)),
            ] {
                assert_recipient_dialogue_checks(&format!("{frame}{report}"), &cast, expected);
            }
        }
    }
}

#[test]
fn dialogue_attribution_colon_keeps_the_reporting_frame_local_to_its_quote() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for (prose, expected) in [
        (
            format!("Celia said, \"Perhaps we should wait.\" Inés Vidal told Celia:\n\n“{quote}”"),
            Some(quote),
        ),
        (
            format!("Celia said, \"Wait here.\" Maybe Inés Vidal told Celia:\r\n“{quote}”"),
            None,
        ),
        (
            format!("Inés Vidal told Celia:\n\n“{quote}”\n\nWas it a ruse?"),
            Some(quote),
        ),
        (
            format!("Perhaps the tide would rise\n\nInés Vidal told Celia:\n\n“{quote}”"),
            Some(quote),
        ),
        (
            format!("Inés Vidal tightened the rope.\n\n“{quote}” she told Celia."),
            None,
        ),
    ] {
        assert_recipient_dialogue_checks(&prose, &cast, expected);
    }
}

#[test]
fn dialogue_attribution_colon_carries_qualification_across_embedded_quotes() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for (opening, closing) in [("\"", "\""), ("“", "”")] {
        let frames = [
            format!("If Nora whispered {opening}Come in!{closing}, "),
            format!("Perhaps, after reading the sign {opening}East gate{closing}, "),
            format!("Nora wondered whether, after hearing {opening}Ready?{closing} twice, "),
            format!("In a dream, after Celia asked {opening}Ready?{closing} and waved, "),
            format!("If Nora read {opening}Come in\n\nBefore noon.{closing} twice, "),
        ];
        for frame in frames {
            for tag in ["Inés Vidal said", "Inés Vidal told Celia Barr"] {
                for separator in [" ", "\n\n"] {
                    let prose = format!("{frame}{tag}:{separator}{opening}{quote}{closing}");
                    assert_recipient_dialogue_checks(&prose, &cast, None);
                }
            }
        }
    }
}

#[test]
fn dialogue_attribution_colon_respects_narrator_boundaries_around_earlier_quotes() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for frame in [
        "After Nora whispered “Come in!”, ",
        "Nora said “Perhaps later” and ",
        "Perhaps Nora whispered \"Come in\". ",
        "Perhaps Nora said: “Come in!” ",
        "Perhaps Nora whispered “Come in”\u{2029}",
    ] {
        let prose = format!("{frame}Inés Vidal told Celia:\r\n\r\n\"{quote}\"");
        assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_resets_after_a_finished_or_interrupted_earlier_quote() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for ending in ["...", "…", "—"] {
        for (open, close) in [("\"", "\""), ("“", "”")] {
            for separator in [" ", "\n\n"] {
                let report = format!("Inés Vidal told Celia:{separator}“{quote}”");
                let independent =
                    format!("Perhaps Nora said: {open}I heard{ending}{close} {report}");
                assert_recipient_dialogue_checks(&independent, &cast, Some(quote));
                let embedded = format!("If Nora whispered {open}I heard{ending}{close}, {report}");
                assert_recipient_dialogue_checks(&embedded, &cast, None);
            }
        }
    }
}

#[test]
fn dialogue_attribution_colon_keeps_a_quoted_fragment_in_its_relative_clause() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia: “{quote}”");
    for (open, close) in [("\"", "\""), ("“", "”")] {
        for ending in ["…", "—", "...", "?", "!"] {
            let fragment = format!("{open}I heard{ending}{close}");
            for relative in ["Nora Pike remembered", "that Nora Pike remembered"] {
                let condition =
                    format!("If the fragment {fragment} {relative} was genuine, {report}");
                assert_recipient_dialogue_checks(&condition, &cast, None);
            }
            let affirmative = format!(
                "After the fragment {fragment} Nora Pike remembered proved genuine, {report}"
            );
            assert_recipient_dialogue_checks(&affirmative, &cast, Some(quote));
            for prior in [
                "Perhaps Nora said:",
                "Perhaps Nora said softly,",
                "Perhaps Nora told Celia",
            ] {
                let independent = format!("{prior} {fragment} {report}");
                assert_recipient_dialogue_checks(&independent, &cast, Some(quote));
            }
        }
    }
    let multiple_fragments = format!(
        "If the fragments \"Listen, please.\" and “I heard…” Nora Pike remembered were genuine, {report}"
    );
    assert_recipient_dialogue_checks(&multiple_fragments, &cast, None);
}

#[test]
fn dialogue_attribution_colon_starts_a_new_report_after_a_completed_frame() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for prior in [
        "Perhaps the sign read “Keep out!” ",
        "Perhaps Nora hesitated. “Keep out!” ",
        "If Nora reached the door, she said “Keep out!” ",
        "If the fragment “Keep out!” Nora remembered was genuine\u{2029}",
    ] {
        let prose = format!("{prior}Inés Vidal told Celia: “{quote}”");
        assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_restarts_after_a_complete_wish_or_condition() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for prior in [
        "If only the sign had read “Private property.” ",
        "If only Nora had shouted \"Wait!\" ",
        "If only Nora had said: “Wait…”\n",
        "If only Nora had said: \"You could just—\" ",
        "If anyone asks—say “No!” ",
        "If they ask say \"No!\" ",
        "If Nora saw her she always shouted “Wait!” ",
        "Celia said \"I saw a guard.\" If only Nora had shouted “Wait!” ",
        "If only the sign had read “Private property.” Celia said: \"Head back.\" ",
    ] {
        for tag in ["Inés Vidal told Celia", "Scout said"] {
            let prose = format!("{prior}{tag}: “{quote}”");
            assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
        }
    }
    for prior in [
        "If the sign “Private property.” Nora painted belonged here, ",
        "If only the sign had read \"Private property.\", ",
        "If the signs “Private property.” and \"Go away…\" Nora painted belonged here, ",
    ] {
        let prose = format!("{prior}Inés Vidal told Celia: “{quote}”");
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
}

#[test]
fn dialogue_attribution_colon_keeps_the_speaker_in_a_temporal_condition() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn,";
    for ending in ["!", "?", ".", "…", "—", ""] {
        for (prefix, report) in [
            (
                format!("on hearing “The gate is open{ending}” "),
                format!("Inés Vidal told Celia: “{quote}”"),
            ),
            (
                format!("after reading the sign \"Keep out{ending}\"\r\n"),
                format!("Scout said:\n\n“{quote}”"),
            ),
        ] {
            let conditional = format!("If {prefix}{report} we will need a new signal.");
            assert_recipient_dialogue_checks(&conditional, &cast, None);
            let affirmative = format!("{prefix}{report} Celia wrote it down.");
            assert_recipient_dialogue_checks(&affirmative, &cast, Some(quote));
        }
    }
    let report = format!("Inés Vidal said: “{quote}”");
    let coordinated = format!(
        "If after hearing “Wait!” and reading \"Keep out!\" {report} we will need a new signal."
    );
    assert_recipient_dialogue_checks(&coordinated, &cast, None);
    for completed in [
        "If only Celia had heard “Wait!” ",
        "If after hearing “Wait!” Celia saw the signal, Nora shouted \"Keep out!\" ",
        "If after hearing “Wait!” Celia saw the signal, she stayed here. ",
        "If after hearing “Wait!”\u{2029}",
    ] {
        assert_recipient_dialogue_checks(&format!("{completed}{report}"), &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_keeps_coordinated_speech_in_the_temporal_condition() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("Inés Vidal told Celia: “{quote}”");
    for consequence in [
        " and then left, we will need a new signal.",
        ", then we will need a new signal.",
    ] {
        let prose = format!("If on hearing “Wait!” {report}{consequence}");
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
    for prefix in ["On hearing “Wait!” ", "If only Celia had shouted “Wait!” "] {
        let prose = format!("{prefix}{report} and then left.");
        assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_keeps_modified_temporal_introductions_open() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn,";
    let report = format!("Inés Vidal said: “{quote}”");
    for prior in [
        "immediately after hearing “Wait!” ",
        "on unexpectedly hearing “Wait!” ",
        "after hearing “Wait!” and after reading \"Keep out!\" ",
        "after hearing from Celia that you had just said “Wait!” ",
    ] {
        let hypothetical = format!("If {prior}{report} we will need a new signal.");
        assert_recipient_dialogue_checks(&hypothetical, &cast, None);
        let actual = format!("{prior}{report} and Celia wrote it down.");
        assert_recipient_dialogue_checks(&actual, &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_restarts_after_a_completed_temporal_condition() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia: “{quote}”");
    for prior in [
        "If after hearing the alarm you spot the guard just yell “Halt!” ",
        "If after seeing the beacon Celia spots the boat then shout \"Ready?\" ",
    ] {
        assert_recipient_dialogue_checks(&format!("{prior}{report}"), &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_restarts_after_a_temporal_condition_with_an_imperative() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for prior in [
        "If after hearing the alarm you spot the guard—yell “Halt!” ",
        "If after spotting the patrol you get separated: call \"Over here!\"\n",
        "If after hearing the alarm you spot the guard yell “Halt!” ",
    ] {
        for report in [
            format!("Inés Vidal told Celia: “{quote}”"),
            format!("Scout said:\n\n\"{quote}\""),
        ] {
            assert_recipient_dialogue_checks(&format!("{prior}{report}"), &cast, Some(quote));
        }
    }
}

#[test]
fn dialogue_attribution_colon_restarts_after_a_temporal_condition_with_a_finite_consequence() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia: “{quote}”");
    for separator in ["—", " then "] {
        let prose = format!(
            "If after seeing the guard you hear the whistle{separator}Nora will shout “Come over!” {report}"
        );
        assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_restarts_after_a_marked_consequence_without_a_determined_object() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia: “{quote}”");
    for prior in [
        "If after checking the shutters you smell smoke—shout “Fire!” ",
        "If after reading the watch’s notes you hesitate—call “Help!” ",
    ] {
        assert_recipient_dialogue_checks(&format!("{prior}{report}"), &cast, Some(quote));
    }
}

#[test]
fn dialogue_attribution_colon_keeps_a_quoted_complement_in_a_temporal_adjunct() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("Inés Vidal told Celia: “{quote}”");
    for adjunct in [
        "on hearing the alarm—\"Halt!\"",
        "after reading the notice: \"Stop!\"",
        "after seeing the guard yell “Halt!”",
        "after hearing that you had just said “Wait!”",
        "after hearing from Nora you had just said “Wait!”",
        "after hearing from Nora you shouted then whispered “Wait!”",
    ] {
        let prose = format!("If {adjunct} {report} and then left, we will need a new signal.");
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
}

#[test]
fn dialogue_attribution_colon_keeps_a_restrictive_relative_inside_a_temporal_adjunct() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("Inés Vidal told Celia: “{quote}”");
    for degree in ["most", "least"] {
        let prose = format!(
            "If after seeing the guard you trust the {degree} yell “Stop!” {report} and withdrew, we will need a new signal."
        );
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
}

#[test]
fn dialogue_attribution_colon_does_not_lend_the_next_tag_to_a_complete_quote() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for prose in [
        format!(
            "Maybe Inés Vidal told Celia:\n\n“{quote}” Inés Vidal said:\r\n\"Close the gate.\""
        ),
        format!("Celia Barr said:\n\n\"{quote}\" Inés Vidal told Celia:\r\n“Close the gate.”"),
    ] {
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
    assert_recipient_dialogue_checks(
        &format!(
            "“{quote}” Inés Vidal said:\n\nThe other guards exchanged looks. \"Close the gate.\""
        ),
        &cast,
        Some(quote),
    );
    let quoted_clause = "The signal is silver acorn,";
    assert_recipient_dialogue_checks(
        &format!("“{quoted_clause}” Inés Vidal said: \"Close the gate.\""),
        &cast,
        Some(quoted_clause),
    );
}

#[test]
fn dialogue_attribution_colon_reads_the_whole_introducing_claim() {
    let cast = recipient_dialogue_cast();
    let frame = concat!(
        "Perhaps, after the collectors and their assistants finished marking the tally ",
        "for every crate the old company stored in the warehouse beside the wharf that evening, "
    );
    for separator in [" ", "\r\n", "\n\n"] {
        let prose =
            format!("{frame}Inés Vidal told Celia:{separator}“The signal is silver acorn.”");
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
}

#[test]
fn dialogue_attribution_folded_antecedent_licenses_only_its_quote() {
    use crate::character_mentions::CharacterMentionRecord;

    let cast = CharacterMentionResolver::new(&[
        CharacterMentionRecord {
            id: "character:ines".into(),
            name: "Inés Vidal".into(),
            aliases: vec!["The Lookout".into()],
        },
        CharacterMentionRecord {
            id: "character:nora".into(),
            name: "Nora Vidal".into(),
            aliases: vec![],
        },
        CharacterMentionRecord {
            id: "character:meris".into(),
            name: "Meris Wynn".into(),
            aliases: vec!["Inés".into()],
        },
    ]);
    let mut fact = knowledge_fact("silver acorn", &["Inés Vidal"], 15);
    fact.character_id = "character:ines".into();
    fact.character_aliases = cast.aliases_for(&fact.character_id).to_vec();
    let quote = "The signal is silver acorn,";
    for (prose, expected) in [
        (
            format!(
                "Inés\nVidal checked the hinges. “I am tired,” she told Celia. Nora, the lookout, raised a hand. “{quote}” the lookout said."
            ),
            None,
        ),
        (
            format!(
                "Inés\nVidal checked the hinges. “Low tide.” Nora, the lookout, raised a hand. “{quote}” the lookout said."
            ),
            None,
        ),
        (
            format!(
                "“{quote}” the lookout said. Inés\nVidal checked the hinges. “{quote}” she told Celia."
            ),
            Some(1),
        ),
    ] {
        let expected = expected.map(|index| {
            let start = prose.match_indices(quote).nth(index).unwrap().0;
            TextByteRange {
                start,
                end: start + quote.len(),
            }
        });
        let actual =
            detect_knowledge_dialogue_reference(&scene(&prose), &fact, "silver acorn", &cast)
                .map(|finding| finding.byte_range.expect("anchored timing finding"));
        assert_eq!(actual, expected, "{prose:?}");
    }
}

#[test]
fn final_reporting_keeps_quoted_commands_inside_overt_embedded_clauses() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    for adjunct in [
        "after hearing the guard whom you promised a reward shout “Wait!”",
        "after hearing the guard whom you trained clear his throat and then call out “Wait!”",
        "after discovering that the guard claims you opened the gate and then called out “Wait!”",
        "after learning how you opened the gate and then called out “Wait!”",
        "after hearing the recording where you opened the gate and then called out “Wait!”",
        "after learning why you opened the gate and then called out “Wait!”",
    ] {
        let prose = format!("If {adjunct} {report} and withdrew, we will change it.");
        assert_recipient_dialogue_checks(&prose, &cast, None);
        let prose = format!("Été. {adjunct} {report} and withdrew.");
        assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
    }
}

#[test]
fn final_reporting_attributes_an_independent_named_report_across_but() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let actual = format!("Inés Vidal told Celia Barr: “{quote}”");
    for (frame, expected) in [
        ("Nora perhaps whispered \"Wait\", but ", Some(quote)),
        ("If Nora whispered \"Wait\", but ", None),
        ("Perhaps after Nora whispered \"Wait\", but ", None),
        ("Nora perhaps whispered \"Wait, but \" ", None),
        ("Nora perhaps whispered \"Wait\", but perhaps ", None),
        ("Nora perhaps whispered \"Wait\", and ", None),
        ("Inés perhaps whispered \"Wait\", but ", None),
        (
            "Inés Vidal folded the map. She perhaps whispered \"Wait\", but ",
            None,
        ),
    ] {
        assert_recipient_dialogue_checks(&format!("{frame}{actual}"), &cast, expected);
    }
}

#[test]
fn final_reporting_resolves_preposed_pronouns_from_the_nearby_subject() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    for (prefix, tag, expected) in [
        (
            "Été. Inés Vidal folded the map. ",
            "She told Celia Barr",
            Some(quote),
        ),
        ("Inés Vidal folded the map. ", "She said", Some(quote)),
        (
            "Inés Vidal folded the map. ",
            "She said to Celia Barr",
            Some(quote),
        ),
        ("Scout folded the map. ", "She told Celia Barr", Some(quote)),
        (
            "Inés Vidal glanced at Nora Pike. ",
            "She told Celia Barr",
            None,
        ),
        (
            "Inés Vidal folded the map.\n\n",
            "She told Celia Barr",
            None,
        ),
        ("Inés Vidal folded the map. ", "She told Inés Vidal", None),
        (
            "Inés Vidal folded the map. ",
            "She never told Celia Barr",
            None,
        ),
        (
            "Inés Vidal folded the map. ",
            "If it got late, she would tell Celia Barr",
            None,
        ),
        ("“Inés Vidal folded the map.” ", "She told Celia Barr", None),
        ("The bell rang. ", "She told Celia Barr", None),
    ] {
        let prose = format!("{prefix}{tag}: “{quote}”");
        assert_recipient_dialogue_checks(&prose, &cast, expected);
    }
    let prose = format!(
        "Inés folded the map. Nora Pike set down the compass. She told Celia Barr: “{quote}”"
    );
    assert_recipient_dialogue_checks(&prose, &cast, None);
    let range =
        secret_dialogue_assertion_with_resolver(&prose, &cast, "character:nora", "silver acorn")
            .expect("the nearest distinct speaker owns the tag");
    assert_eq!(
        (range.start, range.end),
        (
            prose.find(quote).unwrap(),
            prose.find(quote).unwrap() + quote.len()
        )
    );
}

#[test]
fn final_reporting_preserves_postposed_tags_with_ordinary_to_adjuncts() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn,";
    for tag in [
        format!("“{quote}” Inés Vidal said to him."),
        format!("“{quote}” Inés Vidal said to the crowd."),
        format!("Inés Vidal folded the map. “{quote}” she said to him."),
        format!("Inés Vidal folded the map. “{quote}” she said to the crowd."),
    ] {
        assert_recipient_dialogue_checks(&tag, &cast, Some(quote));
    }
    assert_recipient_dialogue_checks(
        &format!("Inés Vidal folded the map. “{quote}” she said to Celia Barr if the gate opened."),
        &cast,
        None,
    );
}

#[test]
fn final_reporting_restarts_after_a_condition_with_its_own_complement() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let prose = format!(
        "If after hearing the alarm you ask who called—yell “Wait!” Inés Vidal told Celia Barr: “{quote}”"
    );
    assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
}

#[test]
fn speech_scope_keeps_unless_open_across_an_introductory_quotation() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("after hearing “Stay back!” Inés Vidal told Celia Barr: “{quote}”");
    assert_recipient_dialogue_checks(
        &format!("Unless {report} before the bell, we cannot use that signal."),
        &cast,
        None,
    );
    assert_recipient_dialogue_checks(
        &format!("Été. {report} before the bell."),
        &cast,
        Some(quote),
    );
}

#[test]
fn speech_scope_keeps_if_open_across_a_finite_temporal_adjunct() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    assert_recipient_dialogue_checks(
        &format!("If after Nora called “Stay back!” {report} and withdrew, we will change it."),
        &cast,
        None,
    );
    assert_recipient_dialogue_checks(
        &format!("After Nora called “Stay back!” {report} and withdrew."),
        &cast,
        Some(quote),
    );
    assert_recipient_dialogue_checks(
        &format!("If after Nora called “Stay back!” the guard stopped—shout “Clear!” {report}"),
        &cast,
        Some(quote),
    );
}

#[test]
fn speech_scope_restarts_after_a_finite_temporal_adjunct_and_unmarked_command() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    for command in [
        "If after King Alfred spoke we ever need help say “Wait!”",
        "If before Captain Aïcha returned you suddenly lose power shout \"Stand by!\"",
    ] {
        let prose = format!("{command} {report}");
        assert_recipient_dialogue_checks(&prose, &cast, Some(quote));
    }
}

#[test]
fn speech_scope_keeps_a_quoted_command_inside_a_finite_temporal_adjunct() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    for adjunct in [
        "after King Alfred heard you say “Wait!”",
        "after King Alfred told you to ask for help and say “Wait!”",
        "after King Alfred heard the guard whom you promised a reward shout “Wait!”",
        "after King Alfred discovered that you need help and must say “Wait!”",
        "after King Alfred heard you need help and must say “Wait!”",
        "after King Alfred spoke we need only say “Wait!”",
        "after King Alfred spoke we hear the guards say “Wait!”",
        "after King Alfred spoke we would probably say “Wait!”",
    ] {
        let prose = format!("If {adjunct} {report} and withdrew, we will change it.");
        assert_recipient_dialogue_checks(&prose, &cast, None);
    }
}

#[test]
fn speech_scope_keeps_an_imagined_command_with_its_qualification() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    let prose = format!("Suppose after King Alfred spoke we need help say “Wait!” {report}");
    assert_recipient_dialogue_checks(&prose, &cast, None);
}

#[test]
fn speech_scope_keeps_perhaps_open_across_an_introductory_quotation() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    assert_recipient_dialogue_checks(
        &format!("Perhaps after hearing “Stay back!” {report}"),
        &cast,
        None,
    );
    assert_recipient_dialogue_checks(
        &format!("Perhaps Nora shouted “Stay back!” {report}"),
        &cast,
        Some(quote),
    );
    assert_recipient_dialogue_checks(
        &format!("After hearing “Stay back!” {report}"),
        &cast,
        Some(quote),
    );
}

#[test]
fn speech_scope_keeps_an_independent_named_report_after_subordinate_uncertainty() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    let uncertain = "because she was unsure whether the gate would open";
    for (prose, expected) in [
        (
            format!("Nora whispered “Stay back” {uncertain}, but {report}"),
            Some(quote),
        ),
        (
            format!("If Nora whispered “Stay back” {uncertain}, but {report}, we need a plan."),
            None,
        ),
        (
            format!("Unless Nora whispered “Stay back” {uncertain}, but {report}, we need a plan."),
            None,
        ),
        (
            format!("Perhaps Nora whispered “Stay back” {uncertain}, but {report}"),
            None,
        ),
        (
            format!("Nora whispered “Stay back” {uncertain}, but perhaps {report}"),
            None,
        ),
        (
            format!("Inés whispered “Stay back” {uncertain}, but {report}"),
            None,
        ),
        (
            format!("She whispered “Stay back” {uncertain}, but {report}"),
            None,
        ),
        (
            format!("Nora whispered “Stay back” {uncertain}, but she told Celia Barr: “{quote}”"),
            None,
        ),
        (
            format!(
                "Nora whispered “Stay back” {uncertain}, but Inés Vidal asked Celia Barr: “Is the signal silver acorn?”"
            ),
            None,
        ),
    ] {
        assert_recipient_dialogue_checks(&prose, &cast, expected);
    }
}

#[test]
fn speech_scope_keeps_multiple_quoted_temporal_adjuncts_under_the_same_qualification() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    let adjuncts = "after hearing “Stay back!” and after Nora yelled “Stop!”";
    assert_recipient_dialogue_checks(
        &format!("Unless {adjuncts} {report}, we need a new plan."),
        &cast,
        None,
    );
    assert_recipient_dialogue_checks(
        &format!("After hearing “Stay back!” and after Nora yelled “Stop!” {report}."),
        &cast,
        Some(quote),
    );
}

#[test]
fn speech_scope_does_not_read_a_subordinator_as_part_of_the_speaker_name() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    let first_report =
        "Nora whispered “Stay back” because she was unsure whether the gate would open";
    assert_recipient_dialogue_checks(
        &format!("When {first_report}, but {report}, everyone waited."),
        &cast,
        None,
    );
    assert_recipient_dialogue_checks(&format!("{first_report}, but {report}"), &cast, Some(quote));
}

#[test]
fn speech_scope_finite_adjunct_preserves_punctuated_speaker_names() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    for (qualification, speaker, tag) in [
        ("Unless", "Anne-Marie", "called"),
        ("Perhaps", "D’Arcy", "shouted"),
        ("If", "Jo-Anne O'Keefe", "whispered,"),
    ] {
        let narration = format!("{speaker} {tag} “Stop!” {report}");
        assert_recipient_dialogue_checks(
            &format!("{qualification} after {narration}, we will change plans."),
            &cast,
            None,
        );
        assert_recipient_dialogue_checks(&format!("After {narration}."), &cast, Some(quote));
    }
    assert_recipient_dialogue_checks(
        &format!("If after Anne-Marie called “Stop!” the guard heard it, shout “Move!” {report}."),
        &cast,
        Some(quote),
    );
}

#[test]
fn speech_scope_preserves_independent_reports_after_a_named_speaker_and_recipient() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn";
    let reason = "because she was unsure whether the lock would open";
    for (tag, delimiter) in [
        ("Nora told the watchman", ":"),
        ("Nora D’Arcy whispered to the guard,", ","),
        ("Nora warned Inés Vidal,", ":"),
        ("Nora whispered", ":"),
        ("Nora told him", ","),
    ] {
        let exchange = format!(
            "{tag} “Stay back” {reason}, but Inés Vidal told Celia Barr{delimiter} “{quote}”"
        );
        assert_recipient_dialogue_checks(&format!("{exchange}."), &cast, Some(quote));
        for opener in ["If", "Unless", "Perhaps"] {
            assert_recipient_dialogue_checks(
                &format!("{opener} {exchange}, we will change plans."),
                &cast,
                None,
            );
        }
    }
    assert_recipient_dialogue_checks(
        &format!("Nora told the guard “Wait” {reason}, but she told Celia Barr: “{quote}”."),
        &cast,
        None,
    );
}

#[test]
fn speech_scope_keeps_imagined_dialogue_inside_the_hypothetical() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    for opener in ["Suppose", "Imagine", "Now imagine that"] {
        for reason in [
            "because she was unsure whether the lock would open",
            "because she heard the storm",
        ] {
            let exchange = format!("Nora whispered “Stay back” {reason}, but {report}");
            assert_recipient_dialogue_checks(&format!("{opener} {exchange}"), &cast, None);
            assert_recipient_dialogue_checks(&exchange, &cast, Some(quote));
        }
        assert_recipient_dialogue_checks(
            &format!("{opener} the storm. {report}"),
            &cast,
            Some(quote),
        );
    }
    assert_recipient_dialogue_checks(
        &format!("Suppose after Anne-Marie called “Stay back!” {report}"),
        &cast,
        None,
    );
}

#[test]
fn speech_scope_preserves_the_main_report_after_a_closed_concession() {
    let cast = recipient_dialogue_cast();
    let quote = "The signal is silver acorn.";
    let report = format!("Inés Vidal told Celia Barr: “{quote}”");
    let first_report =
        "Nora D’Arcy whispered “Stay back!” because she was unsure whether the lock would open";
    for (frame, expected) in [
        (format!("Though {first_report}, {report}"), Some(quote)),
        (format!("Although {first_report},\n{report}"), Some(quote)),
        (format!("Even though {first_report}, {report}"), Some(quote)),
        (format!("Though {first_report}\n{report}"), None),
        (format!("If {first_report}, {report}"), None),
        (format!("Even if {first_report}, {report}"), None),
        (
            format!("Imagine that though {first_report}, {report}"),
            None,
        ),
        (format!("Perhaps though {first_report}, {report}"), None),
        (format!("Though {first_report}, perhaps {report}"), None),
        (
            format!("Though {first_report}, if the captain paid, {report}"),
            None,
        ),
        (
            format!("Though {first_report} if the key fitted, {report}"),
            Some(quote),
        ),
        (
            format!("Though {first_report}, she told Celia Barr: “{quote}”"),
            None,
        ),
        (
            format!(
                "Though {first_report}, Inés Vidal asked Celia Barr: “Is the signal silver acorn?”"
            ),
            None,
        ),
        (format!("Suppose {first_report}. {report}"), Some(quote)),
        (format!("Suppose {first_report}\n\n{report}"), Some(quote)),
        (format!("Suppose {first_report}. Perhaps {report}"), None),
    ] {
        assert_recipient_dialogue_checks(&frame, &cast, expected);
    }
}
