use super::*;

fn directive(note: &str) -> StyleDirective {
    StyleDirective::assemble(
        "Thriller",
        "novel",
        "The light fails at dawn.",
        vec![note.into()],
        vec![],
        vec![],
        None,
    )
}

fn check_craft(d: &StyleDirective, comedy: bool, fast: bool, hooks: bool, decline: bool) {
    let mismatches = craft_mismatches(d, comedy, fast, hooks, decline);
    assert!(
        mismatches.is_empty(),
        "{d:?}\n(surface, actual, expected): {mismatches:?}"
    );
}

fn craft_mismatches(
    d: &StyleDirective,
    comedy: bool,
    fast: bool,
    hooks: bool,
    decline: bool,
) -> Vec<(&'static str, bool, bool)> {
    let intent = d.intent();
    let text = d.render_markdown().unwrap();
    let questions = d.target_reader_questions();
    let hits = d.scan(&StyleScanInput {
        prose: "They let go.\n\nThat night he sat alone with the hollow ache of everything he had lost, and let the quiet settle over him like snow.",
        declared_tone: Some("Quiet, contained, grief beat"),
        is_chapter_end: true,
        content_rating: None,
    });
    let actual = [
        ("comedy intent", intent.wants_comedy, comedy),
        ("pace intent", intent.wants_fast_pacing, fast),
        ("hook intent", intent.wants_hook_endings, hooks),
        ("hook rejection", intent.declines_hooks, decline),
        (
            "comedy advice",
            text.contains("If the scene is not funny"),
            comedy,
        ),
        ("pace advice", text.contains("Keep the pacing punchy"), fast),
        (
            "ending advice",
            text.contains("If a chapter-ending scene closes"),
            hooks,
        ),
        (
            "comedy reader question",
            questions.iter().any(|s| s.starts_with("Comedy delivery:")),
            comedy,
        ),
        (
            "ending reader question",
            questions.iter().any(|s| s.starts_with("Hook ending:")),
            hooks,
        ),
        (
            "tone finding",
            hits.iter().any(|h| h.kind == "declared_tone_conflict"),
            comedy || fast,
        ),
        (
            "ending finding",
            hits.iter().any(|h| h.kind == "contemplative_ending"),
            hooks,
        ),
    ];
    actual
        .into_iter()
        .filter(|(_, found, wanted)| found != wanted)
        .collect()
}

#[test]
fn clause_polarity_is_local_to_the_requested_feature() {
    for (note, comedy, fast) in [
        ("No comedy but keep the pacing fast.", false, true),
        ("COMEDY! Avoid fast-paced scenes.", true, false),
        ("Avoid comedy and fast pacing.", false, false),
        ("Don’t use comedy. Fast pacing is essential.", false, true),
        ("No comedy — keep fast pacing.", false, true),
        ("No jokes, but keep this fast-paced.", false, true),
        ("Not only funny but fast-paced.", true, true),
        ("Without humour, avoid snappy pacing.", false, false),
        ("Fast pacing is forbidden. Keep it funny.", true, false),
        ("No: comedy or fast pacing.", false, false),
        (
            "Use a touch of dry humour. Keep tactical alerts punchy.",
            false,
            false,
        ),
        ("Snappy dialogue, slow and deliberate pacing.", false, false),
        ("Fast pacing only in the chase.", false, false),
        ("Keep the pacing punchy and the scenes funny.", true, true),
        ("The laughing gull sat quietly on a hook.", false, false),
    ] {
        check_craft(&directive(note), comedy, fast, false, false);
    }
}

