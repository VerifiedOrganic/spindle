use super::*;
use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

async fn narrator_anchor(f: &CraftFixture, excerpt: &str) -> String {
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            excerpt: Some(excerpt.into()),
            content_rating: Some(ContentRating::Explicit),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor
        .id
}

async fn edit_anchor(f: &CraftFixture, id: &str, excerpt: &str) -> ContentRating {
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            anchor_id: Some(id.into()),
            excerpt: Some(excerpt.into()),
            content_rating: Some(ContentRating::General),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor
        .content_rating
}

async fn draft_packet(f: &CraftFixture, scene_id: Option<&str>) -> String {
    let mut input = f.prepare_input(if scene_id.is_some() { 9 } else { 8 });
    input.scene_id = scene_id.map(str::to_owned);
    input.character_ids = vec![f.inez.clone()];
    serde_json::to_string(&f.svc.prepare_scene(input).await.unwrap()).unwrap()
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_keeps_original_sentence_after_suffix_replacement() {
    let f = CraftFixture::new().await;
    let original = "Follow the captain's private route past the submerged markers.";
    let id = narrator_anchor(&f, original).await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    assert!(draft_packet(&f, Some(&explicit)).await.contains(original));

    let appended = format!("{original} Lower the first blue flag.");
    assert_eq!(
        edit_anchor(&f, &id, &appended).await,
        ContentRating::Explicit
    );
    assert!(!draft_packet(&f, None).await.contains(original));

    let revised = format!("{original} Count three white lanterns.");
    let rating = edit_anchor(&f, &id, &revised).await;
    let general_has_original = draft_packet(&f, None).await.contains(original);
    assert!(draft_packet(&f, Some(&explicit)).await.contains(&revised));

    let fresh = "Rusted chains rattle on the empty landing.";
    assert_eq!(edit_anchor(&f, &id, fresh).await, ContentRating::General);
    assert!(draft_packet(&f, None).await.contains(fresh));
    assert_eq!(
        (rating, general_has_original),
        (ContentRating::Explicit, false),
        "replacing an appended sentence changed clearance for the original cue"
    );
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_original_sentence_after_suffix_replacement() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    let original = "Follow the captain's private route past the submerged markers.";
    let profile = |line: &str| CharacterVoiceProfileData {
        established_in_scene_id: Some(source.clone()),
        example_lines: vec![line.into()],
        ..Default::default()
    };

    f.set_voice(&f.inez, profile(original)).await;
    assert!(draft_packet(&f, Some(&explicit)).await.contains(original));
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let appended = format!("{original} Lower the first blue flag.");
    f.set_voice(&f.inez, profile(&appended)).await;
    assert!(!draft_packet(&f, None).await.contains(original));

    let revised = format!("{original} Count three white lanterns.");
    f.set_voice(&f.inez, profile(&revised)).await;
    let general_has_original = draft_packet(&f, None).await.contains(original);
    assert!(draft_packet(&f, Some(&explicit)).await.contains(&revised));

    let fresh = "Rusted chains rattle on the empty landing.";
    f.set_voice(&f.inez, profile(fresh)).await;
    assert!(draft_packet(&f, None).await.contains(fresh));
    assert!(
        !general_has_original,
        "replacing an appended sentence rebound the original profile example"
    );
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_keeps_embedded_phrase_through_edits() {
    let f = CraftFixture::new().await;
    let original = "Someone spilled red dye underneath the bolted door last winter.";
    let marker = "red dye underneath the bolted door";
    let id = narrator_anchor(&f, original).await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;

    for (edited, visible) in [
        (
            "Tess had hidden red dye underneath  the bolted door for Rowan.",
            "red dye underneath  the bolted door",
        ),
        (
            "In the end red dye underneath the bolted door had dried.",
            marker,
        ),
        (marker, marker),
    ] {
        let rating = edit_anchor(&f, &id, edited).await;
        let general_has_marker = draft_packet(&f, None).await.contains(visible);
        assert!(draft_packet(&f, Some(&explicit)).await.contains(visible));
        assert_eq!(
            (rating, general_has_marker),
            (ContentRating::Explicit, false)
        );
    }

    let fresh = "The painted door rattled.";
    assert_eq!(edit_anchor(&f, &id, fresh).await, ContentRating::General);
    assert!(draft_packet(&f, None).await.contains(fresh));
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_short_quoted_dialogue_through_edits() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    let profile = |line: &str| CharacterVoiceProfileData {
        established_in_scene_id: Some(source.clone()),
        example_lines: vec![line.into()],
        ..Default::default()
    };
    f.set_voice(
        &f.inez,
        profile("The captain whispered, “Wait!” The waves rose."),
    )
    .await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);

    for (edited, retained) in [
        ("Inez cried, “Wait!” The shutters opened.", "“Wait!”"),
        ("Wait!", "Wait!"),
    ] {
        f.set_voice(&f.inez, profile(edited)).await;
        assert!(draft_packet(&f, Some(&explicit)).await.contains(retained));
        assert!(!draft_packet(&f, None).await.contains(retained));
    }

    let fresh = "Leave before the last bell.";
    f.set_voice(&f.inez, profile(fresh)).await;
    assert!(draft_packet(&f, None).await.contains(fresh));
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_allows_a_shared_ordinary_lead_in() {
    let f = CraftFixture::new().await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;

    for (original, replacement, expected) in [
        (
            "For the first time, Mara admitted who paid for the false alibi.",
            "For the first time, sunlight reached the kitchen rafters.",
            ContentRating::General,
        ),
        (
            "At the same moment, she buried a note below the hearth.",
            "At the same moment, she heard branches brush the window.",
            ContentRating::General,
        ),
        (
            "At the sealed window, Mara buried a note below the hearth.",
            "At the sealed window, a hinge gave way.",
            ContentRating::Explicit,
        ),
        (
            "For the next hour, deep red dye seeped beneath the bolted door.",
            "For the next hour, deep red dye seeped into the carpet.",
            ContentRating::Explicit,
        ),
    ] {
        let id = narrator_anchor(&f, original).await;
        assert!(draft_packet(&f, Some(&explicit)).await.contains(original));
        assert!(!draft_packet(&f, None).await.contains(original));

        let rating = edit_anchor(&f, &id, replacement).await;
        assert!(
            draft_packet(&f, Some(&explicit))
                .await
                .contains(replacement)
        );
        let public = expected == ContentRating::General;
        assert_eq!(
            (rating, draft_packet(&f, None).await.contains(replacement)),
            (expected, public),
            "unexpected clearance for {replacement:?}"
        );
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_short_dialogue_before_adjacent_punctuation() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    let profile = |line: &str| CharacterVoiceProfileData {
        established_in_scene_id: Some(source.clone()),
        example_lines: vec![line.into()],
        ..Default::default()
    };
    let dialogue = "“Oxblood ledger!”";
    f.set_voice(
        &f.inez,
        profile("The stranger called, “Oxblood ledger!” A gull rose."),
    )
    .await;
    assert!(draft_packet(&f, Some(&explicit)).await.contains(dialogue));
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    assert!(!draft_packet(&f, None).await.contains(dialogue));

    for edited in [
        "Inez mouthed “Oxblood ledger!”—then hurried past the stairs.",
        "On cue she repeated “Oxblood ledger!”, as a sail fell.",
        "Oxblood ledger!",
    ] {
        f.set_voice(&f.inez, profile(edited)).await;
        assert!(draft_packet(&f, Some(&explicit)).await.contains(edited));
        assert!(!draft_packet(&f, None).await.contains("Oxblood ledger!"));
    }

    let fresh = "Oxblood ledgers piled up in the workshop.";
    f.set_voice(&f.inez, profile(fresh)).await;
    assert!(draft_packet(&f, None).await.contains(fresh));
}

async fn assert_short_quote_retention(original: &str, edited: &str, retained: &str, fresh: &str) {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    let profile = |line: &str| CharacterVoiceProfileData {
        established_in_scene_id: Some(source.clone()),
        example_lines: vec![line.into()],
        ..Default::default()
    };

    f.set_voice(&f.inez, profile(original)).await;
    assert!(draft_packet(&f, Some(&explicit)).await.contains(retained));
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    assert!(!draft_packet(&f, None).await.contains(retained));

    f.set_voice(&f.inez, profile(edited)).await;
    assert!(
        draft_packet(&f, Some(&explicit))
            .await
            .contains(&serde_json::to_string(edited).unwrap())
    );
    let general_has_retained = draft_packet(&f, None).await.contains(retained);

    f.set_voice(&f.inez, profile(fresh)).await;
    assert!(draft_packet(&f, None).await.contains(fresh));
    assert!(
        !general_has_retained,
        "General drafting exposed {retained:?}"
    );
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_short_multi_sentence_quote() {
    assert_short_quote_retention(
        "«Freeze! Row!»",
        "Mara signaled «Freeze! Row!»—then snapped the lantern shut.",
        "Freeze! Row!",
        "The tide would freeze the harbor by morning.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_short_multi_sentence_quote_with_new_wrappers() {
    assert_short_quote_retention(
        r#"Alix called "Run! Hide!", and the sentries turned."#,
        "‘Run! Hide!’ she called from under the quay.",
        "Run! Hide!",
        "The dog could run and hide beneath the wagon.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_short_multi_sentence_quote_with_contraction() {
    assert_short_quote_retention(
        "'Don't! Wait', he said beside the fire.",
        "The boy read ‘Don't! Wait’ carved beneath the lintel.",
        "Don't! Wait",
        "The drummer didn't wait for the signal.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_a_bare_example_quoted_in_an_edit() {
    assert_short_quote_retention(
        "Kneel! Rise!",
        "At the door Inez repeated «Kneel! Rise!»—then took a bow.",
        "Kneel! Rise!",
        "The director wrote «Kneel! Rise sooner» on the back of the program.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_a_single_quote_after_s_before_attribution() {
    for edited in [
        "Through the grille, ‘Look! Glass’ came the call from upstairs.",
        "Through the grille, ‘Look! Glass’ came the call. ‘Stand clear’, another voice added.",
        "The recorder played 'Look! Glass' before 'Stand clear' cut it off.",
    ] {
        assert_short_quote_retention(
            "Ros said, “Look! Glass”, before the latch moved.",
            edited,
            "Look! Glass",
            "Inez answered, ‘Look for green glass’ over the radio.",
        )
        .await;
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_a_single_quote_before_a_nested_quote() {
    assert_short_quote_retention(
        "Ros said, “Look! Glass”, before the latch moved.",
        "The recorder played 'Look! Glass' before '“Stand clear”' cut it off.",
        "Look! Glass",
        "Inez answered, ‘Look for green glass’ over the radio.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_nested_quote_punctuation() {
    assert_short_quote_retention(
        "Ros repeated ‘Look! “Glass”’, before the latch moved.",
        "Through the grille, «Look! “Glass”» came the call from upstairs.",
        "Look! “Glass”",
        "The next signal was ‘Look for the glass’, in Ros's voice.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_allows_plural_possessives_inside_quotes() {
    let f = CraftFixture::new().await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    for (original, replacement) in [
        (
            "Alix recalled 'Stop! Bells' owners refused', with a sigh.",
            "Mara remembered 'Stop! Bells' makers charged extra' after dark.",
        ),
        (
            "Alix recalled ‘Stop! Bells’ owners refused’, with a sigh.",
            "Mara remembered ‘Stop! Bells’ makers charged extra’ after dark.",
        ),
    ] {
        let id = narrator_anchor(&f, original).await;
        assert!(
            draft_packet(&f, Some(&explicit))
                .await
                .contains(&serde_json::to_string(original).unwrap())
        );
        assert_eq!(
            edit_anchor(&f, &id, replacement).await,
            ContentRating::General
        );
        assert!(
            draft_packet(&f, None)
                .await
                .contains(&serde_json::to_string(replacement).unwrap())
        );
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_allows_shared_words_without_a_quote_passage() {
    let f = CraftFixture::new().await;
    for (original, replacement) in [
        (
            "Bran preferred his masters' old dogs' company.",
            "Jon boycotted his neighbors' old dogs' owners.",
        ),
        (
            "Mara's sketch was titled ‘Dock’ beside the rusted crane.",
            "A child's sock lay by the ‘Dock’ sign at the gate.",
        ),
        (
            "The chalk mark read “3.5” before the match.",
            "Inez saw “3.5” on the jar beside the door.",
        ),
        (
            "Hold fast above the flooded lock.",
            "Hold fast until the other boat reaches shore.",
        ),
        (
            "Mara whispered “Hold fast” while the crew disembarked.",
            "Hold fast as the day boats turn toward the locks.",
        ),
    ] {
        let id = narrator_anchor(&f, original).await;
        assert_eq!(
            edit_anchor(&f, &id, replacement).await,
            ContentRating::General
        );
        assert!(draft_packet(&f, None).await.contains(replacement));
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_unpunctuated_example_inside_quotes() {
    assert_short_quote_retention(
        "Hold fast",
        "Mara whispered “Hold fast” before the lighthouse went dark.",
        "Hold fast",
        "Inez called “Hold faster” from the prow.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_unpunctuated_quote_as_entire_example() {
    assert_short_quote_retention(
        "Mara whispered “Hold fast” before the lighthouse went dark.",
        "Hold fast",
        "Hold fast",
        "Mara whispered “Hold faster” before taking the lead.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_unpunctuated_quote_across_wrappers() {
    assert_short_quote_retention(
        "The mate said «Hold fast» as the lamp went out.",
        "Inez answered ‘Hold fast’ and checked the knot.",
        "Hold fast",
        "A steward cried ‘Hold faster’ from below.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_quote_before_outside_possessive() {
    for quoted in [
        "The slate read ‘Go! Pass’ over the sailors’—rather than the captain’s—berths.",
        "The slate read 'Go! Pass' over the sailors'—rather than the captain's—berths.",
    ] {
        assert_short_quote_retention("“Go! Pass”", quoted, "Go! Pass", "“Go! Past”").await;
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_quote_removed_from_outside_possessive() {
    assert_short_quote_retention(
        "The slate read ‘Go! Pass’ over the sailors’—rather than the captain’s—berths.",
        "Go! Pass",
        "Go! Pass",
        "The clerk crossed out ‘Go! Past’ on another chalkboard.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_exact_quote_after_internal_possessive() {
    assert_short_quote_retention(
        "“Dogs’ beds”",
        "A note read ‘Dogs’ beds’ over the kennel.",
        "Dogs’ beds",
        "Inez erased ‘Dogs’ sheds’ while the clouds gathered.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_allows_shared_ambiguous_quote_prefix() {
    let f = CraftFixture::new().await;
    // The marks after Bells are genuine possessives. Each longer quote
    // also ends in s, so neither possible prefix has independent support.
    let original =
        "The clerk wrote ‘Stop! Bells’ owners turned towards the captains’ inside the ledger.";
    let replacement = "A mate said ‘Stop! Bells’ makers deserted their crews’ near the bow.";
    let id = narrator_anchor(&f, original).await;
    assert_eq!(
        edit_anchor(&f, &id, replacement).await,
        ContentRating::General
    );
    assert!(draft_packet(&f, None).await.contains(replacement));
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_allows_internal_possessives_before_asides() {
    let f = CraftFixture::new().await;
    let original = "Alix said ‘Red flags’—not blue pennants’—owners scattered’, with a sigh.";
    let replacement =
        "Mara recalled ‘Red flags’—rather than yellow banners’—makers charged extra’.";
    let id = narrator_anchor(&f, original).await;
    assert_eq!(
        edit_anchor(&f, &id, replacement).await,
        ContentRating::General
    );
    assert!(draft_packet(&f, None).await.contains(replacement));
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_only_closing_apostrophe_in_both_versions() {
    assert_short_quote_retention(
        "The slate read ‘Go! Pass’ over a dark cleat.",
        "The log showed ‘Go! Pass’ beneath the chart.",
        "Go! Pass",
        "A deckhand wrote ‘Go! Past’ behind the mast.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_only_close_before_another_quote() {
    assert_short_quote_retention(
        "She wrote 'Hold this' over the tiller and 'Red light' below.",
        "He read 'Hold this' beside the faded 'White sail' sign.",
        "Hold this",
        "A guest wrote 'Hold these' before stepping ashore.",
    )
    .await;
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_protects_a_quoted_name_with_the_only_closer() {
    let f = CraftFixture::new().await;
    let original = "At trial, ‘Stop! Bells’ owners refused to testify.";
    let replacement = "Later, ‘Stop! Bells’ makers charged extra.";
    let id = narrator_anchor(&f, original).await;
    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    assert_eq!(
        edit_anchor(&f, &id, replacement).await,
        ContentRating::Explicit
    );
    assert!(!draft_packet(&f, None).await.contains("Stop! Bells"));
    assert!(
        draft_packet(&f, Some(&explicit))
            .await
            .contains(replacement)
    );
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_allows_real_possessives_inside_a_longer_quotation() {
    let f = CraftFixture::new().await;
    for (original, replacement) in [
        (
            "At trial, ‘Stop! Bells’ owners refused to testify’ was struck from the record.",
            "Later, ‘Stop! Bells’ makers charged extra’ drew laughter.",
        ),
        (
            "She called ‘Wait! Dogs’ ears are like sails’ as I leaned closer.",
            "He sang ‘Wait! Dogs’ feet run on rails’ outside the shop.",
        ),
    ] {
        let id = narrator_anchor(&f, original).await;
        assert_eq!(
            edit_anchor(&f, &id, replacement).await,
            ContentRating::General
        );
        assert!(draft_packet(&f, None).await.contains(replacement));
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_distinguishes_a_possessive_prefix_from_a_complete_quote()
 {
    for (prefix, line) in [
        (
            "The clerk wrote ‘Stop! Bells’ owners turned towards the shipmate’, and shut the ledger.",
            "A mate painted “Stop! Bells” on the hull.",
        ),
        (
            "She wrote 'Red flags' owners gathered', then crossed it out.",
            "One placard read «Red flags» along the bottom.",
        ),
    ] {
        for (original, replacement) in [(prefix, line), (line, prefix)] {
            let f = CraftFixture::new().await;
            let id = narrator_anchor(&f, original).await;
            assert_eq!(
                edit_anchor(&f, &id, replacement).await,
                ContentRating::General
            );
            assert!(draft_packet(&f, None).await.contains(replacement));
        }
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_a_quote_before_an_independent_genitive() {
    for edit in [
        "The words ‘Go! Pass’ were my parents’.",
        "Those words 'Go! Pass' were the contestants', of course.",
        "Chalked on the tiller, ‘Go! Pass’ was once the old pilots’ motto.",
    ] {
        assert_short_quote_retention(
            "One buoy displayed “Go! Pass” as a warning.",
            edit,
            "Go! Pass",
            "The sign ‘Go! Past’ is now the club's.",
        )
        .await;
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_keeps_reframed_dialogue_before_a_second_possessive() {
    let original = "One buoy displayed “Go! Pass” as a warning.";
    let edited = "The slogan 'Go! Pass' is the competitors', by all accounts.";
    for (first, second) in [(original, edited), (edited, original)] {
        let f = CraftFixture::new().await;
        let id = narrator_anchor(&f, first).await;
        assert_eq!(edit_anchor(&f, &id, second).await, ContentRating::Explicit);
        assert!(!draft_packet(&f, None).await.contains("Go! Pass"));
        assert_eq!(
            edit_anchor(&f, &id, "Their sign read ‘Go! Past’ by the quay.").await,
            ContentRating::General
        );
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_keeps_a_cue_before_parenthesized_ellipses() {
    for edit in [
        "He wrote 'Go! Pass' in blue ('...if you must' in pencil).",
        "She wrote 'Go! Pass' in blue ('…if you must' below).",
        "He wrote 'Go! Pass' in blue ('with care' in pencil).",
    ] {
        assert_short_quote_retention(
            "One buoy displayed “Go! Pass” as a warning.",
            edit,
            "Go! Pass",
            "A child wrote 'Go! Past' on the wall.",
        )
        .await;
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_protects_an_entire_cue_at_an_ambiguous_plural_close() {
    let contextual = "She painted ‘Take turns’ below her cousins’.";
    for standalone in ["Take turns", "“Take turns”"] {
        for (original, edit) in [(standalone, contextual), (contextual, standalone)] {
            let f = CraftFixture::new().await;
            let id = narrator_anchor(&f, original).await;
            assert_eq!(edit_anchor(&f, &id, edit).await, ContentRating::Explicit);
            assert!(!draft_packet(&f, None).await.contains("Take turns"));
        }
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_accepts_changed_text_after_a_definite_possessive() {
    let f = CraftFixture::new().await;
    let id = narrator_anchor(&f, "“Take turns”").await;
    let new = "The coach wrote ‘Take turns’ duration into account’, then handed back the pen.";
    assert_eq!(edit_anchor(&f, &id, new).await, ContentRating::General);
    assert!(draft_packet(&f, None).await.contains(new));
}

#[tokio::test]
async fn scene_craft_voice_retention_profile_protects_contextual_dialogue_beside_a_genitive() {
    for edit in [
        "The words ‘Go! Pass’ had always been my parents’.",
        "The slogan 'Go! Pass' really was the competitors', by all accounts.",
        "She copied ‘Go! Pass’ below the deckhands’.",
        "The stencil ‘Go! Pass’ hung beside the swimmers’.",
    ] {
        assert_short_quote_retention(
            "One buoy displayed “Go! Pass” as a warning.",
            edit,
            "Go! Pass",
            "The chalkboard now said ‘Go! Past’ along the bottom.",
        )
        .await;
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_prioritizes_an_exact_quote_at_competing_plural_endings()
{
    // The text can also be read as one longer quote containing a
    // possessive. With two possible closes, the separate exact quotation
    // supplies evidence for the earlier one. Compare the singular ending
    // in the definite-closer test, where there is no competing genitive.
    for (a, b) in [
        (
            "The clerk wrote ‘Stop! Bells’ owners turned towards the shipmates’, and shut the ledger.",
            "A mate painted “Stop! Bells” on the hull.",
        ),
        (
            "The words ‘Go! Pass’ had always been my parents’.",
            "One buoy displayed “Go! Pass” as a warning.",
        ),
        (
            "The slogan 'Go! Pass' really was the competitors', by all accounts.",
            "One buoy displayed “Go! Pass” as a warning.",
        ),
    ] {
        for (original, edited) in [(a, b), (b, a)] {
            let f = CraftFixture::new().await;
            let explicit = f.save_scene(9, ContentRating::Explicit).await;
            let id = narrator_anchor(&f, original).await;
            assert_eq!(edit_anchor(&f, &id, edited).await, ContentRating::Explicit);
            assert!(!draft_packet(&f, None).await.contains(edited));
            assert!(draft_packet(&f, Some(&explicit)).await.contains(edited));
        }
    }
}

#[tokio::test]
async fn scene_craft_voice_retention_anchor_requires_exact_evidence_for_a_possible_genitive() {
    let original = "One buoy displayed “Go! Pass” as a warning.";
    for changed in [
        "The words ‘Go! Past’ had always been my parents’.",
        "The slogan 'Go! Past' really was the competitors', by all accounts.",
    ] {
        let f = CraftFixture::new().await;
        let id = narrator_anchor(&f, original).await;
        assert_eq!(edit_anchor(&f, &id, changed).await, ContentRating::General);
        assert!(draft_packet(&f, None).await.contains(changed));
    }
}