#[test]
fn ending_signals_do_not_leak_from_openings_or_general_tone() {
    for (note, hooks, decline) in [
        ("A quiet opening. End on a cliffhanger.", true, false),
        (
            "Quiet openings but close each chapter on a hook.",
            true,
            false,
        ),
        (
            "Reflective narrator. Each chapter ends on a hook.",
            true,
            false,
        ),
        ("Use an opening hook, with quiet endings.", false, true),
        ("Hook the reader on the first page.", false, false),
        ("Each chapter opens with a hook.", false, false),
        ("A reflective opening.", false, false),
        ("End every chapter with a quiet moment.", false, true),
        ("Avoid cliffhangers, even after a chase.", false, true),
        ("Cliffhangers are forbidden.", false, true),
        ("Not every chapter needs a hook.", false, true),
        (
            "Not every reader likes the ending. Use cliffhangers.",
            true,
            false,
        ),
        ("No quiet endings. Use hooks.", true, false),
        ("Use hooks. No hooks.", false, true),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn scope_and_boundaries_override_weak_keywords_without_erasing_author_text() {
    let mut d = directive("No comedy. Avoid fast pacing. End on a hook.");
    d.genre = "Comedy thriller".into();
    d.promise = "A fast-paced page-turner.".into();
    d.boundaries = vec!["No comedy or fast pacing.".into()];
    d.narrator_voice = Some(NarratorVoice {
        chapter_ending_style: Some("Quiet resolution".into()),
        ..Default::default()
    });
    check_craft(&d, false, false, false, true);
    assert!(d.render_markdown().unwrap().contains(&d.boundaries[0]));
    d.style_notes = vec!["A reflective, quiet ending.".into()];
    d.narrator_voice.as_mut().unwrap().chapter_ending_style = Some("Always end on a hook.".into());
    check_craft(&d, false, false, true, false);
}

#[test]
fn explicit_genre_exclusions_do_not_request_positive_mandates() {
    let mut d = directive("No progression, avoid stat sheets. No science fiction.");
    d.boundaries = vec!["Avoid spicy romance.".into()];
    let intent = d.intent();
    assert!(!intent.wants_progression && !intent.wants_litrpg && !intent.wants_scifi);
    assert!(!intent.wants_explicit_nsfw);
    assert!(d.target_reader_questions().is_empty());
    let mixed =
        directive("No stat sheets but use progression. No comedy, lean into science fiction.");
    let intent = mixed.intent();
    assert!(intent.wants_progression && intent.wants_scifi);
    assert!(!intent.wants_litrpg && !intent.wants_comedy);
}

#[test]
fn narrator_density_and_pace_can_decline_a_genre_default() {
    let mut d = directive("Keep an eye on the tide.");
    d.genre = "Fast-paced comedy thriller".into();
    d.narrator_voice = Some(NarratorVoice {
        comedy_density: Some("None".into()),
        pacing_feel: Some("Slow and contemplative".into()),
        ..Default::default()
    });
    check_craft(&d, false, false, false, false);
    d.narrator_voice = None;
    check_craft(&d, true, true, false, false);
}

#[test]
fn prohibitions_stop_at_an_independent_instruction() {
    check_craft(
        &directive("No comedy and keep the pacing fast."),
        false,
        true,
        false,
        false,
    );
    check_craft(
        &directive("Quiet opening and a hook ending."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("Do not use slapstick or comedy. Add a cliffhanger."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("Do not use snappy dialogue. Fast pace throughout."),
        false,
        true,
        false,
        false,
    );
}

#[test]
fn negative_lists_extend_until_an_independent_request() {
    for (note, comedy, fast, hooks, decline) in [
        (
            "No comedy, fast pacing, or cliffhangers.",
            false,
            false,
            false,
            true,
        ),
        (
            "Avoid: fast pacing, comedy and hooks.",
            false,
            false,
            false,
            true,
        ),
        (
            "No comedy, fast pacing is essential.",
            false,
            true,
            false,
            false,
        ),
        (
            "No comedy, keep fast pacing and use hooks.",
            false,
            true,
            true,
            false,
        ),
        (
            "Use fast pacing instead of comedy.",
            false,
            true,
            false,
            false,
        ),
        (
            "Use comedy rather than fast pacing.",
            true,
            false,
            false,
            false,
        ),
        (
            "No fast pacing, but keep it funny.",
            true,
            false,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, fast, hooks, decline);
    }
}

#[test]
fn full_directive_boundary_rejects_even_a_distant_feature() {
    for boundary in [
        "Do not make this a comedy.",
        "Do not make any scene in this novel a comedy.",
        "Never turn one of the chapters in the second volume into a comedy.",
        "Do not make any passage in the whole book fast-paced.",
    ] {
        let mut d = directive("The harbour goes still.");
        d.boundaries = vec![boundary.into()];
        check_craft(&d, false, false, false, false);
        assert!(d.render_markdown().unwrap().contains(boundary));
    }
    check_craft(&directive("Make this a comedy."), true, false, false, false);
}

#[test]
fn full_directive_coordination_separates_new_predicates_from_shared_lists() {
    for (note, comedy, pace) in [
        ("No comedy. Fast pacing is essential.", false, true),
        ("No comedy and fast pacing is essential.", false, true),
        ("Avoid comedy and fast pacing.", false, false),
        ("No comedy and fast pacing.", false, false),
        ("No fast pacing and comedy is required.", true, false),
        ("Avoid comedy and fast pacing in the dark.", false, false),
        ("Comedy and fast pacing are prohibited.", false, false),
        ("No comedy or fast pacing is allowed.", false, false),
        ("No comedy and the pacing must be fast.", false, true),
    ] {
        check_craft(&directive(note), comedy, pace, false, false);
    }
}

#[test]
fn full_directive_single_chapter_pace_cannot_become_a_book_wide_mandate() {
    for note in [
        "Keep the opening fast-paced.",
        "Keep chapter one fast-paced.",
        "Keep the first chapter fast-paced.",
        "Use fast pacing in chapter 12.",
        "Use fast pacing for scenes 2 and 3.",
        "A fast-paced prologue.",
        "Use fast pacing only during the chase.",
    ] {
        check_craft(&directive(note), false, false, false, false);
    }
    for note in [
        "Keep every chapter fast-paced.",
        "Make the entire book fast-paced.",
        "Use fast pacing throughout the novel.",
    ] {
        check_craft(&directive(note), false, true, false, false);
    }
}

#[test]
fn full_directive_distinct_pace_signals_do_not_borrow_the_other_targets_scope() {
    for (note, fast) in [
        ("Use fast pacing throughout.", true),
        ("Use snappy dialogue and fast pacing throughout.", true),
        ("Use fast pacing throughout and snappy dialogue.", true),
        ("Use snappy dialogue and punchy one-liners.", false),
        ("Keep the dialogue snappy and the book fast-paced.", true),
        ("Keep the dialogue snappy and punchy.", false),
        ("Keep the scenes fast-paced and the dialogue snappy.", true),
        ("Avoid snappy dialogue and use fast pacing.", true),
    ] {
        check_craft(&directive(note), false, fast, false, false);
    }
}

#[test]
fn full_directive_hook_stays_with_its_target_across_a_relative_clause() {
    for (note, hook) in [
        (
            "End every chapter with a hook that raises a new question.",
            true,
        ),
        (
            "End every chapter with a hook that opens a new question.",
            true,
        ),
        ("End on a hook which begins the next mystery.", true),
        ("Open on a hook and end with an answer.", false),
        ("Open every chapter with a hook that ends a dispute.", false),
        (
            "End every chapter with an answer and open the next with a hook.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, false, hook, false);
    }
}

#[test]
fn full_directive_subjects_and_positions_are_independent_of_their_vocabulary() {
    for (note, pace) in [
        ("No comedy and fast pacing is the goal.", true),
        ("No comedy and a fast pace is critical.", true),
        ("Comedy and fast pacing are not allowed.", false),
        ("Make chapter eleven fast-paced.", false),
        ("Make the eighth chapter fast-paced.", false),
        ("Keep the second act fast-paced.", false),
        ("A fast-paced chapter near the middle.", false),
        ("Use snappy, punchy dialogue.", false),
        ("Keep dialogue and banter punchy.", false),
        ("Use fast pacing across the whole book.", true),
        ("Keep each chapter fast-paced.", true),
        ("Keep the chapters fast-paced.", true),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_coordinated_pace_modifiers_share_their_noun() {
    for (note, pace) in [
        ("Use snappy dialogue.", false),
        ("Use snappy and punchy dialogue.", false),
        ("Prefer punchy or fast-paced banter.", false),
        ("Use snappy, expressive, and punchy dialogue.", false),
        ("Use snappy and punchy narration.", true),
        ("Keep the dialogue snappy and punchy.", false),
        (
            "Use snappy and punchy dialogue and fast pacing throughout.",
            true,
        ),
        ("Use snappy dialogue and fast pacing throughout.", true),
        ("Keep the novel fast-paced and the dialogue snappy.", true),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_distinguishes_whole_work_ranges_from_local_ranges() {
    for (note, pace) in [
        ("Keep fast pacing throughout the entire novel.", true),
        (
            "Keep fast pacing from the first scene to the final scene.",
            true,
        ),
        (
            "Keep the pacing punchy from the opening chapter through the last chapter.",
            true,
        ),
        ("Use fast pacing from the prologue to the epilogue.", true),
        (
            "Keep fast pacing from the first scene to the final scene of chapter two.",
            false,
        ),
        (
            "Use fast pacing from the first scene to the third scene.",
            false,
        ),
        (
            "Use fast pacing from chapter two to the final chapter.",
            false,
        ),
        ("Keep the market scene fast-paced.", false),
        ("Keep fast pacing from scene 2 to scene 5.", false),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_ending_predicate_can_follow_the_hook_description() {
    for (note, hooks, decline) in [
        ("A hook should end each chapter.", true, false),
        (
            "A hook that teases a new mystery should end each chapter.",
            true,
            false,
        ),
        (
            "A hook which opens a new question must close every chapter.",
            true,
            false,
        ),
        (
            "A hook that should end the argument must open every chapter.",
            false,
            false,
        ),
        (
            "A hook that should open a question must end each chapter.",
            true,
            false,
        ),
        (
            "End each chapter with a hook that opens a new question.",
            true,
            false,
        ),
        (
            "Open every chapter with a hook that should end a dispute.",
            false,
            false,
        ),
        (
            "A hook that opens a mystery should not end every chapter.",
            false,
            true,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn directive_scope_polarity_resets_for_purpose_and_survives_complements() {
    for (note, pace) in [
        ("Keep the overall pacing fast.", true),
        (
            "Avoid crowded exposition to keep the overall pacing fast.",
            true,
        ),
        (
            "Do not front-load exposition in order to keep the pacing fast.",
            true,
        ),
        ("Avoid crowded exposition so that the pacing is fast.", true),
        (
            "Avoid crowded exposition to keep the first chapter fast-paced.",
            false,
        ),
        ("Avoid crowded exposition to avoid fast pacing.", false),
        ("Do not try to make the whole novel fast-paced.", false),
        (
            "Never ask the narrator to make the novel fast-paced.",
            false,
        ),
        (
            "Do not make any scene in this entire novel fast-paced.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_pace_modifiers_keep_their_subject_with_adverbs() {
    for (note, pace) in [
        (
            "Keep the dialogue snappy and punchy throughout the book.",
            false,
        ),
        ("Use especially snappy and punchy dialogue.", false),
        ("Keep the whole novel snappy and punchy throughout.", true),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_relative_predicate_preserves_unicode_spacing() {
    check_craft(
        &directive("A hook that teases an idea\u{a0}should end each chapter."),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn directive_scope_a_question_inside_the_description_is_not_the_main_predicate() {
    for (note, hooks) in [
        (
            "A hook that asks who should end each chapter belongs at the opening.",
            false,
        ),
        (
            "A hook that asks who should open each chapter must end each chapter.",
            true,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, false);
    }
}

#[test]
fn directive_scope_purpose_has_its_own_pace_target() {
    for (note, pace) in [
        (
            "Avoid lengthy dialogue to keep the overall pacing fast.",
            true,
        ),
        (
            "Avoid lengthy dialogue to keep the opening fast-paced.",
            false,
        ),
        ("Keep fast pacing to make dialogue feel urgent.", true),
        (
            "Do not order the narrator to make the novel fast-paced.",
            false,
        ),
        ("Do not promise to make the novel fast-paced.", false),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_ranges_allow_elided_units_and_keep_qualified_endpoints_local() {
    for (note, pace) in [
        ("Keep fast pacing from the first to the final scene.", true),
        (
            "Keep fast pacing from scene one through the final scene.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the book.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the festival.",
            false,
        ),
        (
            "Keep the banter punchy from the first to the final scene.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_relative_placement_accepts_parenthetical_and_positional_forms() {
    for (note, hooks) in [
        (
            "A hook, which teases a new question, should end each chapter.",
            true,
        ),
        (
            "A hook that opens a mystery belongs at the end of each chapter.",
            true,
        ),
        (
            "A hook, which ends the dispute, should open each chapter.",
            false,
        ),
        (
            "A hook that ends a dispute belongs at the start of each chapter.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, false);
    }
}

#[test]
fn directive_scope_purpose_polarity_applies_to_hook_endings() {
    for (note, hooks, decline) in [
        (
            "Avoid lengthy wrap-ups to end each chapter with a hook.",
            true,
            false,
        ),
        ("Avoid trying to end each chapter with a hook.", false, true),
        ("Do not end each chapter with a hook.", false, true),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn directive_scope_infinitive_inside_a_prohibited_object_inherits_the_prohibition() {
    for (note, hooks, decline) in [
        (
            "Avoid trying to end every chapter with a hook.",
            false,
            true,
        ),
        (
            "Avoid the temptation to end every chapter with a hook.",
            false,
            true,
        ),
        (
            "Avoid any pressure to close each chapter with a hook.",
            false,
            true,
        ),
        (
            "Do not give the narrator permission to end every chapter on a hook.",
            false,
            true,
        ),
        (
            "Avoid lengthy wrap-ups to end every chapter with a hook.",
            true,
            false,
        ),
        (
            "Avoid the lengthy wrap-ups to end every chapter with a hook.",
            true,
            false,
        ),
        (
            "Avoid the urge to over-explain in order to end every chapter with a hook.",
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn directive_scope_relative_adverbs_do_not_change_an_established_placement() {
    for (note, hooks) in [
        (
            "End each chapter with a hook that opens the story to a new interpretation.",
            true,
        ),
        (
            "End each chapter with a hook that also opens the story to a new interpretation.",
            true,
        ),
        (
            "Each chapter ends on a hook that in turn opens the scene to new questions.",
            true,
        ),
        (
            "Open each chapter with a hook that briefly ends the story of a secondary character.",
            false,
        ),
        (
            "A hook that also opens the story to a new interpretation should end each chapter.",
            true,
        ),
        (
            "A hook that briefly ends the story of a secondary character should open each chapter.",
            false,
        ),
        ("A hook that also ends the story is hard to write.", false),
    ] {
        check_craft(&directive(note), false, false, hooks, false);
    }
}

#[test]
fn directive_scope_locative_range_endpoints_keep_their_container() {
    for (note, pace) in [
        (
            "Keep fast pacing from the first scene to the final scene of the flashback.",
            false,
        ),
        (
            "Keep fast pacing from the first scene to the final scene in the flashback.",
            false,
        ),
        (
            "Keep fast pacing from the first scene to the final scene within the dream sequence.",
            false,
        ),
        (
            "Keep fast pacing from the first scene to the final scene during the retrospective.",
            false,
        ),
        (
            "Keep fast pacing from the first scene to the final scene in the novel.",
            true,
        ),
        (
            "Keep fast pacing from the first chapter to the last chapter within the whole work.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene in this book's flashback.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_nested_complements_keep_the_governing_polarity() {
    for (note, hooks, decline) in [
        (
            "Avoid the temptation to ask the narrator to end every chapter with a hook.",
            false,
            true,
        ),
        (
            "Avoid dense exposition to help the narrator end every chapter with a hook.",
            true,
            false,
        ),
        (
            "Avoid dense exposition to allow the narrator to end every chapter with a hook.",
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn directive_scope_prior_position_words_do_not_count_as_governing_placement() {
    for (note, hooks) in [
        (
            "In the opening notes for the series a hook that raises a new mystery should end each chapter.",
            true,
        ),
        (
            "In the ending notes for the series a hook that ends a dispute should open each chapter.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, false);
    }
}

#[test]
fn directive_scope_whole_work_range_accepts_a_separate_manner_qualification() {
    for (note, pace) in [
        (
            "Keep fast pacing from the first scene to the final scene in the book without flattening the prose.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene in the book during the flashback.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_whole_work_modifiers_preserve_a_global_range() {
    for (note, pace) in [
        (
            "Keep fast pacing from the first scene to the final scene of the novel.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the novel as a whole.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of this manuscript in its entirety.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the novel overall.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the flashback as a whole.",
            false,
        ),
        (
            "Keep fast pacing from the first scene to the final scene in this book's flashback as a whole.",
            false,
        ),
        (
            "Keep fast pacing from the first scene to the final scene in the book as a whole during the flashback.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_infinitives_selected_by_an_adjective_inherit_polarity() {
    for (note, hooks, decline) in [
        ("Never allow hooks at chapter endings.", false, true),
        (
            "Never feel obliged to allow hooks at chapter endings.",
            false,
            true,
        ),
        (
            "Do not feel pressured to close every chapter with a hook.",
            false,
            true,
        ),
        (
            "The narrator should not be tempted by the outline to end every chapter with a hook.",
            false,
            true,
        ),
        (
            "Avoid dense exposition to allow the narrator to end every chapter with a hook.",
            true,
            false,
        ),
        (
            "Never feel obliged to explain every puzzle in order to end every chapter with a hook.",
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn directive_scope_modal_complements_keep_the_negation() {
    for (note, hooks, decline) in [
        ("Never require hooks at chapter endings.", false, true),
        (
            "The narrator does not have to end every chapter with a hook.",
            false,
            true,
        ),
        (
            "The narrator does not have to explain every puzzle so as to end every chapter with a hook.",
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn directive_scope_manner_can_mention_a_local_unit_without_limiting_the_range() {
    for (note, pace) in [
        (
            "Keep fast pacing from the first scene to the final scene of the novel as a whole without losing momentum.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the novel as a whole without rushing the dialogue.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the novel as a whole without the opening chapter.",
            false,
        ),
        (
            "Keep the dialogue snappy from the first scene to the final scene of the novel as a whole without rushing the narration.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_possessive_have_does_not_select_a_purpose() {
    for note in [
        "Avoid adding more twists to keep the overall pacing fast.",
        "Avoid adding more twists than we already have to keep the overall pacing fast.",
    ] {
        check_craft(&directive(note), false, true, false, false);
    }
}

#[test]
fn directive_scope_contracted_negation_governs_the_same_complement() {
    for note in [
        "The narrator is not obliged to allow hooks at chapter endings.",
        "The narrator isn’t obliged to allow hooks at chapter endings.",
        "The narrator didn’t have to end every chapter with a hook.",
    ] {
        check_craft(&directive(note), false, false, false, true);
    }
}

#[test]
fn directive_scope_pace_cues_inside_manner_keep_their_own_target() {
    for (note, pace) in [
        (
            "Keep fast pacing from the first scene to the final scene of the novel as a whole without rushing the dialogue.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the novel as a whole without making the dialogue snappy.",
            true,
        ),
        (
            "Keep fast pacing from the first scene to the final scene of the novel as a whole without making the novel fast-paced.",
            false,
        ),
    ] {
        check_craft(&directive(note), false, pace, false, false);
    }
}

#[test]
fn directive_scope_contracted_correlative_preserves_comedy() {
    for note in [
        "This is not only a comedy but a romance.",
        "This isn’t only a comedy but a romance.",
    ] {
        check_craft(&directive(note), true, false, false, false);
    }
}

#[test]
fn directive_scope_contracted_independent_predicate_rejects_pace() {
    for note in [
        "No comedy and fast pacing is unwanted.",
        "No comedy and fast pacing isn’t wanted.",
    ] {
        check_craft(&directive(note), false, false, false, false);
    }
}

#[test]
fn directive_scope_contracted_independent_predicate_rejects_hooks() {
    for note in [
        "No comedy and no cliffhanger at the end of each chapter.",
        "No comedy and a cliffhanger at the end of each chapter isn’t desired.",
    ] {
        check_craft(&directive(note), false, false, false, true);
    }
}

#[test]
fn directive_scope_passive_rejection_preserves_independent_polarity() {
    for (note, comedy, pace) in [
        ("No comedy and fast pacing is desired.", false, true),
        ("Don't use comedy and fast pacing is desired.", false, true),
        ("No comedy and fast pacing is not wanted.", false, false),
        (
            "Comedy is wanted and fast pacing isn't wanted.",
            true,
            false,
        ),
        ("Fast pacing is not wanted. Keep fast pacing.", false, false),
        ("Fast pacing isn't wanted. Keep fast pacing.", false, false),
        ("Comedy and fast pacing are not wanted.", false, false),
        ("Comedy and fast pacing aren't wanted.", false, false),
    ] {
        check_craft(&directive(note), comedy, pace, false, false);
    }
}

#[test]
fn directive_scope_passive_hook_rejection_stays_with_its_placement() {
    for (note, hooks, decline) in [
        (
            "No comedy and a cliffhanger at the end of each chapter is desired.",
            true,
            false,
        ),
        (
            "No comedy and a cliffhanger at the end of each chapter is not desired.",
            false,
            true,
        ),
        (
            "A cliffhanger at the opening of each chapter isn't desired. Use ending hooks.",
            true,
            false,
        ),
        (
            "A cliffhanger at the end of each chapter isn't desired. Use ending hooks.",
            false,
            true,
        ),
        ("Hooks at chapter endings aren't wanted.", false, true),
    ] {
        check_craft(&directive(note), false, false, hooks, decline);
    }
}

#[test]
fn directive_scope_correlation_and_purpose_preserve_governing_negation() {
    for (note, comedy, hooks, decline) in [
        (
            "This isn't a comedy. Use hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "This isn't only a comedy but a romance. No ending hooks.",
            true,
            false,
            true,
        ),
        (
            "The narrator didn't have to explain every puzzle so as to end every chapter with a hook.",
            false,
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, decline);
    }
}

#[test]
fn reader_additive_negative_action_does_not_request_comedy() {
    check_craft(
        &directive("Don't use comedy in the narration or in the dialogue."),
        false,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Don't only remove comedy from the narration. Remove it from the dialogue too."),
        false,
        false,
        false,
        false,
    );
}

#[test]
fn reader_additive_negative_action_does_not_request_hooks() {
    check_craft(
        &directive("Don't use hooks at chapter endings."),
        false,
        false,
        false,
        true,
    );
    check_craft(
        &directive(
            "We shouldn’t only cut hooks at chapter endings. Remove them from scene transitions too.",
        ),
        false,
        false,
        false,
        true,
    );
}

#[test]
fn reader_previous_project_comedy_prohibition_does_not_override_current_intent() {
    check_craft(
        &directive("Make this version a comedy."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Comedy was forbidden in my last novel. Make this version a comedy."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_previous_project_hook_prohibition_does_not_override_current_intent() {
    check_craft(
        &directive("Use hooks at chapter endings in this novel."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive(
            "Hooks at chapter endings were prohibited in the previous book. Use hooks at chapter endings in this novel.",
        ),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_advice_distinguishes_a_removal_from_an_instruction_to_keep_the_feature() {
    for (note, comedy, hooks, declined) in [
        ("Remove all comedy from the narration.", false, false, false),
        ("Cut the hooks at chapter endings.", false, false, true),
        ("Omit comedy and chapter-ending hooks.", false, false, true),
        ("Do not remove the comedy.", true, false, false),
        ("Never cut hooks at chapter endings.", false, true, false),
        (
            "Keep comedy and cut hooks at chapter endings.",
            true,
            false,
            true,
        ),
        (
            "Cut hooks at chapter endings and keep the comedy.",
            true,
            false,
            true,
        ),
        ("Cut to a funny scene.", true, false, false),
        (
            "Not only funny but also a chapter-ending hook.",
            true,
            true,
            false,
        ),
        (
            "Don't only use hooks at chapter endings. Use them in the middle too.",
            false,
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_advice_ignores_comparisons_only_when_they_describe_past_work() {
    for (note, comedy, hooks, declined) in [
        (
            "In my previous book, comedy was forbidden. Make this one funny.",
            true,
            false,
            false,
        ),
        (
            "In the earlier draft, chapter-ending hooks were banned. End every chapter with a hook.",
            false,
            true,
            false,
        ),
        (
            "The last novel was a comedy. This book is a tragedy.",
            false,
            false,
            false,
        ),
        (
            "Like my previous book, make this a comedy.",
            true,
            false,
            false,
        ),
        (
            "Keep the hooks at chapter endings as in my last book.",
            false,
            true,
            false,
        ),
        (
            "Comedy was forbidden in my previous novel and still is. Comedy is popular.",
            false,
            false,
            false,
        ),
        (
            "No comedy in this book. My previous novel was a comedy.",
            false,
            false,
            false,
        ),
        (
            "Hooks at chapter endings are prohibited in this book. Use hooks at chapter endings.",
            false,
            false,
            true,
        ),
        (
            "Comedy was forbidden. Make this a comedy.",
            false,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_planning_page_turner_is_not_a_single_page_direction() {
    for (note, fast, hooks) in [
        (
            "fast-paced page-turner with cliffhanger endings",
            true,
            true,
        ),
        ("This novel is a page-turner.", true, false),
        ("Make this a page turner.", true, false),
        ("Not a page-turner.", false, false),
        ("Just the first page is fast-paced.", false, false),
        ("Page three should read like a page-turner.", false, false),
        ("Turn each page into a page-turner.", true, false),
        ("No page-turners here.", false, false),
    ] {
        check_craft(&directive(note), false, fast, hooks, false);
    }
}

#[test]
fn reader_advice_actions_do_not_reverse_a_separate_request_or_location() {
    for (note, comedy, hooks, declined) in [
        ("Remove the prologue from this comedy.", true, false, false),
        ("Use a jump cut to a funny moment.", true, false, false),
        ("Cut away to the funny narrator.", true, false, false),
        (
            "Cut the narrator's jokes to make the dialogue funny.",
            true,
            false,
            false,
        ),
        (
            "Omit all the chapter-ending hooks and keep comedy.",
            true,
            false,
            true,
        ),
        (
            "Cut comedy, satire, and hooks at chapter endings.",
            false,
            false,
            true,
        ),
        (
            "Please remove the forced comedy and add hooks at chapter endings.",
            false,
            true,
            false,
        ),
        ("Don't cut to a funny scene.", false, false, false),
        ("Do not cut the hooks or comedy.", true, true, false),
        (
            "Keep comedy and do not use hooks at chapter endings.",
            true,
            false,
            true,
        ),
        (
            "Do not use comedy and do not remove hooks at chapter endings.",
            false,
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_prior_work_may_share_a_line_with_the_current_contract() {
    for (note, comedy, hooks, declined) in [
        (
            "Comedy was forbidden in the previous book, make this a comedy.",
            true,
            false,
            false,
        ),
        (
            "Comedy was banned in my last novel and I want comedy in this one.",
            true,
            false,
            false,
        ),
        (
            "My last book was a comedy, keep the chapter-ending hooks.",
            false,
            true,
            false,
        ),
        (
            "In my last novel, comedy was banned, but use hooks at chapter endings now.",
            false,
            true,
            false,
        ),
        (
            "Comedy is still forbidden as it was in my last novel. Make this a comedy.",
            false,
            false,
            false,
        ),
        (
            "My previous book was a romance. Comedy was forbidden in this book.",
            false,
            false,
            false,
        ),
        (
            "The previous chapter was a comedy. Keep it funny.",
            true,
            false,
            false,
        ),
        (
            "In this novel comedy was forbidden. Make it funny.",
            false,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_directives_retaining_a_separate_hook_is_affirmative() {
    check_craft(
        &directive("Keep the prologue and retain hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("Cut the prologue and retain hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_directives_explicit_current_direction_can_reference_the_past() {
    check_craft(
        &directive("Keep the comedy we had in the last book."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Bring back the comedy we had in the last book."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_directives_additive_only_after_the_removal_verb() {
    check_craft(
        &directive("Do not use comedy. Keep the romance."),
        false,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Don't remove only the comedy. Take out the romance too."),
        false,
        false,
        false,
        false,
    );
}

#[test]
fn reader_directives_follow_the_object_of_each_action() {
    for (note, comedy, hooks, declined) in [
        (
            "Don't remove the only comedy in the novel.",
            true,
            false,
            false,
        ),
        (
            "Do not cut only the hooks. Drop the jokes too.",
            false,
            false,
            true,
        ),
        (
            "Don't cut the only hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Keep the prologue and remove hooks at chapter endings.",
            false,
            false,
            true,
        ),
        (
            "Remove the epilogue and restore the comedy.",
            true,
            false,
            false,
        ),
        (
            "Drop the comedy and bring back the hooks.",
            false,
            true,
            false,
        ),
        (
            "Restore hooks at chapter endings like we had in my last novel.",
            false,
            true,
            false,
        ),
        (
            "Remove hooks at chapter endings like we had in my last novel.",
            false,
            false,
            true,
        ),
        (
            "The comedy we had in the last book made readers smile.",
            false,
            false,
            false,
        ),
        ("My last novel used to include comedy.", false, false, false),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_directives_additive_only_after_a_positive_verb() {
    check_craft(
        &directive("Do not include only comedy. Use romance too."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Do not include the only comedy scene."),
        false,
        false,
        false,
        false,
    );
}

#[test]
fn reader_scope_keeps_a_past_cut_in_the_past() {
    check_craft(
        &directive(
            "In my last novel, I removed the comedy I had written for the prologue. Keep the comedy this time.",
        ),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive(
            "In my last novel, I cut the comedy I had written for the prologue. Keep the comedy this time.",
        ),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_scope_shares_the_prohibition_across_listed_verbs() {
    check_craft(
        &directive("Do not add gore or insert profanity. Do not remove hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("Do not add gore, insert profanity, or remove hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_scope_keeps_an_embedded_action_inside_the_ban() {
    check_craft(
        &directive(
            "Avoid scenes where characters insult each other and use comedy to belittle the victims.",
        ),
        false,
        false,
        false,
        false,
    );
    check_craft(
        &directive(
            "Avoid scenes where characters insult each other and bring comedy into the victims' suffering.",
        ),
        false,
        false,
        false,
        false,
    );
}

#[test]
fn reader_scope_keeps_a_committed_ban_before_a_new_action() {
    check_craft(
        &directive("No gore or comedy. Bring back the hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("No gore, comedy, and bring back the hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_scope_lists_distinguish_shared_prohibitions_from_new_requests() {
    for (note, comedy, hooks, declined) in [
        (
            "Do not add gore, remove hooks at chapter endings, or cut the comedy.",
            true,
            true,
            false,
        ),
        (
            "Do not add gore or remove hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "No gore, please keep the comedy and retain the hooks.",
            true,
            true,
            false,
        ),
        (
            "No gore, avoid comedy, and keep the hooks.",
            false,
            true,
            false,
        ),
        (
            "Cut gore, comedy and hooks from the novel.",
            false,
            false,
            true,
        ),
        (
            "Cut the comedy we had in my last book, and retain the hooks.",
            false,
            true,
            false,
        ),
        (
            "In my last novel, I cut the comedy. Keep the comedy this time.",
            true,
            false,
            false,
        ),
        (
            "I still cut comedy as I did in the last book. Keep it funny.",
            false,
            false,
            false,
        ),
        (
            "In my last novel, I had comedy. Bring back the hooks.",
            false,
            true,
            false,
        ),
        (
            "Bring back the comedy I cut from the last book.",
            true,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_scope_shared_action_does_not_extend_to_a_choice_of_nouns() {
    check_craft(
        &directive("Do not use gore, keep the comedy or satire."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Do not use gore, add obscenities or cut the comedy."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_compound_past_object_in_polite_request() {
    check_craft(
        &directive("Please bring back the comedy I cut from my last book."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Could you bring back the comedy I removed from my last book?"),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Could you bring back the comedy I cut from my last book?"),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_compound_past_object_in_volitional_request() {
    check_craft(
        &directive("I'd like to bring back the comedy I removed from my last book."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("I'd like to bring back the comedy I cut from my last book."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_compound_explicit_please_ends_where_clause() {
    check_craft(
        &directive(
            "Avoid scenes where the characters argue, and please retain hooks at chapter endings.",
        ),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive(
            "Avoid scenes where the characters argue and please retain hooks at chapter endings.",
        ),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_compound_explicit_author_clause_ends_where_clause() {
    check_craft(
        &directive("Avoid scenes where the characters argue. I want the book to be a comedy."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Avoid scenes where the characters argue and I want the book to be a comedy."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_compound_or_inside_an_affirmative_object_does_not_expand_ban() {
    check_craft(
        &directive("Do not use gore. Keep the comedy when characters relax or make dinner."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Do not use gore, keep the comedy when characters relax or make dinner."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_compound_requests_keep_their_own_action_and_subject() {
    for (note, comedy, hooks, declined) in [
        (
            "Could you bring back the comedy we had in my last book?",
            true,
            false,
            false,
        ),
        (
            "I would like to restore the comedy we had in the last draft.",
            true,
            false,
            false,
        ),
        (
            "In my last book I cut the comedy. Make this one funny.",
            true,
            false,
            false,
        ),
        (
            "Cut the comedy that worked in the last book.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where people shout and would you please keep the hooks at chapter endings?",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where characters argue and use comedy to mock each other.",
            false,
            false,
            false,
        ),
        (
            "Do not use gore, keep comedy while they rest or make dinner.",
            true,
            false,
            false,
        ),
        (
            "Do not use gore, keep comedy in scenes where they dance or make dinner.",
            true,
            false,
            false,
        ),
        (
            "Do not use gore, insert a scene where they fight, or cut the hooks.",
            false,
            true,
            false,
        ),
        (
            "Do not use gore, add profanity or remove hooks at chapter endings.",
            false,
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_clause_scope_past_cut_after_other_work_introduction() {
    check_craft(
        &directive("In my last book I cut the comedy. Keep the comedy this time."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("For my last book I cut the comedy. Keep the comedy this time."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_clause_scope_past_cut_after_possessive_work() {
    check_craft(
        &directive("In my last book I cut the comedy. Keep the comedy this time."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive("In my last book's first revision I cut the comedy. Keep the comedy this time."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_clause_scope_where_clause_with_first_person_scene_subject() {
    check_craft(
        &directive(
            "Avoid scenes where the narrators walk onstage and use comedy to humiliate the guest.",
        ),
        false,
        false,
        false,
        false,
    );
    check_craft(
        &directive("Avoid scenes where I walk onstage and we use comedy to humiliate the guest."),
        false,
        false,
        false,
        false,
    );
}

#[test]
fn reader_clause_scope_demonstrative_is_part_of_main_list_item() {
    check_craft(
        &directive("Do not use gore, add an insult or remove hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("Do not use gore, add that insult or remove hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_clause_scope_nominal_as_is_part_of_main_list_item() {
    check_craft(
        &directive("Do not use gore, add filler profanity or remove hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("Do not use gore, use profanity as filler or remove hooks at chapter endings."),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_clause_scope_prior_work_scope_tracks_the_main_predicate() {
    for (note, comedy, hooks, declined) in [
        (
            "Keep the comedy this time. For my last book, I cut the comedy.",
            true,
            false,
            false,
        ),
        (
            "For my last book's early revision, we cut hooks at chapter endings. Retain the hooks this time.",
            false,
            true,
            false,
        ),
        (
            "During my previous draft's revision I cut all hooks. Use hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "For my last book's first revision, please cut the comedy. Keep this book funny.",
            false,
            false,
            false,
        ),
        (
            "For my last book, we still cut hooks at chapter endings. Keep the hooks this time.",
            false,
            false,
            true,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_clause_scope_embedded_subjects_are_not_author_requests() {
    for (note, comedy, hooks, declined) in [
        (
            "Avoid scenes where we walk onstage and I use comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where I walk onstage and we keep hooks at chapter endings.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where I walk onstage and we use comedy to humiliate the guest. Keep the book funny.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where I sing and we'd like to keep hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where I sing and we should keep hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where I sing and you keep the hooks at chapter endings.",
            false,
            false,
            false,
        ),
        (
            "I cut the epilogue and we use comedy to defuse tension.",
            true,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_clause_scope_alternatives_follow_their_governing_action() {
    for (note, comedy, hooks, declined) in [
        (
            "Do not use profanity as filler, add that insult or remove hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Do not add that insult, remove hooks at chapter endings or use profanity as filler.",
            false,
            true,
            false,
        ),
        (
            "Do not use gore, use profanity as filler, or remove hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Do not use gore, keep comedy as the cast unwind or make dinner.",
            true,
            false,
            false,
        ),
        (
            "Do not use gore, keep comedy in scenes that our narrators stage or make up.",
            true,
            false,
            false,
        ),
        (
            "Do not use gore, keep comedy after dinner or remove hooks at chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Do not use gore, add that insult or remove hooks at chapter endings, please keep comedy when they relax or make dinner.",
            true,
            true,
            false,
        ),
        (
            "Do not use gore and remove hooks at chapter endings or add that insult.",
            false,
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, declined);
    }
}

#[test]
fn reader_clause_scope_each_shared_action_has_its_own_polarity() {
    for note in [
        "Do not use gore, use comedy or remove hooks at chapter endings.",
        "Do not use gore, remove hooks at chapter endings or use comedy.",
        "Do not remove hooks at chapter endings or use comedy.",
        "Do not use gore, use comedy, and remove hooks at chapter endings.",
        "Do not use gore, remove hooks at chapter endings, and use comedy.",
    ] {
        check_craft(&directive(note), false, false, true, false);
    }
}

#[test]
fn reader_clause_scope_relative_subject_and_nominal_genitive_keep_different_scopes() {
    for (note, comedy, hooks) in [
        (
            "Do not use gore, use profanity as the narrator's voice or remove hooks at chapter endings.",
            false,
            true,
        ),
        (
            "Do not use gore, keep comedy in scenes that start without tension or make the reader uncomfortable.",
            true,
            false,
        ),
        (
            "Do not use gore, keep comedy with characters who bicker or make dinner.",
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, false);
    }
}

#[test]
fn reader_clause_scope_prior_context_can_contain_an_action_noun() {
    check_craft(
        &directive(
            "For my previous draft's final cut of chapter two, we cut hooks at chapter endings. Keep the hooks this time.",
        ),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_clause_scope_embedded_predicate_keeps_its_scoped_subject() {
    check_craft(
        &directive("Avoid scenes where I sing and the narrator is expected to use comedy."),
        false,
        false,
        false,
        false,
    );
}

#[test]
fn reader_clause_scope_singular_subordinate_subject_owns_its_alternative() {
    check_craft(
        &directive("Do not use gore, keep comedy when the narrator speaks or makes dinner."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive(
            "Do not use gore, keep comedy when the narrator paused or cut to another scene.",
        ),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_direction_scope_author_need_after_avoided_scene() {
    check_craft(
        &directive(
            "Avoid scenes where the characters argue and I need every chapter to end on a cliffhanger.",
        ),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_direction_scope_author_need_for_comedy_after_avoided_scene() {
    check_craft(
        &directive(
            "Avoid scenes where the narrators walk onstage and we need the book to be a comedy.",
        ),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_direction_scope_instead_makes_the_second_action_affirmative() {
    check_craft(
        &directive("Do not use gore and use comedy instead."),
        true,
        false,
        false,
        false,
    );
}

#[test]
fn reader_direction_scope_instead_preserves_affirmative_hook_action() {
    check_craft(
        &directive("Do not end chapters in gore and use cliffhangers instead."),
        false,
        false,
        true,
        false,
    );
}

#[test]
fn reader_direction_scope_possessive_prior_work_keeps_ongoing_hook_ban() {
    check_craft(
        &directive(
            "In my previous draft's ending cliffhangers are still forbidden, keep the pacing fast.",
        ),
        false,
        true,
        false,
        true,
    );
}

#[test]
fn reader_direction_scope_possessive_prior_work_keeps_ongoing_comedy_ban() {
    check_craft(
        &directive(
            "In my last book's final revision comedy is still off limits, keep the pacing fast. Make the book funny.",
        ),
        false,
        true,
        false,
        false,
    );
}

#[test]
fn reader_direction_scope_control_with_explicit_markers() {
    check_craft(
        &directive(
            "Avoid scenes where the characters argue and I need to keep hooks at chapter endings.",
        ),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("Do not use gore. Use comedy instead."),
        true,
        false,
        false,
        false,
    );
    check_craft(
        &directive(
            "In my previous draft's ending, cliffhangers are still forbidden, keep the pacing fast.",
        ),
        false,
        true,
        false,
        true,
    );
}

#[test]
fn reader_direction_scope_coordinator_order_does_not_promote_a_avoided_noun() {
    check_craft(
        &directive(
            "Avoid gore and comedy and keep the pacing fast and the ending should have hooks.",
        ),
        false,
        true,
        true,
        false,
    );
}

#[test]
fn reader_direction_scope_coordinator_order_does_not_reverse_ending_polarity() {
    check_craft(
        &directive(
            "Avoid gore and cliffhangers and keep the pacing fast and the comedy should be dry.",
        ),
        true,
        true,
        false,
        true,
    );
}

#[test]
fn reader_direction_scope_need_follows_the_author_subject() {
    for (note, comedy, fast, hooks) in [
        (
            "Avoid scenes where I panic and the narrators need the book to be a comedy.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the narrators need hooks at chapter endings and I need a fast-paced novel.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where we bicker and I need a comedy that gives every character room to breathe.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the narrators sing and we use comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the narrators sing, and we need the book to be a comedy.",
            true,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, fast, hooks, false);
    }
}

#[test]
fn reader_direction_scope_replacement_stays_with_its_own_action() {
    for (note, comedy, fast, hooks, decline) in [
        (
            "Do not use gore and instead use comedy.",
            true,
            false,
            false,
            false,
        ),
        (
            "Do not use gore, and use comedy instead.",
            true,
            false,
            false,
            false,
        ),
        (
            "Do not end chapters on a quiet beat and use cliffhangers or hooks instead.",
            false,
            false,
            true,
            false,
        ),
        (
            "Do not use gore, add profanity or remove hooks at chapter endings, and use comedy instead.",
            true,
            false,
            true,
            false,
        ),
        (
            "Do not use scenes where narrators use gore and use comedy instead.",
            false,
            false,
            false,
            false,
        ),
        (
            "Do not use gore and do not use comedy instead.",
            false,
            false,
            false,
            false,
        ),
        (
            "Do not use comedy or end chapters on cliffhangers.",
            false,
            false,
            false,
            true,
        ),
        (
            "Do not use gore. Instead, keep the pacing fast.",
            false,
            true,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, fast, hooks, decline);
    }
}

#[test]
fn reader_direction_scope_noun_led_prior_work_preserves_only_ongoing_directions() {
    for (note, comedy, fast, hooks, decline) in [
        (
            "In my earlier manuscript's revised epilogue cliffhangers were forbidden, keep the pacing fast. End every chapter on a cliffhanger.",
            false,
            true,
            true,
            false,
        ),
        (
            "In my earlier manuscript's revised epilogue cliffhangers are still forbidden, keep the pacing fast. End every chapter on a cliffhanger.",
            false,
            true,
            false,
            true,
        ),
        (
            "In my previous draft's funny ending cliffhangers are still forbidden, keep the pacing fast.",
            false,
            true,
            false,
            true,
        ),
        (
            "In my last book's funny final revision, keep the pacing fast.",
            false,
            true,
            false,
            false,
        ),
        (
            "In my last book's final revision cliffhangers are still forbidden and the pacing should be fast.",
            false,
            true,
            false,
            true,
        ),
    ] {
        check_craft(&directive(note), comedy, fast, hooks, decline);
    }
}

#[test]
fn reader_direction_scope_coordinator_keeps_shared_nouns_and_stops_at_each_predicate() {
    for (note, comedy, fast, hooks, decline) in [
        (
            "Avoid comedy and gore and keep the pacing fast and the ending should have hooks.",
            false,
            true,
            true,
            false,
        ),
        (
            "Avoid gore and cliffhangers and keep the pacing fast and the comedy should be dry.",
            true,
            true,
            false,
            true,
        ),
        (
            "Avoid gore and the comedy should be dry and keep the pacing fast.",
            true,
            true,
            false,
            false,
        ),
        (
            "Avoid gore and the comedy should be dry and punchy dialogue should stay at the opening.",
            true,
            false,
            false,
            false,
        ),
        (
            "Avoid gore and comedy, then keep the pacing fast and the ending should have hooks.",
            false,
            true,
            true,
            false,
        ),
        (
            "Cliffhangers and comedy are forbidden, keep the pacing fast.",
            false,
            true,
            false,
            true,
        ),
        (
            "Avoid gore and satire and the comedy should be dry and the ending should have hooks.",
            false,
            false,
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, fast, hooks, decline);
    }
}

#[test]
fn reader_direction_scope_predicate_search_does_not_cross_a_clause_boundary() {
    for (note, comedy, fast, hooks) in [
        (
            "Avoid gore and comedy; the pacing should be fast.",
            false,
            true,
            false,
        ),
        (
            "Avoid gore and comedy or satire but the ending should have hooks.",
            false,
            false,
            true,
        ),
        (
            "Avoid gore and comedy yet the pacing should be fast.",
            false,
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, fast, hooks, false);
    }
}

#[test]
fn reader_direction_scope_positive_predicate_inside_avoided_content_is_not_a_request() {
    for note in [
        "Avoid gore and scenes where the narrator needs comedy and please keep the pacing fast.",
        "Avoid gore, scenes where the narrators need comedy and hooks, and keep the pacing fast.",
        "Avoid gore and dialogue that should be comedic, and please keep the pacing fast.",
    ] {
        check_craft(&directive(note), false, true, false, false);
    }
}

#[test]
fn reader_direction_scope_coordinated_subjects_keep_the_same_predicate() {
    for note in [
        "Cliffhangers and comedy should be forbidden, keep the pacing fast.",
        "Comedy and cliffhangers must be prohibited, keep the pacing fast.",
    ] {
        check_craft(&directive(note), false, true, false, true);
    }
    check_craft(
        &directive("No comedy and the pacing is fast. End on a cliffhanger."),
        false,
        true,
        true,
        false,
    );
}

#[test]
fn reader_direction_scope_replacement_marker_does_not_reach_another_predicate() {
    for (note, comedy, hooks, decline) in [
        (
            "Do not use gore and use comedy and the ending should be quiet instead.",
            false,
            false,
            true,
        ),
        (
            "Do not use gore and use comedy that makes us prefer banter instead.",
            false,
            false,
            false,
        ),
        (
            "Do not use gore and use comedy and cliffhangers instead.",
            true,
            true,
            false,
        ),
        (
            "Do not use gore and use scenes where the characters trade banter and instead use comedy.",
            false,
            false,
            false,
        ),
    ] {
        check_craft(&directive(note), comedy, false, hooks, decline);
    }
}

#[test]
fn reader_direction_scope_later_pronouns_do_not_hide_a_prior_work_predicate() {
    check_craft(
        &directive(
            "In my last book's quiet opening cliffhangers are still forbidden because we need a strong transition, keep the pacing fast.",
        ),
        false,
        true,
        false,
        true,
    );
}

#[test]
fn reader_direction_scope_replacement_preserves_the_preceding_noun_list() {
    check_craft(
        &directive("No gore, comedy, and use cliffhangers instead."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("No comedy, gore, and use cliffhangers instead."),
        false,
        false,
        true,
        false,
    );
    check_craft(
        &directive("No gore, keep the pacing fast, and use comedy instead."),
        true,
        true,
        false,
        false,
    );
}

#[test]
fn reader_direction_scope_retains_present_bans_with_a_continuing_predicate() {
    check_craft(
        &directive(
            "In my earlier manuscript's end chapter cliffhangers remain forbidden, keep the pacing fast.",
        ),
        false,
        true,
        false,
        true,
    );
    check_craft(
        &directive(
            "In my last book's final revision comedy remains off limits, keep the pacing fast. Make the book funny.",
        ),
        false,
        true,
        false,
        false,
    );
    check_craft(
        &directive(
            "In my last book's final revision comedy remains important, keep the pacing fast.",
        ),
        true,
        true,
        false,
        false,
    );
}

#[test]
fn reader_direction_scope_main_request_can_follow_a_relative_description() {
    for (note, fast, hooks) in [
        (
            "Avoid gore and the ending that follows the siege should have hooks.",
            false,
            true,
        ),
        (
            "Avoid gore and the ending that is set at the marina should have hooks.",
            false,
            true,
        ),
        (
            "Avoid gore and dialogue that usually should be comedic, and please keep the pacing fast.",
            true,
            false,
        ),
    ] {
        check_craft(&directive(note), false, fast, hooks, false);
    }
}

#[test]
fn reader_prompt_intent_preserves_scope_across_directions() {
    let mut failures = Vec::new();
    for (note, comedy, hooks, decline) in [
        (
            "For my last book's new edition keep the comedy.",
            true,
            false,
            false,
        ),
        (
            "For my last book's new edition keep the cliffhanger chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where I walk onstage and we need comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where a character says 'I have to insult the guest and I need some comedy to humiliate them'.",
            false,
            false,
            false,
        ),
        (
            "Avoid insults and either a cliffhanger or a hook should close each chapter.",
            false,
            true,
            false,
        ),
        (
            "Avoid profanity and a cliffhanger and dry comedy should carry each chapter ending.",
            true,
            true,
            false,
        ),
        (
            "No gore, then please keep the story funny, and avoid profanity.",
            true,
            false,
            false,
        ),
        (
            "No gore, then please end every chapter on a cliffhanger, and avoid profanity.",
            false,
            true,
            false,
        ),
        (
            "For my last book's new edition, keep the comedy.",
            true,
            false,
            false,
        ),
        (
            "For my last book's new edition, keep the cliffhanger chapter endings.",
            false,
            true,
            false,
        ),
        (
            "Avoid insults. Either a cliffhanger or a hook should close each chapter.",
            false,
            true,
            false,
        ),
        (
            "No gore, please end every chapter on a cliffhanger, and avoid profanity.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where the narrators use comedy. End every chapter on a cliffhanger.",
            false,
            true,
            false,
        ),
        (
            "For my prior version's comedy chapter.",
            false,
            false,
            false,
        ),
        (
            "For my former manuscript's final revision drop hooks at chapter endings. End every chapter on a cliffhanger.",
            false,
            false,
            true,
        ),
        (
            "Avoid insults and both comedy and cliffhangers should be forbidden.",
            false,
            false,
            true,
        ),
        (
            "Avoid scenes where a character says: “I have to insult the guest. I need the book to be a comedy.” Keep the chapter endings tense with cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where a character says 'I'm going to insult the guest, and I need the book to be a comedy'.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where a character says 'I need the book to be a comedy' and we need the book to be a thriller.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where a character says 'I need the book to be a thriller' and we need the book to be a comedy.",
            true,
            false,
            false,
        ),
    ] {
        let mismatches = craft_mismatches(&directive(note), comedy, false, hooks, decline);
        if !mismatches.is_empty() {
            failures.push((note, mismatches));
        }
    }
    assert!(
        failures.is_empty(),
        "style directions with (surface, actual, expected) mismatches: {failures:#?}"
    );
}

#[test]
fn reader_prompt_intent_avoided_scene_purpose_survives_comma_boundaries() {
    for (note, comedy) in [
        (
            "Avoid scenes where I walk onstage, and we need comedy in order to humiliate the guest.",
            false,
        ),
        (
            "Avoid scenes where I walk onstage, and we need comedy in order to humiliate the guest. Keep the story funny.",
            true,
        ),
        (
            "Avoid scenes where I walk onstage, and we need the book to be a comedy.",
            true,
        ),
    ] {
        check_craft(&directive(note), comedy, false, false, false);
    }
}

#[test]
fn reader_prompt_intent_coordinated_modal_denial_governs_both_subjects() {
    check_craft(
        &directive(
            "Avoid profanity and a cliffhanger and dry comedy should not carry each chapter ending.",
        ),
        false,
        false,
        false,
        true,
    );
}

#[test]
fn reader_prompt_intent_distinguishes_scene_scope_from_independent_directions() {
    let mut failures = Vec::new();
    for (note, comedy, hooks, decline) in [
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need the book to be a comedy.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep the witness calm.",
            false,
            false,
            false,
        ),
        (
            "Avoid the gore and the comedy and the chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid the gore and the comedy. The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid gore and both comedy and cliffhangers should be forbidden.",
            false,
            false,
            true,
        ),
        (
            "Avoid scenes where we insult a guest and then we need some comedy before we can escape the room.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest and then we need some comedy to escape the room.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest. Then please keep the story funny.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the villain says “Should I stay?” The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where the villain says “Should I stay?” Then end every chapter on a cliffhanger.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where the villain says “Should I stay?” End every chapter on a cliffhanger.",
            false,
            true,
            false,
        ),
        (
            "For my last book's newest edition do not keep the comedy or the cliffhanger endings.",
            false,
            false,
            true,
        ),
        (
            "For my last book's newest edition, do not keep the comedy or the cliffhanger endings.",
            false,
            false,
            true,
        ),
        (
            "No gore, then keep the story funny, and avoid profanity.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the villain says “I need the book to be a comedy!” and then we need comedy before we can escape the room. The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid the gore and both the comedy and the cliffhangers should be forbidden.",
            false,
            false,
            true,
        ),
        (
            "No gore, then avoid profanity, cliffhangers, and direct insults.",
            false,
            false,
            true,
        ),
        (
            "Avoid scenes where the villain says “Should I stay?” Then do not use gore and use comedy.",
            false,
            false,
            false,
        ),
        (
            "The comedy and the cliffhangers should not carry the chapter ending.",
            false,
            false,
            true,
        ),
        (
            "Avoid scenes where the villain says “Should I stay?” Then don’t end any chapter on a cliffhanger. End each chapter on a cliffhanger.",
            false,
            false,
            true,
        ),
    ] {
        let differences = craft_mismatches(&directive(note), comedy, false, hooks, decline);
        if !differences.is_empty() {
            failures.push((note, differences));
        }
    }
    assert!(
        failures.is_empty(),
        "style direction mismatches: {failures:#?}"
    );
}

fn check_scoped_prompt_directions(cases: &[(&str, bool, bool, bool)]) {
    let mut failures = Vec::new();
    for &(note, comedy, hooks, decline) in cases {
        let differences = craft_mismatches(&directive(note), comedy, false, hooks, decline);
        if !differences.is_empty() {
            failures.push((note, differences));
        }
    }
    assert!(
        failures.is_empty(),
        "style direction mismatches: {failures:#?}"
    );
}

#[test]
fn reader_prompt_intent_manuscript_timing_stays_author_scoped() {
    check_scoped_prompt_directions(&[
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy when the novel shifts to the detective's viewpoint.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy in the novel when it shifts to the detective's viewpoint.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy before each chapter's last scene.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy when we revise the next chapter.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy after the manuscript switches to first person.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy when we revise the next chapter and before its last scene.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest and then we need some comedy before we can distract the story's villain.",
            false,
            false,
            false,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_compound_readers_stay_scene_scoped() {
    check_scoped_prompt_directions(&[
        (
            "Avoid scenes where we insult a guest and then we need some comedy to distract the mind reader so we can escape the room.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest and then we need some comedy to distract the guard so we can escape the room.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest, and then we need some comedy to distract the mind reader so we can escape the room.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest and then we need some comedy to cover the noise from the card reader.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest and then we need some comedy to cover the noise from the keypad.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep our readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep the witness calm and to keep our readers engaged.",
            true,
            false,
            false,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_quoted_subject_keeps_its_predicate() {
    check_scoped_prompt_directions(&[
        (
            "Avoid scenes where “Should I stay?” is what we should ask before using comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where “Should I stay” is what we should ask before using comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where “Should I stay?” should be followed by comedy and ridicule.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where “Should I stay” should be followed by comedy and ridicule.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where “Should I stay?” means we should add comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where “Should I stay” means we should add comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the villain says “Should I stay?” The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where the narrator quietly asks “Should I stay?” The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where the quoted words “Should I stay?” are what we should say before using comedy to humiliate the guest.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the villain politely asks the guard, “Should I stay?” The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where the villain asks the guard, “Should I stay?” The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid scenes where the villain politely asks the guard, “Should I stay?” Then end every chapter on a cliffhanger.",
            false,
            true,
            false,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_definite_subjects_share_modal_after_completed_predicate() {
    check_scoped_prompt_directions(&[
        (
            "The prose should be spare and the comedy and the cliffhangers should not carry each chapter ending.",
            false,
            false,
            true,
        ),
        (
            "The prose should be spare. The comedy and the cliffhangers should not carry each chapter ending.",
            false,
            false,
            true,
        ),
        (
            "Keep the prose concise and the comedy and the cliffhangers should not carry each chapter ending.",
            false,
            false,
            true,
        ),
        (
            "Keep the prose concise. The comedy and the cliffhangers should not carry each chapter ending.",
            false,
            false,
            true,
        ),
        (
            "The prose should be spare and the cliffhangers and the comedy should not carry each chapter ending.",
            false,
            false,
            true,
        ),
        (
            "Avoid the gore and the comedy and the chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "The prose should be spare and expressive and the cliffhangers and the comedy should not carry each chapter ending.",
            false,
            false,
            true,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_recognizes_audience_role_without_scene_objects() {
    check_scoped_prompt_directions(&[
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep younger readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to appeal to readers.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy so that younger readers stay engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we insult a guest and then we need some comedy to cover the noise from the card reader.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we need to bluff and then we need some comedy to appeal to the mind reader.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the guest panics and we need comedy to calm the witness and so that older readers stay engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we lure the worker away and then we need some comedy to fool the meter reader.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep the younger readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to appeal to younger readers.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need some comedy to keep the meter reader talking while we slip past him.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need some comedy to keep the inspector talking while we slip past him.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need some comedy to distract meter readers checking the gauges outside.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need some comedy to distract the meter readers checking the gauges outside.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need some comedy so that the meter readers checking the gauges do not hear us.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need some comedy so that the inspectors checking the gauges do not hear us.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we distract the owner and then we need some comedy to perform for the meter readers waiting at the gate.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we distract the owner and then we need some comedy to perform for the inspectors waiting at the gate.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we distract the owner and then we need some comedy to perform for more meter readers waiting at the gate.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to perform for less experienced readers.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep slower readers engaged.",
            true,
            false,
            false,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_distinguishes_scene_events_from_work_timing() {
    check_scoped_prompt_directions(&[
        (
            "Avoid scenes where we tell the guard a scary story and then we need some comedy before the story we're telling him makes him panic.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we steal a book and then we need some comedy before the book falls out of our coat.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we steal a book and then we need some comedy before the guard searches our coat.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy after the manuscript switches to first person.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy when the second chapter opens.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we steal a book and then we need some comedy before the book starts to slide out of our coat.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy after the manuscript switches from third person to first person.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy when the novel opens with the funeral.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy when the second chapter opens with the funeral.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy after the manuscript reaches its midpoint.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy while the manuscript still uses a first-person narrator.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy in the manuscript after it reaches its midpoint.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy after the manuscript changes from past tense into present tense.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we steal a book and then we need some comedy before the book opens with a loud crack.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we conceal a map in a hollow novel and then we need some comedy before the novel opens wide enough to hide it.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we fumble a novelty book and then we need some comedy before the novel closes on my fingers.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy when the novel opens.",
            true,
            false,
            false,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_reads_comparative_audience_directions() {
    check_scoped_prompt_directions(&[
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep less confident readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to reassure more sensitive readers.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy so that less fluent readers can follow the dialogue.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to appeal to more easily distracted readers.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy so that less well-prepared readers can follow the dialogue.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to keep less patient readers engaged.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness humiliates the guest, and we need comedy to reassure more skeptical readers.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need comedy to distract more neighborhood meter readers waiting on the stairs.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we distract the owner and then we need comedy to perform for more copy readers waiting at the gate.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we distract the owner and then we need comedy to entertain more technical manuscript readers checking page counts.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we pick the lock and then we need comedy to keep more utility readers busy until the van arrives.",
            false,
            false,
            false,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_distinguishes_physical_openings_from_narrative_openings() {
    check_scoped_prompt_directions(&[
        (
            "Avoid scenes where we slip the map inside an old novel and then we need some comedy before the novel opens with a crack that gives us away.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we set a tightly bound manuscript down in front of the guard and then we need some comedy before the manuscript opens on the desk and reveals the hidden blade.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we conceal the note inside a battered manuscript, then we need comedy before the manuscript opens with a snap.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we place a battered manuscript by the guard and then we need comedy before the manuscript opens on the stairs.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where we pry loose the clasp and then we need comedy before the novel opens with a rustle of pages.",
            false,
            false,
            false,
        ),
        (
            "Avoid scenes where the witness hides the envelope, and we need comedy when the manuscript opens on the funeral procession.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where the novel's witness humiliates the guest, and we need comedy when the novel opens with the funeral.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we put the novel's narrator in prison, and we need comedy when the novel opens with the funeral.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we place a battered manuscript by the guard, and we need comedy when the novel opens on the funeral procession.",
            true,
            false,
            false,
        ),
        (
            "Avoid scenes where we hide the notes in an old novel and then we need comedy before the novel opens wide enough for the guard to see them.",
            false,
            false,
            false,
        ),
    ]);
}

#[test]
fn reader_prompt_intent_keeps_prohibition_objects_after_request_leads() {
    check_scoped_prompt_directions(&[
        (
            "Please avoid the gore and the comedy and the chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Avoid the gore and the comedy and the chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "We should avoid the gore and the comedy and the chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "Please avoid the gore and the comedy. The chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        (
            "The prose should be spare and the cliffhangers and the comedy should not carry each chapter ending.",
            false,
            false,
            true,
        ),
        (
            "Please avoid gore, comedy, and cliffhangers.",
            false,
            false,
            true,
        ),
        (
            "Please keep the prose concise and the comedy and the cliffhangers should not carry each chapter ending.",
            false,
            false,
            true,
        ),
        (
            "We should not use gore and the comedy and the chapter endings should be cliffhangers.",
            false,
            true,
            false,
        ),
        ("Please don't use gore and use comedy.", false, false, false),
        (
            "Please don't use gore and please use comedy.",
            true,
            false,
            false,
        ),
        (
            "Please don't use gore and instead use comedy.",
            true,
            false,
            false,
        ),
    ]);
}
