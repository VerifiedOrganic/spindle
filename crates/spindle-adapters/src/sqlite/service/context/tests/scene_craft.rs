#[path = "scene_craft/merge_state_scaling.rs"]
mod merge_state_scaling;
#[path = "scene_craft/voice_retained_edits.rs"]
mod voice_retained_edits;

use super::*;
use spindle_core::models::{
    CharacterEmotionalProfileData, CharacterStatePatch, CharacterVoiceProfileData, ContentRating,
    ContextFormat, CreateCharacterInput, CreateLocationInput, CreatePacingConfigInput,
    CreatePacingCurveInput, CreateProjectOutput, CreateRelationshipInput, FlexRange,
    GetChapterBriefingInput, GetSceneContextInput, IntensityPoint, PlanChapterInput,
    PlanChapterSceneInput, PrepareSceneInput, PrepareSceneIntent, SaveSceneDraftInput,
    SetCharacterVoiceProfileInput,
};
use std::collections::BTreeMap;

const SUMMARY: &str = "Inez discovers who altered the ferry log.";
const PURPOSE: &str = "Make readers doubt the rescue before they doubt Inez.";

struct CraftFixture {
    _tmp: tempfile::TempDir,
    svc: SqliteSpindleService,
    project: CreateProjectOutput,
    location: String,
    inez: String,
    rowan: String,
    tess: String,
}

async fn create_project(svc: &SqliteSpindleService, name: &str) -> CreateProjectOutput {
    svc.create_project(CreateProjectInput {
        name: name.into(),
        project_type: "novel".into(),
        genre: "mystery".into(),
        reader_contract: ReaderContract {
            promise: "A coastal mystery".into(),
            style_notes: Vec::new(),
            boundaries: Vec::new(),
        },
    })
    .await
    .unwrap()
}

async fn speaker(
    svc: &SqliteSpindleService,
    project_id: &str,
    name: &str,
    voice_profile: CharacterVoiceProfileData,
    emotional_profile: CharacterEmotionalProfileData,
    initial_state: Option<CharacterStatePatch>,
) -> String {
    svc.create_character(CreateCharacterInput {
        project_id: project_id.into(),
        name: name.into(),
        summary: "A ferry worker.".into(),
        role: "supporting".into(),
        realm: None,
        aliases: Vec::new(),
        voice_profile,
        emotional_profile,
        initial_state,
    })
    .await
    .unwrap()
    .character_id
}

fn voice(tone: &str, sample: &str) -> CharacterVoiceProfileData {
    CharacterVoiceProfileData {
        tone: Some(tone.into()),
        example_lines: vec![sample.into()],
        ..Default::default()
    }
}

impl CraftFixture {
    async fn new() -> Self {
        let (_tmp, svc) = fresh_service().await;
        let project = create_project(&svc, "The Ferryman").await;
        let location = svc
            .create_location(CreateLocationInput {
                project_id: project.project_id.clone(),
                name: "Ferry office".into(),
                kind: "office".into(),
                realm: None,
                summary: "The night dispatcher keeps the log here.".into(),
                initial_state: Default::default(),
            })
            .await
            .unwrap()
            .location_id;
        let inez = speaker(
            &svc,
            &project.project_id,
            "Inez",
            CharacterVoiceProfileData {
                vocabulary: vec!["tide tables".into()],
                sentence_structure: vec!["short imperatives".into()],
                tics: vec!["ends questions with eh".into()],
                forbidden_words: vec!["whatever".into()],
                ..voice("measured", "Check the knot twice.")
            },
            CharacterEmotionalProfileData {
                base_emotions: BTreeMap::from([("unease".into(), serde_json::json!("steady"))]),
                suppressed: vec!["shame".into()],
                triggers: vec!["struck names".into()],
                defense_mechanisms: vec!["counts tools".into()],
                flex_range: Some(FlexRange {
                    low: Some("goes silent".into()),
                    high: Some("interrupts a superior".into()),
                }),
            },
            Some(CharacterStatePatch {
                emotional_state: BTreeMap::from([("hope".into(), serde_json::json!("guarded"))]),
                goals: Some(vec!["find the original log".into()]),
                status: None,
                notes: None,
                source_summary: None,
            }),
        )
        .await;
        let rowan = speaker(
            &svc,
            &project.project_id,
            "Rowan",
            voice("ornate", "A fine hour to borrow trouble."),
            CharacterEmotionalProfileData {
                suppressed: vec!["envy".into()],
                ..Default::default()
            },
            None,
        )
        .await;
        let tess = speaker(
            &svc,
            &project.project_id,
            "Tess",
            voice("dry", "The last captain wore orange."),
            Default::default(),
            None,
        )
        .await;
        svc.create_relationship(CreateRelationshipInput {
            character_a_id: inez.clone(),
            character_b_id: rowan.clone(),
            relationship_type: "former partners".into(),
            initial_trust: 2,
            initial_tension: 8,
            dynamics: vec!["Inez owes Rowan a favor".into()],
        })
        .await
        .unwrap();
        let fixture = Self {
            _tmp,
            svc,
            project,
            location,
            inez,
            rowan,
            tess,
        };
        fixture.plan(3).await;
        fixture
    }

    async fn plan(&self, opening_order: i32) {
        self.svc
            .plan_chapter(PlanChapterInput {
                project_id: self.project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                pov_character_id: Some(self.inez.clone()),
                synopsis: "Inez checks the official rescue record.".into(),
                target_theme_ids: Vec::new(),
                target_conflict_ids: Vec::new(),
                target_plot_line_ids: Vec::new(),
                scenes: vec![
                    self.planned_scene(
                        8,
                        "Inez pockets the original.",
                        "Leave the reader fearing an audit.",
                    ),
                    self.planned_scene(opening_order, SUMMARY, PURPOSE),
                ],
            })
            .await
            .unwrap();
    }

    fn planned_scene(&self, order: i32, summary: &str, purpose: &str) -> PlanChapterSceneInput {
        PlanChapterSceneInput {
            scene_order: order,
            summary: summary.into(),
            beat_structure: vec!["Read the disputed entry".into()],
            character_ids: vec![self.inez.clone(), self.rowan.clone()],
            location_id: Some(self.location.clone()),
            content_rating: Some(ContentRating::General),
            purpose: purpose.into(),
            research_required: None,
            research_tags: Vec::new(),
            explicit_query: None,
        }
    }

    fn prepare_input(&self, order: i32) -> PrepareSceneInput {
        PrepareSceneInput {
            project_id: self.project.project_id.clone(),
            branch_id: None,
            scene_id: None,
            chapter_id: None,
            book_number: Some(1),
            chapter_number: Some(1),
            scene_order: Some(order),
            character_ids: Vec::new(),
            location_id: Some(self.location.clone()),
            intent: Some(PrepareSceneIntent::Draft),
            budget_tokens: Some(24_000),
            research_query: None,
            approved_context: None,
        }
    }

    fn context_input(&self, order: i32) -> GetSceneContextInput {
        GetSceneContextInput {
            project_id: self.project.project_id.clone(),
            chapter_id: None,
            book_number: 1,
            chapter_number: 1,
            scene_order: order,
            character_ids: vec![self.inez.clone(), self.rowan.clone()],
            location_id: self.location.clone(),
            sections: None,
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(24_000),
            token_budget: None,
            max_character_count: None,
        }
    }

    fn briefing_input(&self) -> GetChapterBriefingInput {
        GetChapterBriefingInput {
            project_id: self.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(8),
            character_ids: vec![self.inez.clone()],
            location_id: Some(self.location.clone()),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(24_000),
            recent_chapter_limit: None,
            token_budget: None,
        }
    }

    async fn save_scene(&self, order: i32, rating: ContentRating) -> String {
        self.svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: self.project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: order,
                full_text: "The ferry pulled up to the landing.".into(),
                summary: "The ferry landed.".into(),
                content_rating: rating,
                location_id: Some(self.location.clone()),
                ..Default::default()
            })
            .await
            .unwrap()
            .scene_id
    }

    async fn set_voice(&self, character_id: &str, profile: CharacterVoiceProfileData) {
        self.svc
            .set_character_voice_profile(SetCharacterVoiceProfileInput {
                project_id: self.project.project_id.clone(),
                character_id: character_id.into(),
                branch_id: self.project.branch_id.clone(),
                profile,
            })
            .await
            .unwrap();
    }
}

#[tokio::test]
async fn scene_craft_keeps_distinct_stored_character_cues_and_time_correct_state() {
    use spindle_core::models::CommitCharacterStateInput;

    let f = CraftFixture::new().await;
    let later_scene = f.save_scene(8, ContentRating::General).await;
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(later_scene),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::from([("hope".into(), serde_json::json!("gone"))]),
                goals: Some(vec!["burn the duplicate".into()]),
                status: None,
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();

    let prepared = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    let inez = &prepared
        .scene
        .characters
        .iter()
        .find(|c| c.character_id == f.inez)
        .unwrap();
    let rowan = &prepared
        .scene
        .characters
        .iter()
        .find(|c| c.character_id == f.rowan)
        .unwrap();
    assert_eq!(inez.emotional_state["hope"], "guarded");
    assert_eq!(inez.goals, ["find the original log"]);
    assert!(
        prepared
            .scene
            .characters
            .iter()
            .all(|c| c.character_id != f.tess)
    );
    assert!(prepared.scene.relationships.iter().any(|r| {
        r.source_character_id == f.inez
            && r.target_character_id == f.rowan
            && r.dynamics == ["Inez owes Rowan a favor"]
    }));

    let inez = serde_json::to_value(inez).unwrap();
    let rowan = serde_json::to_value(rowan).unwrap();
    assert_eq!(
        inez["emotional_profile"]["base_emotions"]["unease"],
        "steady"
    );
    assert_eq!(inez["emotional_profile"]["suppressed"][0], "shame");
    assert_eq!(inez["emotional_profile"]["triggers"][0], "struck names");
    assert_eq!(
        inez["emotional_profile"]["defense_mechanisms"][0],
        "counts tools"
    );
    assert_eq!(
        inez["emotional_profile"]["flex_range"]["low"],
        "goes silent"
    );
    assert_eq!(
        inez["emotional_profile"]["flex_range"]["high"],
        "interrupts a superior"
    );
    assert_eq!(rowan["emotional_profile"]["suppressed"][0], "envy");
    assert_eq!(inez["voice_profile"]["tone"], "measured");
    assert_eq!(inez["voice_profile"]["vocabulary"][0], "tide tables");
    assert_eq!(
        inez["voice_profile"]["sentence_structure"][0],
        "short imperatives"
    );
    assert_eq!(inez["voice_profile"]["tics"][0], "ends questions with eh");
    assert_eq!(inez["voice_profile"]["forbidden_words"][0], "whatever");
    assert_eq!(
        inez["voice_profile"]["example_lines"][0],
        "Check the knot twice."
    );
    assert_eq!(
        rowan["voice_profile"]["example_lines"][0],
        "A fine hour to borrow trouble."
    );

    let ctx = f
        .svc
        .get_scene_context_envelope(f.context_input(3))
        .await
        .unwrap();
    let markdown = ctx.context_markdown.unwrap();
    assert_eq!(markdown.matches("Check the knot twice.").count(), 1);
    assert!(markdown.contains("whatever"));
    assert!(!markdown.contains("The last captain wore orange."));
    assert!(!markdown.contains("burn the duplicate"));
}

#[tokio::test]
async fn scene_craft_keeps_authored_reader_effect_when_packet_is_trimmed() {
    let f = CraftFixture::new().await;
    let mut input = f.prepare_input(3);
    let full = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert!(full.drafting_packet_v1.is_some());
    assert_eq!(full.scene_purpose.scene_summary.as_deref(), Some(SUMMARY));
    assert_eq!(
        full.scene_purpose.pov_character_id.as_deref(),
        Some(f.inez.as_str())
    );
    input.budget_tokens = Some(full.coverage.hard_constraint_tokens + 10);
    let small = f.svc.prepare_scene(input).await.unwrap();
    assert!(small.drafting_packet_v1.is_none());
    assert!(
        small
            .coverage
            .truncated_sections
            .iter()
            .any(|s| s == "drafting_packet_v1")
    );
    assert!(small.coverage.estimated_tokens <= small.coverage.budget_tokens);
    assert_eq!(small.scene_purpose.scene_summary.as_deref(), Some(SUMMARY));
    assert_eq!(
        small.scene_purpose.expected_beats,
        ["Read the disputed entry"]
    );
    assert_eq!(
        serde_json::to_value(small.scene_purpose).unwrap()["planned_purpose"],
        PURPOSE
    );
}

#[tokio::test]
async fn scene_craft_preserves_named_pov_even_when_cast_omits_them() {
    let f = CraftFixture::new().await;
    let mut input = f.prepare_input(3);
    input.character_ids = vec![f.rowan.clone()];
    let prepared = f.svc.prepare_scene(input).await.unwrap();
    assert_eq!(
        prepared.scene_purpose.pov_character_id.as_deref(),
        Some(f.inez.as_str())
    );
    assert!(
        prepared.drafting_packet_v1.is_none(),
        "the packet cannot substitute Rowan for Inez"
    );
    assert!(
        prepared
            .coverage
            .unavailable_passes
            .iter()
            .any(|p| p.pass == "drafting_packet_v1")
    );
}

#[tokio::test]
async fn scene_craft_uses_sparse_manifest_to_identify_closer() {
    let f = CraftFixture::new().await;
    f.plan(2).await;
    let first = f.svc.prepare_scene(f.prepare_input(2)).await.unwrap();
    let last = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let first_card = first.drafting_packet_v1.unwrap().scene_card;
    let last_card = last.drafting_packet_v1.unwrap().scene_card;
    assert_eq!(first_card.chapter.planned_scene_count, Some(2));
    assert_eq!(first_card.chapter.scene_index, 2);
    assert!(!first_card.chapter.is_closer);
    assert_eq!(last_card.chapter.scene_index, 8);
    assert!(last_card.chapter.is_closer);

    let first_prompt = crate::drafting::render_scene_card_markdown(&first_card);
    let last_prompt = crate::drafting::render_scene_card_markdown(&last_card);
    assert!(first_prompt.contains("Chapter 1, Scene 2\n"));
    assert!(first_prompt.contains("Planned scenes in chapter: 2"));
    assert!(last_prompt.contains("Chapter 1, Scene 8 (chapter closer)\n"));
    assert!(last_prompt.contains("Planned scenes in chapter: 2"));
}

#[tokio::test]
async fn scene_craft_intensity_uses_planned_horizon_before_more_prose_exists() {
    let f = CraftFixture::new().await;
    f.svc
        .create_pacing_config(CreatePacingConfigInput {
            project_id: f.project.project_id.clone(),
            total_planned_books: 1,
            avg_chapters_per_book: 10,
            avg_scenes_per_chapter: 2,
            tension_model: "rising".into(),
        })
        .await
        .unwrap();
    f.svc
        .create_pacing_curve(CreatePacingCurveInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            act_breakpoints: BTreeMap::new(),
            scene_type_density: BTreeMap::new(),
            intensity_points: vec![
                IntensityPoint {
                    position: 0.0,
                    intensity: 0.0,
                },
                IntensityPoint {
                    position: 1.0,
                    intensity: 1.0,
                },
            ],
        })
        .await
        .unwrap();
    seed_annotated_chapter(&f.svc, &f.project.project_id, 1, Some(0.42)).await;
    let mut input = f.prepare_input(1);
    input.chapter_number = Some(2);
    let prepared = f.svc.prepare_scene(input).await.unwrap();
    let trend = prepared.novel.realized_intensity_trend.unwrap();
    assert!(trend.contains("0.42"), "{trend}");
    assert!(trend.contains("curve expects 0.20 here"), "{trend}");
}

#[tokio::test]
async fn scene_craft_profile_edits_invalidate_preparation() {
    let f = CraftFixture::new().await;
    let prepared = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    let freshness = || {
        f.svc.check_prepare_scene_freshness(
            &prepared.project_id,
            &prepared.branch_id,
            &prepared.placement,
            prepared.scene_id.as_deref(),
            &prepared.dependency_tokens,
        )
    };
    assert!(freshness().await.unwrap().fresh);
    f.set_voice(&f.inez, voice("hesitant", "Does anyone have the old log?"))
        .await;
    let check = freshness().await.unwrap();
    assert!(
        !check.fresh,
        "changing a used voice profile must invalidate preparation"
    );
    assert_eq!(check.stale_components, ["canon"]);
}

#[tokio::test]
async fn scene_craft_withholds_future_and_rating_ineligible_voice_cues() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(6, ContentRating::Explicit).await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source),
            ..voice("private", "Cleared for the explicit scene only.")
        },
    )
    .await;
    // An Explicit target before the Explicit source exercises the time gate
    // independently of the rating check.
    f.save_scene(4, ContentRating::Explicit).await;
    let future = f
        .svc
        .get_scene_context_envelope(f.context_input(4))
        .await
        .unwrap();
    assert!(
        serde_json::to_value(&future.scene.characters[0])
            .unwrap()
            .get("voice_profile")
            .is_none()
    );
    let ineligible = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&ineligible)
            .unwrap()
            .contains("Cleared for the explicit scene only.")
    );
    assert!(
        !serde_json::to_string(&future)
            .unwrap()
            .contains("Cleared for the explicit scene only.")
    );
    let ineligible = serde_json::to_value(
        ineligible
            .scene
            .characters
            .iter()
            .find(|c| c.character_id == f.inez)
            .unwrap(),
    )
    .unwrap();
    assert!(ineligible.get("voice_profile").is_none());
    let cleared_scene = f.save_scene(9, ContentRating::Explicit).await;
    let mut input = f.prepare_input(9);
    input.scene_id = Some(cleared_scene);
    input.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let cleared = f.svc.prepare_scene(input).await.unwrap();
    assert_eq!(
        serde_json::to_value(&cleared.scene.characters[0]).unwrap()["voice_profile"]["example_lines"]
            [0],
        "Cleared for the explicit scene only."
    );
}

#[tokio::test]
async fn scene_craft_empty_profiles_are_absent_and_cross_project_cast_is_rejected() {
    let f = CraftFixture::new().await;
    let extra = speaker(
        &f.svc,
        &f.project.project_id,
        "Porter",
        Default::default(),
        Default::default(),
        None,
    )
    .await;
    let mut input = f.context_input(3);
    input.character_ids.push(extra);
    let scene = f.svc.get_scene_context(input.clone()).await.unwrap().scene;
    let porter = serde_json::to_value(scene.characters.last().unwrap()).unwrap();
    assert_eq!(porter["name"], "Porter");
    assert!(porter.get("voice_profile").is_none());
    assert!(porter.get("emotional_profile").is_none());
    let missing_profile_character = input.character_ids.last().unwrap().clone();
    f.svc
        .repository()
        .pool()
        .write(move |conn| {
            conn.execute(
                "DELETE FROM character_voice_profile WHERE character_id = ?1",
                [&missing_profile_character],
            )?;
            conn.execute(
                "DELETE FROM character_emotional_profile WHERE character_id = ?1",
                [&missing_profile_character],
            )?;
            Ok(())
        })
        .await
        .unwrap();
    let missing = f.svc.get_scene_context(input.clone()).await.unwrap().scene;
    let porter = serde_json::to_value(missing.characters.last().unwrap()).unwrap();
    assert!(porter.get("voice_profile").is_none());
    assert!(porter.get("emotional_profile").is_none());

    let foreign_project = create_project(&f.svc, "Another Ferry").await;
    let foreign_id = speaker(
        &f.svc,
        &foreign_project.project_id,
        "Inez",
        voice("foreign accent", "Another ferry entirely."),
        Default::default(),
        None,
    )
    .await;
    input.character_ids.push(foreign_id);
    let error = f.svc.get_scene_context(input).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("does not belong to the requested project")
    );
}

#[tokio::test]
async fn scene_craft_bounds_long_speaker_cues_across_context_carriers() {
    let f = CraftFixture::new().await;
    let oversized = format!("Tie once. {} This is beyond the excerpt.", "é".repeat(4000));
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            vocabulary: (1..=20).map(|n| format!("term {n}")).collect(),
            ..voice("measured", &oversized)
        },
    )
    .await;
    let prepared = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    let all_output = serde_json::to_string(&prepared).unwrap();
    assert!(!all_output.contains("This is beyond the excerpt."));
    let speaker = serde_json::to_value(&prepared.scene.characters[0]).unwrap();
    let voice = &speaker["voice_profile"];
    assert_eq!(voice["tone"], "measured");
    let example = voice["example_lines"][0].as_str().unwrap();
    assert!(example.starts_with("Tie once."));
    assert!(example.chars().count() < 350);
    assert!(voice["vocabulary"].as_array().unwrap().len() < 20);
}

#[tokio::test]
async fn scene_craft_keeps_unrecorded_packet_emotions_open() {
    let f = CraftFixture::new().await;
    f.set_voice(&f.inez, voice("measured", "Check the knot twice."))
        .await;
    let mut plan = PlanChapterInput {
        project_id: f.project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(f.rowan.clone()),
        synopsis: "Inez checks the official rescue record.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![f.planned_scene(3, SUMMARY, PURPOSE)],
    };
    f.svc.plan_chapter(plan.clone()).await.unwrap();
    let packet = f
        .svc
        .prepare_scene(f.prepare_input(3))
        .await
        .unwrap()
        .drafting_packet_v1
        .unwrap();
    assert_eq!(packet.scene_card.pov.character_id, f.rowan);
    assert!(packet.scene_card.emotion.entry.is_empty());
    assert!(packet.scene_card.emotion.exit.is_empty());
    let unrecorded = crate::drafting::render_scene_card_markdown(&packet.scene_card);
    assert!(!unrecorded.contains("- Emotion shift:"));
    assert!(!unrecorded.contains("- Entry emotion:"));
    assert!(!unrecorded.contains("- Exit emotion:"));
    plan.pov_character_id = Some(f.inez.clone());
    f.svc.plan_chapter(plan).await.unwrap();
    let packet = f
        .svc
        .prepare_scene(f.prepare_input(3))
        .await
        .unwrap()
        .drafting_packet_v1
        .unwrap();
    assert_eq!(packet.scene_card.emotion.entry, "hope: guarded");

    let mut card = packet.scene_card;
    let entry_only = crate::drafting::render_scene_card_markdown(&card);
    assert!(entry_only.contains("- Entry emotion: hope: guarded"));
    assert!(!entry_only.contains("- Emotion shift:"));

    card.emotion.exit = "grief: acknowledged".into();
    let complete = crate::drafting::render_scene_card_markdown(&card);
    assert!(complete.contains("- Emotion shift: hope: guarded -> grief: acknowledged"));
    card.emotion.entry.clear();
    let exit_only = crate::drafting::render_scene_card_markdown(&card);
    assert!(exit_only.contains("- Exit emotion: grief: acknowledged"));
    assert!(!exit_only.contains("- Emotion shift:"));
}

#[tokio::test]
async fn scene_craft_rejects_same_project_character_on_unrelated_branch() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

    let f = CraftFixture::new().await;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Alternate ferry".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id,
        })
        .await
        .unwrap();
    let alternate = speaker(
        &f.svc,
        &f.project.project_id,
        "Alternate ferryman",
        voice("clipped", "This boat is out of service."),
        Default::default(),
        None,
    )
    .await;
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: f.project.branch_id.clone(),
        })
        .await
        .unwrap();
    let mut input = f.context_input(3);
    input.character_ids.push(alternate);
    let error = f.svc.get_scene_context(input).await.unwrap_err();
    assert!(
        error
            .to_string()
            .contains("not visible on the requested branch")
    );
}

#[tokio::test]
async fn scene_craft_writer_briefing_gates_voice_profiles_for_the_requested_scene() {
    use spindle_core::models::GetChapterBriefingInput;

    let f = CraftFixture::new().await;
    let source = f.save_scene(6, ContentRating::Explicit).await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source),
            ..voice("PRIVATE TONE", "PRIVATE EXAMPLE")
        },
    )
    .await;
    let input = GetChapterBriefingInput {
        project_id: f.project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: Some(8),
        character_ids: vec![f.inez.clone(), f.rowan.clone()],
        location_id: Some(f.location.clone()),
        format: Some(ContextFormat::Markdown),
        budget_tokens: Some(24_000),
        recent_chapter_limit: None,
        token_budget: None,
    };
    let general = f.svc.get_chapter_briefing(input.clone()).await.unwrap();
    assert!(!general.briefing_markdown.contains("PRIVATE TONE"));
    assert!(general.briefing_markdown.contains("ornate"));
    assert!(
        !serde_json::to_string(&general)
            .unwrap()
            .contains("PRIVATE EXAMPLE")
    );

    f.save_scene(9, ContentRating::Explicit).await;
    let mut input = input;
    input.scene_order = Some(9);
    let explicit = f.svc.get_chapter_briefing(input).await.unwrap();
    assert!(explicit.briefing_markdown.contains("PRIVATE TONE"));
}

#[tokio::test]
async fn t46_briefing_profile_payload_and_source_share_a_snapshot() {
    use crate::sqlite::service::context::AFTER_CONTINUITY_SNAPSHOTS;
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;

    const OLD: &str = "Private example copied before the source was replaced.";
    const NEW: &str = "The new shaft needs another lantern.";
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("private", OLD)
        },
    )
    .await;
    let before = f
        .svc
        .get_chapter_briefing(f.briefing_input())
        .await
        .unwrap();
    assert!(!serde_json::to_string(&before).unwrap().contains(OLD));

    let gate = Arc::new((Notify::new(), Notify::new()));
    let read = AFTER_CONTINUITY_SNAPSHOTS
        .scope(gate.clone(), f.svc.get_chapter_briefing(f.briefing_input()));
    let writer = async {
        gate.0.notified().await;
        assert_eq!(f.save_scene(2, ContentRating::General).await, source);
        f.set_voice(
            &f.inez,
            CharacterVoiceProfileData {
                established_in_scene_id: Some(source),
                ..voice("fresh", NEW)
            },
        )
        .await;
        gate.1.notify_one();
    };
    let (in_flight, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(read, writer)
    })
    .await
    .expect("the writer must finish while the briefing is paused");
    let after = f
        .svc
        .get_chapter_briefing(f.briefing_input())
        .await
        .unwrap();
    let after = serde_json::to_string(&after).unwrap();
    assert!(after.contains(NEW));
    assert!(!after.contains(OLD));
    let in_flight = serde_json::to_string(&in_flight.unwrap()).unwrap();
    assert!(
        !in_flight.contains(OLD),
        "the briefing cleared the private profile with the replacement profile's binding"
    );
    assert!(!in_flight.contains(NEW));
}

#[tokio::test]
async fn t46_scene_context_subjects_keep_their_own_voice_source() {
    use crate::sqlite::service::context::BEFORE_CONTEXT_SUBJECTS;
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;

    const OLD: &str = "The wharf curves around the lantern.";
    const NEW: &str = "The sharpest secrets belong below deck.";
    let f = CraftFixture::new().await;
    let explicit = f.save_scene(2, ContentRating::Explicit).await;
    let general = f.save_scene(4, ContentRating::General).await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(general),
            ..voice("plain", OLD)
        },
    )
    .await;

    let mut input = f.context_input(8);
    input.sections = Some(vec!["subjects".into()]);
    let before = f.svc.get_scene_context(input.clone()).await.unwrap();
    assert!(serde_json::to_string(&before).unwrap().contains(OLD));

    let gate = Arc::new((Notify::new(), Notify::new()));
    let read = BEFORE_CONTEXT_SUBJECTS.scope(gate.clone(), f.svc.get_scene_context(input.clone()));
    let writer = async {
        gate.0.notified().await;
        f.save_scene(8, ContentRating::Explicit).await;
        f.set_voice(
            &f.inez,
            CharacterVoiceProfileData {
                established_in_scene_id: Some(explicit),
                ..voice("private", NEW)
            },
        )
        .await;
        gate.1.notify_one();
    };
    let (in_flight, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(read, writer)
    })
    .await
    .expect("the writer must finish while scene context is paused");
    let after = f.svc.get_scene_context(input).await.unwrap();
    let after = serde_json::to_string(&after).unwrap();
    assert!(!after.contains(OLD));
    assert!(after.contains(NEW));
    let in_flight = serde_json::to_string(&in_flight.unwrap()).unwrap();
    assert!(
        in_flight.contains(OLD),
        "scene subjects lost a valid profile because the audience and profile came from different reads"
    );
    assert!(!in_flight.contains(NEW));
}

#[tokio::test]
async fn t46_authoring_briefing_keeps_inherited_plan_with_the_selected_branch() {
    use crate::sqlite::service::context::AFTER_BRIEFING_PLAN;
    use spindle_core::models::{AuthoringDraftPlan, CreateBranchInput, SwitchBranchInput};
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;

    let f = CraftFixture::new().await;
    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, "End at the gangplank."))
        .await
        .unwrap();
    let (parent, parent_plan) = f
        .svc
        .get_authoring_chapter_briefing(f.briefing_input())
        .await
        .unwrap();
    assert!(matches!(
        parent_plan,
        AuthoringDraftPlan::ChapterPlan { .. }
    ));
    assert!(
        parent
            .chapter_plan
            .unwrap()
            .scenes
            .iter()
            .any(|scene| scene.scene_order == 3)
    );
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Alternate ferry crossing".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    let switch = |branch_id| {
        f.svc.switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id,
        })
    };
    switch(child.branch_id.clone()).await.unwrap();
    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, "End at the far bank."))
        .await
        .unwrap();
    let (before, before_plan) = f
        .svc
        .get_authoring_chapter_briefing(f.briefing_input())
        .await
        .unwrap();
    assert_eq!(before_plan, parent_plan);
    assert_eq!(before.chapter_outline.unwrap().branch_id, child.branch_id);

    let gate = Arc::new((Notify::new(), Notify::new()));
    let read = AFTER_BRIEFING_PLAN.scope(
        gate.clone(),
        f.svc.get_authoring_chapter_briefing(f.briefing_input()),
    );
    let writer = async {
        gate.0.notified().await;
        switch(f.project.branch_id.clone()).await.unwrap();
        f.plan(5).await;
        gate.1.notify_one();
    };
    let (in_flight, ()) = tokio::time::timeout(Duration::from_secs(15), async {
        tokio::join!(read, writer)
    })
    .await
    .expect("the branch switch and replan must finish while the briefing is paused");
    let (after, after_plan) = f
        .svc
        .get_authoring_chapter_briefing(f.briefing_input())
        .await
        .unwrap();
    assert_ne!(after_plan, before_plan);
    assert!(
        after
            .chapter_plan
            .unwrap()
            .scenes
            .iter()
            .any(|scene| scene.scene_order == 5)
    );
    assert_eq!(
        after.chapter_outline.unwrap().branch_id,
        f.project.branch_id
    );

    let (in_flight, in_flight_plan) = in_flight.unwrap();
    assert_eq!(in_flight_plan, before_plan);
    assert!(
        in_flight
            .chapter_plan
            .unwrap()
            .scenes
            .iter()
            .any(|scene| scene.scene_order == 3)
    );
    assert_eq!(
        in_flight.chapter_outline.unwrap().branch_id,
        child.branch_id
    );
}

async fn review_commit_marker(f: &CraftFixture, scene_id: String, marker: &str) {
    use spindle_core::models::CommitCharacterStateInput;
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(scene_id),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::from([("hope".into(), serde_json::json!(marker))]),
                goals: Some(vec![marker.into()]),
                status: None,
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
}

#[tokio::test]
async fn scene_craft_review_earlier_explicit_state_needs_a_compatible_target() {
    let f = CraftFixture::new().await;
    let marker = "EXPLICIT STATE MARKER";
    let source = f.save_scene(6, ContentRating::Explicit).await;
    review_commit_marker(&f, source.clone(), marker).await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source),
            ..voice("EXPLICIT VOICE MARKER", "EXPLICIT VOICE EXAMPLE")
        },
    )
    .await;

    let explicit = f.save_scene(9, ContentRating::Explicit).await;
    let mut input = f.prepare_input(9);
    input.scene_id = Some(explicit);
    input.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let cleared = f.svc.prepare_scene(input).await.unwrap();
    let cleared = serde_json::to_string(&cleared).unwrap();
    assert!(cleared.contains(marker));
    assert!(cleared.contains("EXPLICIT VOICE MARKER"));

    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(general.scene_purpose.content_rating, ContentRating::General);
    let actual = serde_json::to_string(&general).unwrap();
    assert!(!actual.contains("EXPLICIT VOICE MARKER"));
    let carriers = (
        serde_json::to_string(&general.scene.characters)
            .unwrap()
            .contains(marker),
        serde_json::to_string(&general.novel.subjects)
            .unwrap()
            .contains(marker),
        serde_json::to_string(&general.drafting_packet_v1)
            .unwrap()
            .contains(marker),
    );
    assert_eq!(
        carriers,
        (false, false, false),
        "state appears in characters, subjects, packet"
    );
}

#[tokio::test]
async fn scene_craft_review_scene_entry_excludes_its_own_committed_consequence() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(3, ContentRating::General).await;
    review_commit_marker(&f, source.clone(), "closed after the argument").await;
    let mut input = f.prepare_input(3);
    input.scene_id = Some(source);
    input.intent = Some(PrepareSceneIntent::Revise);
    let existing = f.svc.prepare_scene(input).await.unwrap();
    assert_eq!(
        existing
            .drafting_packet_v1
            .unwrap()
            .scene_card
            .emotion
            .entry,
        "hope: guarded"
    );
}

#[tokio::test]
async fn scene_craft_review_prospective_cast_is_distinct_from_project_directory() {
    let f = CraftFixture::new().await;
    let mut input = f.prepare_input(1);
    input.chapter_number = Some(2);
    let unknown = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert!(unknown.scene_purpose.character_ids.is_empty());
    assert!(unknown.drafting_packet_v1.is_none());
    let all = serde_json::to_string(&unknown).unwrap();
    assert!(
        !all.contains("The last captain wore orange."),
        "unknown cast includes unrelated speaker profile"
    );
    input.character_ids = vec![f.tess.clone()];
    let confirmed = f.svc.prepare_scene(input).await.unwrap();
    assert!(
        serde_json::to_string(&confirmed)
            .unwrap()
            .contains("The last captain wore orange.")
    );
}

#[tokio::test]
async fn scene_craft_review_inherited_voice_withholds_shadowed_exact_anchor() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::General).await;
    review_commit_marker(&f, source.clone(), "ANCESTOR STATE").await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("ANCHOR TONE", "ANCHOR EXAMPLE")
        },
    )
    .await;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Revised landing".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id,
        })
        .await
        .unwrap();
    let inherited = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    assert!(
        serde_json::to_string(&inherited)
            .unwrap()
            .contains("ANCHOR EXAMPLE")
    );
    assert!(
        serde_json::to_string(&inherited)
            .unwrap()
            .contains("ANCESTOR STATE")
    );
    let replacement = f.save_scene(2, ContentRating::General).await;
    assert_ne!(replacement, source);
    let shadowed = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    let all = serde_json::to_string(&shadowed).unwrap();
    assert!(!all.contains("ANCHOR EXAMPLE"));
    assert!(!all.contains("ANCESTOR STATE"));
    assert!(all.contains("find the original log"));
    assert!(all.contains("A fine hour to borrow trouble."));
    let check = f
        .svc
        .check_prepare_scene_freshness(
            &inherited.project_id,
            &inherited.branch_id,
            &inherited.placement,
            inherited.scene_id.as_deref(),
            &inherited.dependency_tokens,
        )
        .await
        .unwrap();
    assert!(!check.fresh);
    assert!(check.stale_components.iter().any(|kind| kind == "canon"));
}

#[tokio::test]
async fn scene_craft_review_child_context_uses_exact_visible_target_rating() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};
    let f = CraftFixture::new().await;
    let source = f.save_scene(6, ContentRating::Explicit).await;
    let target = f.save_scene(9, ContentRating::Explicit).await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source),
            ..voice("INHERITED EXPLICIT TONE", "INHERITED EXPLICIT EXAMPLE")
        },
    )
    .await;
    let parent = f.svc.get_scene_context(f.context_input(9)).await.unwrap();
    assert!(
        serde_json::to_string(&parent)
            .unwrap()
            .contains("INHERITED EXPLICIT EXAMPLE")
    );
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Inherited ferry".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id,
        })
        .await
        .unwrap();
    let mut input = f.prepare_input(9);
    input.scene_id = Some(target);
    input.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let prepared = f.svc.prepare_scene(input).await.unwrap();
    assert!(
        serde_json::to_string(&prepared)
            .unwrap()
            .contains("INHERITED EXPLICIT EXAMPLE")
    );
    let context = f.svc.get_scene_context(f.context_input(9)).await.unwrap();
    assert!(
        serde_json::to_string(&context)
            .unwrap()
            .contains("INHERITED EXPLICIT EXAMPLE")
    );
}

#[tokio::test]
async fn scene_craft_review_positive_voice_anchor_does_not_stand_in_for_absent_speaker() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};
    let f = CraftFixture::new().await;
    let eligible_prior = f.save_scene(2, ContentRating::General).await;
    for (id, mark) in [
        (&f.inez, "PRESENT PINNED VOICE"),
        (&f.tess, "ABSENT PINNED VOICE"),
    ] {
        f.svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: f.project.project_id.clone(),
                kind: Some(VoiceAnchorKind::CharacterDialogue),
                character_id: Some(id.clone()),
                content_rating: Some(ContentRating::General),
                scene_id: Some(eligible_prior.clone()),
                excerpt: Some(mark.into()),
                pinned: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            scene_id: Some(eligible_prior),
            excerpt: Some("PROJECT NARRATOR VOICE".into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    let prepared = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    let actual = serde_json::to_string(&prepared).unwrap();
    assert!(actual.contains("PRESENT PINNED VOICE"));
    assert!(actual.contains("PROJECT NARRATOR VOICE"));
    assert!(!actual.contains("ABSENT PINNED VOICE"));
}

#[tokio::test]
async fn scene_craft_review_intensity_includes_resolved_ancestor_prose() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};
    let f = CraftFixture::new().await;
    f.svc
        .create_pacing_config(CreatePacingConfigInput {
            project_id: f.project.project_id.clone(),
            total_planned_books: 1,
            avg_chapters_per_book: 10,
            avg_scenes_per_chapter: 2,
            tension_model: "rising".into(),
        })
        .await
        .unwrap();
    f.svc
        .create_pacing_curve(CreatePacingCurveInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            act_breakpoints: BTreeMap::new(),
            scene_type_density: BTreeMap::new(),
            intensity_points: vec![
                IntensityPoint {
                    position: 0.0,
                    intensity: 0.0,
                },
                IntensityPoint {
                    position: 1.0,
                    intensity: 1.0,
                },
            ],
        })
        .await
        .unwrap();
    seed_annotated_chapter(&f.svc, &f.project.project_id, 1, Some(0.42)).await;
    let mut input = f.prepare_input(1);
    input.chapter_number = Some(2);
    input.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let parent = f.svc.prepare_scene(input.clone()).await.unwrap();
    let parent = parent.novel.realized_intensity_trend.unwrap();
    assert!(parent.contains("curve expects 0.20 here"));
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Continue from inherited work".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id,
        })
        .await
        .unwrap();
    let child = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert_eq!(
        child.novel.realized_intensity_trend.as_deref(),
        Some(parent.as_str())
    );
    f.save_scene(1, ContentRating::General).await;
    let shadowed = f.svc.prepare_scene(input).await.unwrap();
    assert!(shadowed.novel.realized_intensity_trend.is_none());
}

#[tokio::test]
async fn scene_craft_review_withholds_unchanged_state_fields_inherited_from_a_higher_rating() {
    use spindle_core::models::CommitCharacterStateInput;

    let f = CraftFixture::new().await;
    let explicit = f.save_scene(6, ContentRating::Explicit).await;
    let general = f.save_scene(7, ContentRating::General).await;
    let original = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();

    let marker = "PRIVATE WISH RETAINED BY A PARTIAL PATCH";
    review_commit_marker(&f, explicit, marker).await;
    let unchanged = f
        .svc
        .check_prepare_scene_freshness(
            &original.project_id,
            &original.branch_id,
            &original.placement,
            original.scene_id.as_deref(),
            &original.dependency_tokens,
        )
        .await
        .unwrap();
    assert!(
        unchanged.fresh,
        "private-only state should not stale General preparation"
    );

    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(general),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: None,
                status: Some(vec!["logged the arrival".into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
    let changed = f
        .svc
        .check_prepare_scene_freshness(
            &original.project_id,
            &original.branch_id,
            &original.placement,
            original.scene_id.as_deref(),
            &original.dependency_tokens,
        )
        .await
        .unwrap();
    assert_eq!(changed.stale_components, ["canon"]);
    let prepared = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let speaker = prepared
        .scene
        .characters
        .iter()
        .find(|c| c.character_id == f.inez)
        .unwrap();
    assert_eq!(speaker.goals, ["find the original log"]);
    assert_eq!(speaker.emotional_state["hope"], "guarded");
    assert_eq!(speaker.status, ["logged the arrival"]);
    assert!(!serde_json::to_string(&prepared).unwrap().contains(marker));
}

#[tokio::test]
async fn scene_craft_review_briefing_excludes_higher_rated_state_and_keeps_prior_baseline() {
    use spindle_core::models::GetChapterBriefingInput;

    let f = CraftFixture::new().await;
    let explicit = f.save_scene(6, ContentRating::Explicit).await;
    let marker = "A GOAL FROM THE EXPLICIT SCENE";
    review_commit_marker(&f, explicit, marker).await;
    let briefing = f
        .svc
        .get_chapter_briefing(GetChapterBriefingInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: Some(8),
            character_ids: vec![f.inez.clone(), f.rowan.clone()],
            location_id: Some(f.location.clone()),
            format: Some(ContextFormat::Markdown),
            budget_tokens: Some(24_000),
            recent_chapter_limit: None,
            token_budget: None,
        })
        .await
        .unwrap();
    assert!(!serde_json::to_string(&briefing).unwrap().contains(marker));
    assert!(briefing.briefing_markdown.contains("find the original log"));
}

#[tokio::test]
async fn scene_craft_review_out_of_order_patch_excludes_inherited_future_state() {
    use spindle_core::models::CommitCharacterStateInput;

    let f = CraftFixture::new().await;
    let earlier = f.save_scene(5, ContentRating::General).await;
    let later = f.save_scene(6, ContentRating::Explicit).await;
    let marker = "Private consequence recorded first";
    review_commit_marker(&f, later.clone(), marker).await;
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(earlier),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: None,
                status: Some(vec!["leaves the deck dry".into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();

    // The earlier patch still carries the first Explicit value after that
    // source changes. Eligibility must inspect the observed history.
    review_commit_marker(&f, later, "Private consequence revised afterwards").await;

    let prepared = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let speaker = prepared
        .scene
        .characters
        .iter()
        .find(|c| c.character_id == f.inez)
        .unwrap();
    assert_eq!(speaker.status, ["leaves the deck dry"]);
    assert_eq!(speaker.goals, ["find the original log"]);
    assert_eq!(speaker.emotional_state["hope"], "guarded");
    assert!(!serde_json::to_string(&prepared).unwrap().contains(marker));
}

fn prepared_tone<'a>(
    prepared: &'a spindle_core::models::PrepareSceneOutput,
    character_id: &str,
) -> Option<&'a str> {
    prepared
        .scene
        .characters
        .iter()
        .find(|c| c.character_id == character_id)?
        .voice_profile
        .as_ref()?
        .tone
        .as_deref()
}

#[tokio::test]
async fn scene_craft_snapshot_binds_voice_to_the_tokens_of_its_own_revision() {
    use crate::sqlite::service::context::AFTER_SCENE_CONTEXT;
    use std::{sync::Arc, time::Duration};
    use tokio::sync::Notify;

    let f = CraftFixture::new().await;
    let before = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    let gate = Arc::new((Notify::new(), Notify::new()));
    // Only the preparation sees this task-local hook. The writer can commit
    // after the old voice has been read and before dependencies are computed.
    let read = AFTER_SCENE_CONTEXT.scope(gate.clone(), f.svc.prepare_scene(f.prepare_input(3)));
    let writer = async {
        gate.0.notified().await;
        f.set_voice(&f.inez, voice("hesitant", "Does anyone have the old log?"))
            .await;
        gate.1.notify_one();
    };
    let (prepared, ()) = tokio::time::timeout(Duration::from_secs(30), async {
        tokio::join!(read, writer)
    })
    .await
    .expect("author edit must not block on draft preparation");
    let prepared = prepared.unwrap();
    assert_eq!(prepared_tone(&prepared, &f.inez), Some("measured"));
    assert_eq!(
        prepared.context_revision_token, before.context_revision_token,
        "old guidance must carry its own revision"
    );
    let check = f
        .svc
        .check_prepare_scene_freshness(
            &prepared.project_id,
            &prepared.branch_id,
            &prepared.placement,
            prepared.scene_id.as_deref(),
            &prepared.dependency_tokens,
        )
        .await
        .unwrap();
    assert!(!check.fresh);
    assert_eq!(check.stale_components, ["canon"]);
    let current = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    assert_eq!(prepared_tone(&current, &f.inez), Some("hesitant"));
    assert_eq!(
        check.current_context_revision_token,
        current.context_revision_token
    );
}

#[tokio::test]
async fn scene_craft_snapshot_honors_the_callers_earlier_read() {
    use tokio::sync::Notify;
    let f = CraftFixture::new().await;
    let ready = Notify::new();
    let changed = Notify::new();
    let outer = f.svc.repository().pool().read_snapshot(async {
        f.svc
            .repository()
            .get_project(&f.project.project_id)
            .await?;
        ready.notify_one();
        changed.notified().await;
        f.svc.prepare_scene(f.prepare_input(3)).await
    });
    let writer = async {
        ready.notified().await;
        f.set_voice(&f.inez, voice("hesitant", "Does anyone have the old log?"))
            .await;
        changed.notify_one();
    };
    let (prepared, ()) = tokio::time::timeout(std::time::Duration::from_secs(30), async {
        tokio::join!(outer, writer)
    })
    .await
    .expect("nested preparation must finish");
    assert_eq!(prepared_tone(&prepared.unwrap(), &f.inez), Some("measured"));
    let current = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    assert_eq!(prepared_tone(&current, &f.inez), Some("hesitant"));
}

const QUIET_CLOSE: &str = "Let the audit wait. End on the offer to help.";

fn outline_beat(
    order: i32,
    scene_id: Option<String>,
    summary: &str,
) -> spindle_core::models::ChapterOutlineBeat {
    spindle_core::models::ChapterOutlineBeat {
        order,
        summary: summary.into(),
        scene_id,
        status: "planned".into(),
    }
}

async fn set_outline_beats(f: &CraftFixture, beats: Vec<spindle_core::models::ChapterOutlineBeat>) {
    use spindle_core::models::SetChapterOutlineInput;
    f.svc
        .set_chapter_outline(SetChapterOutlineInput {
            entity_type: None,
            project_id: f.project.project_id.clone(),
            entity_id: None,
            book_number: 1,
            chapter_number: 1,
            format: None,
            content: None,
            beats,
        })
        .await
        .unwrap();
}

async fn set_closing_beat(f: &CraftFixture, summary: &str) {
    set_outline_beats(f, vec![outline_beat(8, None, summary)]).await;
}

#[tokio::test]
async fn scene_handoff_later_authored_closing_beat_reaches_preparation() {
    let f = CraftFixture::new().await;
    f.plan(2).await;
    let input = f.prepare_input(8);
    let old = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert_eq!(
        old.scene_purpose.expected_beats,
        ["Read the disputed entry"]
    );

    set_closing_beat(&f, QUIET_CLOSE).await;
    let freshness = f
        .svc
        .check_prepare_scene_freshness(
            &old.project_id,
            &old.branch_id,
            &old.placement,
            old.scene_id.as_deref(),
            &old.dependency_tokens,
        )
        .await
        .unwrap();
    assert_eq!(freshness.stale_components, ["plan"]);

    let opening = f.svc.prepare_scene(f.prepare_input(2)).await.unwrap();
    assert_eq!(
        opening.scene_purpose.expected_beats,
        ["Read the disputed entry"]
    );
    let renewed = f.svc.prepare_scene(input.clone()).await.unwrap();
    let card = &renewed.drafting_packet_v1.as_ref().unwrap().scene_card;
    assert!(card.chapter.is_closer);
    assert_eq!(renewed.scene_purpose.expected_beats, [QUIET_CLOSE]);
    let rendered = crate::drafting::render_scene_card_markdown(card);
    assert!(rendered.contains(QUIET_CLOSE));
    assert!(!rendered.contains("Read the disputed entry"));

    let tight = f
        .svc
        .prepare_scene(PrepareSceneInput {
            budget_tokens: Some(renewed.coverage.hard_constraint_tokens + 10),
            ..input
        })
        .await
        .unwrap();
    assert!(tight.drafting_packet_v1.is_none());
    assert!(tight.coverage.estimated_tokens <= tight.coverage.budget_tokens);
    assert_eq!(tight.scene_purpose.expected_beats, [QUIET_CLOSE]);
}

#[tokio::test]
async fn scene_handoff_inherited_legacy_outline_overrides_local_mirror_and_stales() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};
    let f = CraftFixture::new().await;
    f.plan(2).await;
    set_closing_beat(&f, QUIET_CLOSE).await;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Ferry alternate".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap()
        .branch_id;
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.clone(),
        })
        .await
        .unwrap();
    f.plan(2).await;
    f.svc
        .repository
        .pool()
        .write(|conn| {
            conn.execute("UPDATE chapter_outline SET origin = NULL", [])?;
            Ok(())
        })
        .await
        .unwrap();

    let prepared = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: f.project.branch_id.clone(),
        })
        .await
        .unwrap();
    const LATER: &str = "Leave the ledger shut and share the soup.";
    set_closing_beat(&f, LATER).await;
    let freshness = f
        .svc
        .check_prepare_scene_freshness(
            &prepared.project_id,
            &prepared.branch_id,
            &prepared.placement,
            prepared.scene_id.as_deref(),
            &prepared.dependency_tokens,
        )
        .await
        .unwrap();
    let refreshed = f
        .svc
        .prepare_scene(PrepareSceneInput {
            branch_id: Some(child.clone()),
            ..f.prepare_input(8)
        })
        .await
        .unwrap();
    assert_eq!(prepared.branch_id, child);
    assert_eq!(
        (
            prepared.scene_purpose.expected_beats,
            freshness.stale_components,
            refreshed.scene_purpose.expected_beats,
        ),
        (
            vec![QUIET_CLOSE.to_string()],
            vec!["plan".to_string()],
            vec![LATER.to_string()],
        )
    );
}

#[tokio::test]
async fn scene_craft_final_authored_prose_outline_reaches_writer_as_chapter_intent() {
    use spindle_core::models::SetChapterOutlineInput;
    let f = CraftFixture::new().await;
    let intent = "Close with solidarity as the older ferryman publicly offers Inez his hand.";
    f.svc
        .set_chapter_outline(SetChapterOutlineInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            entity_id: None,
            entity_type: None,
            format: None,
            content: Some(intent.into()),
            beats: Vec::new(),
        })
        .await
        .unwrap();
    let input = f.prepare_input(8);
    let prepared = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert!(
        prepared
            .drafting_packet_v1
            .as_ref()
            .unwrap()
            .scene_card
            .chapter
            .is_closer
    );
    let purpose = serde_json::to_value(&prepared.scene_purpose).unwrap();
    assert_eq!(purpose["chapter_guidance"]["content"], intent);
    assert_eq!(
        purpose["chapter_guidance"]["chapter_id"],
        f.project.chapter_id
    );
    assert_eq!(
        purpose["chapter_guidance"]["branch_id"],
        f.project.branch_id
    );
    assert_eq!(
        prepared.scene_purpose.expected_beats,
        ["Read the disputed entry"]
    );

    let tight = f
        .svc
        .prepare_scene(PrepareSceneInput {
            budget_tokens: Some(prepared.coverage.hard_constraint_tokens + 8),
            ..input.clone()
        })
        .await
        .unwrap();
    assert!(tight.drafting_packet_v1.is_none());
    assert!(tight.coverage.estimated_tokens <= tight.coverage.budget_tokens);
    assert_eq!(
        serde_json::to_value(&tight.scene_purpose).unwrap()["chapter_guidance"]["content"],
        intent
    );

    // Even a later scene outside the mechanical plan affects whether
    // chapter-wide prose is cleared for the General writer.
    f.save_scene(9, ContentRating::Explicit).await;
    let freshness = f
        .svc
        .check_prepare_scene_freshness(
            &prepared.project_id,
            &prepared.branch_id,
            &prepared.placement,
            prepared.scene_id.as_deref(),
            &prepared.dependency_tokens,
        )
        .await
        .unwrap();
    assert_eq!(freshness.stale_components, ["plan"]);
    let mixed = f.svc.prepare_scene(input).await.unwrap();
    assert!(!serde_json::to_string(&mixed).unwrap().contains(intent));
}

#[tokio::test]
async fn scene_craft_final_present_dialogue_anchor_respects_source_time() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};
    let f = CraftFixture::new().await;
    let prior = f.save_scene(2, ContentRating::General).await;
    let later = f.save_scene(6, ContentRating::General).await;
    let good = "Please tell them I checked the oarlocks.";
    let future = "No one left the island but my sister.";
    for (scene_id, excerpt) in [(prior, good), (later, future)] {
        f.svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: f.project.project_id.clone(),
                kind: Some(VoiceAnchorKind::CharacterDialogue),
                character_id: Some(f.inez.clone()),
                content_rating: Some(ContentRating::General),
                scene_id: Some(scene_id),
                excerpt: Some(excerpt.into()),
                pinned: Some(true),
                ..Default::default()
            })
            .await
            .unwrap();
    }
    let late = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(serde_json::to_string(&late).unwrap().contains(future));
    let early = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    let actual = serde_json::to_string(&early).unwrap();
    assert!(actual.contains(good));
    assert!(!actual.contains(future));
}

#[tokio::test]
async fn scene_craft_final_explicit_general_reaffirmation_supersedes_private_source() {
    let f = CraftFixture::new().await;
    let earlier = f.save_scene(2, ContentRating::Explicit).await;
    let public = f.save_scene(3, ContentRating::General).await;
    let marker = "tell the council who falsified the figures";
    review_commit_marker(&f, earlier, marker).await;
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&before).unwrap().contains(marker));
    use spindle_core::models::CommitCharacterStateInput;
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(public),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: Some(vec![marker.into()]),
                status: None,
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let speaker = after
        .scene
        .characters
        .iter()
        .find(|c| c.character_id == f.inez)
        .unwrap();
    assert!(speaker.goals.iter().any(|goal| goal == marker));
    assert_eq!(speaker.emotional_state["hope"], "guarded");
}

#[tokio::test]
async fn scene_craft_final_rerating_source_does_not_clear_older_state_and_profile() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let state_marker = "PRIVATE STATE FROM DISCARDED VERSION";
    let voice_marker = "PRIVATE VOICE FROM DISCARDED VERSION";
    review_commit_marker(&f, source.clone(), state_marker).await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("private", voice_marker)
        },
    )
    .await;
    let anchor_marker = "PRIVATE DIALOGUE FROM DISCARDED VERSION";
    let anchor_input = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        kind: Some(VoiceAnchorKind::CharacterDialogue),
        character_id: Some(f.inez.clone()),
        scene_id: Some(source.clone()),
        content_rating: Some(ContentRating::General),
        excerpt: Some(anchor_marker.into()),
        pinned: Some(true),
        ..Default::default()
    };
    let anchor = f
        .svc
        .save_voice_anchor(anchor_input.clone())
        .await
        .unwrap()
        .anchor;

    // Simulate a source-free profile authored independently of any scene.
    assert!(
        serde_json::to_string(&f.svc.prepare_scene(f.prepare_input(3)).await.unwrap())
            .unwrap()
            .contains("A fine hour to borrow trouble.")
    );
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let original = serde_json::to_string(&before).unwrap();
    assert!(!original.contains(state_marker));
    assert!(!original.contains(voice_marker));
    assert!(!original.contains(anchor_marker));
    let replacement = f
        .svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 2,
            full_text: "The lamp over the ferry gate flickered twice.".into(),
            summary: "The lamp flickered.".into(),
            content_rating: ContentRating::General,
            location_id: Some(f.location.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(source, replacement.scene_id);
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("private", voice_marker)
        },
    )
    .await;
    let retry = f.svc.save_voice_anchor(anchor_input).await.unwrap();
    assert_eq!(retry.anchor.id, anchor.id);
    assert!(!retry.created);
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            anchor_id: Some(anchor.id.clone()),
            pinned: Some(false),
            ..Default::default()
        })
        .await
        .unwrap();

    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let revised = serde_json::to_string(&after).unwrap();
    assert_eq!(
        (
            revised.contains(state_marker),
            revised.contains(voice_marker)
        ),
        (false, false)
    );
    assert!(!revised.contains(anchor_marker));

    f.save_scene(9, ContentRating::Explicit).await;
    let mut explicit_input = f.prepare_input(9);
    explicit_input.character_ids = vec![f.inez.clone()];
    let explicit = f.svc.prepare_scene(explicit_input).await.unwrap();
    let explicit_json = serde_json::to_string(&explicit).unwrap();
    assert!(explicit_json.contains(state_marker));
    assert!(explicit_json.contains(voice_marker));
    assert!(explicit_json.contains(anchor_marker));

    // An author can establish a new bound sample under the replacement.
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            anchor_id: Some(anchor.id),
            excerpt: Some("The lantern needs new oil.".into()),
            ..Default::default()
        })
        .await
        .unwrap();
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("measured", "Six bells before the crossing.")
        },
    )
    .await;
    review_commit_marker(&f, source, "Replace the lamp before dark.").await;
    let refreshed = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let refreshed_json = serde_json::to_string(&refreshed).unwrap();
    for cue in [
        "The lantern needs new oil.",
        "Six bells before the crossing.",
        "Replace the lamp before dark.",
    ] {
        assert!(refreshed_json.contains(cue));
    }
    for cue in [state_marker, voice_marker, anchor_marker] {
        assert!(!refreshed_json.contains(cue));
    }
}

#[tokio::test]
async fn scene_craft_revision_legacy_links_require_compatible_ratings_and_preserve_safe_sources() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let higher = f.save_scene(2, ContentRating::Explicit).await;
    let safe = f.save_scene(1, ContentRating::General).await;
    review_commit_marker(&f, higher.clone(), "legacy private goal").await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(higher.clone()),
            ..voice("private", "legacy private profile")
        },
    )
    .await;
    for (id, marker) in [
        (higher, "legacy private anchor"),
        (safe, "legacy public anchor"),
    ] {
        f.svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                project_id: f.project.project_id.clone(),
                kind: Some(VoiceAnchorKind::CharacterDialogue),
                character_id: Some(f.inez.clone()),
                scene_id: Some(id),
                excerpt: Some(marker.into()),
                ..Default::default()
            })
            .await
            .unwrap();
    }

    f.save_scene(2, ContentRating::General).await;
    // Use the link-only shape V0077 creates for older records. It cannot
    // attest which of the source scene's revisions supplied the stored value.
    f.svc.repository().pool().write(|conn| {
        conn.execute_batch(
            "UPDATE character_state SET drafting_source=json_object('scene_id',scene_id), authored_fields=NULL WHERE scene_id IS NOT NULL;
             UPDATE character_voice_profile SET drafting_source=json_object('scene_id',established_in_scene_id) WHERE established_in_scene_id IS NOT NULL;
             UPDATE voice_anchor SET drafting_source=json_object('scene_id',scene_id) WHERE scene_id IS NOT NULL;"
        )?;
        Ok(())
    }).await.unwrap();

    let prepared = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let actual = serde_json::to_string(&prepared).unwrap();
    assert!(actual.contains("legacy public anchor"));
    assert!(actual.contains("find the original log"));
    assert!(!actual.contains("legacy private"));
}

#[test]
fn scene_craft_revision_migration_keeps_legacy_links_unrated_after_source_deletion() {
    let conn = rusqlite::Connection::open_in_memory().unwrap();
    conn.execute_batch(
        "PRAGMA foreign_keys = ON;
         CREATE TABLE scene (id TEXT PRIMARY KEY, content_rating TEXT);
         CREATE TABLE character_state (scene_id TEXT REFERENCES scene(id) ON DELETE SET NULL);
         CREATE TABLE character_voice_profile (established_in_scene_id TEXT REFERENCES scene(id) ON DELETE SET NULL);
         CREATE TABLE voice_anchor (scene_id TEXT REFERENCES scene(id) ON DELETE SET NULL);
         INSERT INTO scene VALUES ('scene:legacy', 'General');
         INSERT INTO character_state VALUES ('scene:legacy');
         INSERT INTO character_voice_profile VALUES ('scene:legacy');
         INSERT INTO voice_anchor VALUES ('scene:legacy'), (NULL);",
    ).unwrap();
    conn.execute_batch(include_str!(
        "../../../../../migrations/V0077__drafting_cue_sources.sql"
    ))
    .unwrap();

    let bindings = |table: &str| -> Vec<Option<serde_json::Value>> {
        conn.prepare(&format!(
            "SELECT drafting_source FROM {table} ORDER BY rowid"
        ))
        .unwrap()
        .query_map([], |row| row.get::<_, Option<String>>(0))
        .unwrap()
        .map(|row| {
            row.unwrap()
                .map(|value| serde_json::from_str(&value).unwrap())
        })
        .collect()
    };
    let legacy = Some(serde_json::json!({"scene_id": "scene:legacy"}));
    assert_eq!(bindings("character_state"), std::slice::from_ref(&legacy));
    assert_eq!(
        bindings("character_voice_profile"),
        std::slice::from_ref(&legacy)
    );
    assert_eq!(bindings("voice_anchor"), [legacy.clone(), None]);

    conn.execute("DELETE FROM scene", []).unwrap();
    assert_eq!(
        bindings("character_voice_profile"),
        std::slice::from_ref(&legacy)
    );
    assert_eq!(bindings("voice_anchor"), [legacy, None]);
}

#[tokio::test]
async fn scene_handoff_linked_outline_beat_follows_its_saved_scene_on_sparse_plan() {
    use spindle_core::models::{CreateBookInput, CreateChapterInput};

    const LINKED: &str = "Rowan leaves the second key beside the grate.";
    const UNLINKED: &str = "Inez closes the ferry office.";
    const MISSING: &str = "Beat linked to a missing scene.";
    const OTHER_BOOK: &str = "A second book turns on a different key.";

    let f = CraftFixture::new().await;
    f.plan(2).await;
    let closing_scene = f.save_scene(8, ContentRating::General).await;
    let other_book = f
        .svc
        .create_book(CreateBookInput {
            project_id: f.project.project_id.clone(),
            title: None,
        })
        .await
        .unwrap();
    f.svc
        .create_chapter(CreateChapterInput {
            project_id: f.project.project_id.clone(),
            book_number: Some(other_book.book_number),
            book_id: None,
            chapter_number: Some(1),
            title: None,
        })
        .await
        .unwrap();
    let other_book = f
        .svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: f.project.project_id.clone(),
            book_number: other_book.book_number,
            chapter_number: 1,
            scene_order: 8,
            full_text: "The ferry broke loose from the mooring.".into(),
            summary: "The ferry broke loose.".into(),
            content_rating: ContentRating::General,
            location_id: Some(f.location.clone()),
            ..Default::default()
        })
        .await
        .unwrap();
    set_outline_beats(
        &f,
        vec![
            outline_beat(2, Some(closing_scene.clone()), LINKED),
            outline_beat(8, None, UNLINKED),
            outline_beat(8, Some("scene:missing".into()), MISSING),
            outline_beat(8, Some(other_book.scene_id), OTHER_BOOK),
        ],
    )
    .await;

    let opening = f.svc.prepare_scene(f.prepare_input(2)).await.unwrap();
    let closing = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(closing.scene_id.as_deref(), Some(closing_scene.as_str()));
    assert_eq!(
        opening.scene_purpose.expected_beats,
        ["Read the disputed entry"]
    );
    assert_eq!(closing.scene_purpose.expected_beats, [LINKED, UNLINKED]);
    let card = &closing.drafting_packet_v1.unwrap().scene_card;
    assert!(card.chapter.is_closer);
    assert_eq!(card.required_beats, [LINKED, UNLINKED]);
    assert_eq!(card.turn, UNLINKED);
}

#[tokio::test]
async fn scene_handoff_linked_outline_beat_requires_the_saved_rating() {
    const LINKED: &str = "Save the words on the cellar door for the closer.";
    let f = CraftFixture::new().await;
    f.plan(2).await;
    let input = f.prepare_input(8);
    let scene_id = f.save_scene(8, ContentRating::General).await;
    set_outline_beats(&f, vec![outline_beat(8, Some(scene_id.clone()), LINKED)]).await;
    let before = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert_eq!(before.scene_purpose.expected_beats, [LINKED]);

    let mut drafted_beats = Vec::new();
    for rating in [ContentRating::Mature, ContentRating::Explicit] {
        let saved = f.save_scene(8, rating.clone()).await;
        assert_eq!(saved, scene_id);
        let cleared = f
            .svc
            .prepare_scene(PrepareSceneInput {
                intent: Some(PrepareSceneIntent::Revise),
                scene_id: Some(saved),
                ..input.clone()
            })
            .await
            .unwrap();
        assert_eq!(cleared.scene_purpose.content_rating, rating);
        assert!(cleared.existing_prose.is_some());
        assert_eq!(cleared.scene_purpose.expected_beats, [LINKED]);
        assert_eq!(cleared.drafting_packet_v1.unwrap().scene_card.turn, LINKED);

        let lower = f.svc.prepare_scene(input.clone()).await.unwrap();
        assert_eq!(lower.scene_purpose.content_rating, ContentRating::General);
        assert!(lower.existing_prose.is_none());
        let card = &lower.drafting_packet_v1.unwrap().scene_card;
        drafted_beats.push((
            lower.scene_purpose.expected_beats,
            card.required_beats.clone(),
        ));
    }
    let fallback = vec!["Read the disputed entry".to_string()];
    assert_eq!(
        drafted_beats,
        [
            (fallback.clone(), fallback.clone()),
            (fallback.clone(), fallback)
        ]
    );

    let freshness = f
        .svc
        .check_prepare_scene_freshness(
            &before.project_id,
            &before.branch_id,
            &before.placement,
            before.scene_id.as_deref(),
            &before.dependency_tokens,
        )
        .await
        .unwrap();
    assert!(
        freshness
            .stale_components
            .iter()
            .any(|part| part == "scene_text")
    );
}

#[tokio::test]
async fn scene_handoff_linked_outline_beat_requires_the_visible_branch_scene() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

    const LINKED: &str = "The ferryman leaves the parent-branch key.";
    let f = CraftFixture::new().await;
    f.plan(2).await;
    let parent_scene = f.save_scene(8, ContentRating::General).await;
    set_outline_beats(
        &f,
        vec![outline_beat(8, Some(parent_scene.clone()), LINKED)],
    )
    .await;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Alternate mooring".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap()
        .branch_id;
    let input = PrepareSceneInput {
        branch_id: Some(child.clone()),
        ..f.prepare_input(8)
    };
    let inherited = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert_eq!(inherited.scene_id.as_deref(), Some(parent_scene.as_str()));
    assert_eq!(inherited.scene_purpose.expected_beats, [LINKED]);

    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child,
        })
        .await
        .unwrap();
    let child_scene = f.save_scene(8, ContentRating::General).await;
    assert_ne!(child_scene, parent_scene);
    let replaced = f.svc.prepare_scene(input).await.unwrap();
    assert_eq!(replaced.scene_id.as_deref(), Some(child_scene.as_str()));
    assert_eq!(
        replaced.scene_purpose.content_rating,
        ContentRating::General
    );
    assert!(!serde_json::to_string(&replaced).unwrap().contains(LINKED));

    let freshness = f
        .svc
        .check_prepare_scene_freshness(
            &inherited.project_id,
            &inherited.branch_id,
            &inherited.placement,
            inherited.scene_id.as_deref(),
            &inherited.dependency_tokens,
        )
        .await
        .unwrap();
    assert!(!freshness.fresh);
    assert!(
        freshness
            .stale_components
            .iter()
            .any(|part| part == "scene_text")
    );
}

#[tokio::test]
async fn scene_handoff_inherited_prose_uses_its_saved_rating_over_the_branch_plan() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

    const SOURCE: &str = "A secret in the inherited manuscript stays inside the iron box.";
    let f = CraftFixture::new().await;
    let parent_scene = f
        .svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 8,
            full_text: SOURCE.into(),
            summary: "Inez watches the mooring.".into(),
            content_rating: ContentRating::Explicit,
            location_id: Some(f.location.clone()),
            ..Default::default()
        })
        .await
        .unwrap()
        .scene_id;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Lower-rated plan".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap()
        .branch_id;
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child,
        })
        .await
        .unwrap();
    f.plan(2).await;

    let input = PrepareSceneInput {
        scene_id: Some(parent_scene.clone()),
        ..f.prepare_input(8)
    };
    let draft = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert_eq!(draft.scene_purpose.content_rating, ContentRating::General);
    assert!(draft.existing_prose.is_none());
    assert!(!serde_json::to_string(&draft).unwrap().contains(SOURCE));

    for intent in [PrepareSceneIntent::Revise, PrepareSceneIntent::Continue] {
        let prepared = f
            .svc
            .prepare_scene(PrepareSceneInput {
                intent: Some(intent),
                ..input.clone()
            })
            .await
            .unwrap();
        assert_eq!(prepared.scene_id.as_deref(), Some(parent_scene.as_str()));
        assert_eq!(prepared.existing_prose.as_deref(), Some(SOURCE));
        assert!(
            prepared
                .coverage
                .included_sections
                .iter()
                .any(|section| section == "existing_prose")
        );
        assert_eq!(
            prepared.scene_purpose.content_rating,
            ContentRating::Explicit,
            "{intent:?} must clear the exact inherited source"
        );
        assert_eq!(
            prepared.drafting_packet_v1.unwrap().scene_card.rating,
            ContentRating::Explicit
        );
    }
}

#[tokio::test]
async fn scene_craft_voice_source_anchor_update_retry_with_id_keeps_original_rating() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let scene_id = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "PRIVATE ANCHOR FROM IDENTICAL EDIT RETRY";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::CharacterDialogue),
            character_id: Some(f.inez.clone()),
            scene_id: Some(scene_id.clone()),
            content_rating: Some(ContentRating::General),
            excerpt: Some(marker.into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(anchor.id.clone()),
        excerpt: Some(marker.into()),
        note: Some("Author edited this note.".into()),
        ..Default::default()
    };
    let first = f.svc.save_voice_anchor(edit.clone()).await.unwrap();
    assert!(!first.created);
    assert_eq!(first.anchor.id, anchor.id);
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&before).unwrap().contains(marker));
    assert_eq!(f.save_scene(2, ContentRating::General).await, scene_id);
    let rerated = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&rerated).unwrap().contains(marker));
    let retry = f.svc.save_voice_anchor(edit).await.unwrap();
    assert_eq!(retry.anchor.id, first.anchor.id);
    assert_eq!(retry.anchor.excerpt, first.anchor.excerpt);
    assert_eq!(retry.anchor.note, first.anchor.note);
    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&after).unwrap().contains(marker),
        "an identical edit retry rebound its old excerpt and released it to General preparation"
    );
}

#[tokio::test]
async fn scene_craft_voice_source_voice_profile_tone_edit_keeps_original_example_rating() {
    let f = CraftFixture::new().await;
    let scene_id = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "PRIVATE EXAMPLE PRESERVED BY A TONE EDIT";
    let profile = CharacterVoiceProfileData {
        established_in_scene_id: Some(scene_id.clone()),
        ..voice("measured", marker)
    };
    f.set_voice(&f.inez, profile.clone()).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, scene_id);
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&before).unwrap().contains(marker));

    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            tone: Some("brisk".into()),
            ..profile
        },
    )
    .await;
    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&after).unwrap().contains(marker),
        "editing tone attached an unchanged Explicit example to the General scene revision"
    );
}

#[tokio::test]
async fn scene_craft_voice_source_batch_partial_profile_cannot_reanchor_retained_cues() {
    use spindle_core::models::{
        BatchSetCharacterVoiceProfileItem, BatchSetCharacterVoiceProfilesInput,
    };

    let f = CraftFixture::new().await;
    let private = f.save_scene(2, ContentRating::Explicit).await;
    let public = f.save_scene(3, ContentRating::General).await;
    let retained = "PRIVATE EXAMPLE RETAINED IN A PARTIAL BATCH";
    let tone = "PRIVATE TONE RETAINED IN A PARTIAL BATCH";
    let original = CharacterVoiceProfileData {
        established_in_scene_id: Some(private),
        example_lines: vec![retained.into(), "An older example.".into()],
        tone: Some(tone.into()),
        ..Default::default()
    };
    f.set_voice(&f.inez, original.clone()).await;
    f.set_voice(&f.rowan, original.clone()).await;

    let batch = BatchSetCharacterVoiceProfilesInput {
        project_id: f.project.project_id.clone(),
        branch_id: f.project.branch_id.clone(),
        items: vec![
            BatchSetCharacterVoiceProfileItem {
                character_id: f.inez.clone(),
                profile: CharacterVoiceProfileData {
                    established_in_scene_id: Some(public.clone()),
                    example_lines: vec!["A fresh example.".into(), format!(" {retained} ")],
                    ..original.clone()
                },
            },
            BatchSetCharacterVoiceProfileItem {
                character_id: f.rowan.clone(),
                profile: CharacterVoiceProfileData {
                    established_in_scene_id: Some(public.clone()),
                    example_lines: vec!["A different example.".into()],
                    ..original
                },
            },
        ],
        dry_run: None,
    };
    for _ in 0..2 {
        let result = f
            .svc
            .batch_set_character_voice_profiles(batch.clone())
            .await
            .unwrap();
        assert_eq!(result.updated, 2);
    }
    let public_output = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let public_json = serde_json::to_string(&public_output).unwrap();
    let mut explicit_input = f.prepare_input(9);
    explicit_input.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    explicit_input.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let explicit = f.svc.prepare_scene(explicit_input).await.unwrap();
    let explicit_json = serde_json::to_string(&explicit).unwrap();
    assert_eq!(
        (public_json.contains(retained), public_json.contains(tone)),
        (false, false),
        "the batch re-anchored an unchanged example or an unchanged tone"
    );
    assert!(explicit_json.contains(retained));
    assert!(explicit_json.contains(tone));

    let fresh = "A wholly new sample under the new source.";
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(public),
            ..voice("brisk", fresh)
        },
    )
    .await;
    let replaced = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let replaced_json = serde_json::to_string(&replaced).unwrap();
    assert!(replaced_json.contains(fresh));
    assert!(!replaced_json.contains(retained));
}

#[tokio::test]
async fn scene_craft_voice_source_anchor_override_keeps_rating_on_retained_excerpt() {
    use spindle_core::models::{
        CreateBranchInput, SaveVoiceAnchorInput, SwitchBranchInput, VoiceAnchorKind,
    };

    let f = CraftFixture::new().await;
    let prior = f.save_scene(2, ContentRating::Explicit).await;
    let fallback = f.save_scene(3, ContentRating::General).await;
    let marker = "PRIVATE BRANCH ANCHOR REATTACHED TO A GENERAL SCENE";
    let parent = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::CharacterDialogue),
            character_id: Some(f.inez.clone()),
            scene_id: Some(prior),
            excerpt: Some(marker.into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            name: "Child voice revision".into(),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
    let edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(parent.id.clone()),
        scene_id: Some(fallback),
        excerpt: Some(format!("  {marker}  ")),
        ..Default::default()
    };
    let overridden = f.svc.save_voice_anchor(edit.clone()).await.unwrap();
    assert!(overridden.created);
    assert_eq!(overridden.anchor.branch_id, child.branch_id);
    let retried = f.svc.save_voice_anchor(edit).await.unwrap();
    assert!(!retried.created);
    assert_eq!(retried.anchor.id, overridden.anchor.id);

    let mut general = f.prepare_input(8);
    general.character_ids = vec![f.inez.clone()];
    let mut explicit = general.clone();
    explicit.scene_order = Some(9);
    explicit.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    let general_output = f.svc.prepare_scene(general.clone()).await.unwrap();
    let explicit_output = f.svc.prepare_scene(explicit).await.unwrap();
    assert!(
        serde_json::to_string(&explicit_output)
            .unwrap()
            .contains(marker)
    );
    assert!(
        !serde_json::to_string(&general_output)
            .unwrap()
            .contains(marker)
    );

    let fresh = "A freshly authored branch-local excerpt.";
    let replaced = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            anchor_id: Some(parent.id),
            excerpt: Some(fresh.into()),
            ..Default::default()
        })
        .await
        .unwrap();
    assert_eq!(replaced.anchor.id, overridden.anchor.id);
    let general_output = f.svc.prepare_scene(general).await.unwrap();
    assert!(
        serde_json::to_string(&general_output)
            .unwrap()
            .contains(fresh)
    );
}

#[tokio::test]
async fn scene_craft_voice_source_retained_anti_example_note_keeps_its_source() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let private = f.save_scene(2, ContentRating::Explicit).await;
    let public = f.save_scene(3, ContentRating::General).await;
    let secret_note = "PRIVATE NOTE RETAINED IN AN ANTI EXAMPLE";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::AntiExample),
            scene_id: Some(private),
            excerpt: Some("Old cadence.".into()),
            note: Some(secret_note.into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let replacement = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(anchor.id),
        scene_id: Some(public),
        excerpt: Some("A replacement cadence.".into()),
        ..Default::default()
    };
    f.svc.save_voice_anchor(replacement.clone()).await.unwrap();
    f.svc.save_voice_anchor(replacement).await.unwrap();
    let result = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&result)
            .unwrap()
            .contains(secret_note)
    );
}

#[tokio::test]
async fn scene_craft_voice_source_anchor_rating_edit_needs_new_text_to_lower_clearance() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let marker = "PRIVATE MATERIAL WITH A DECLARED EXPLICIT RATING";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            content_rating: Some(ContentRating::Explicit),
            excerpt: Some(marker.into()),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(anchor.id.clone()),
        content_rating: Some(ContentRating::General),
        ..Default::default()
    };
    f.svc.save_voice_anchor(edit.clone()).await.unwrap();
    let result = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&result).unwrap().contains(marker));

    let fresh = "A freshly authored independent sample.";
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some(fresh.into()),
            ..edit
        })
        .await
        .unwrap();
    let result = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(serde_json::to_string(&result).unwrap().contains(fresh));
}

#[tokio::test]
async fn scene_craft_voice_source_profile_cannot_clear_retained_text_by_removing_scene_link() {
    let f = CraftFixture::new().await;
    let private = f.save_scene(2, ContentRating::Explicit).await;
    let retired = "PRIVATE EXAMPLE FROM A PROFILE WITH ITS LINK REMOVED";
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(private),
            ..voice("hushed", retired)
        },
    )
    .await;
    for _ in 0..2 {
        f.set_voice(&f.inez, voice("brisk", retired)).await;
    }
    let output = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&output).unwrap().contains(retired));
}

#[tokio::test]
async fn scene_craft_voice_source_many_partial_revisions_require_fresh_text_to_recover() {
    let f = CraftFixture::new().await;
    let retained = "An excerpt retained across many versions.";
    for n in 0..12 {
        let source = f
            .svc
            .save_scene_draft(SaveSceneDraftInput {
                project_id: f.project.project_id.clone(),
                book_number: 1,
                chapter_number: 1,
                scene_order: 2,
                full_text: format!("The ferry entered at bell {n}."),
                summary: format!("Arrival after bell {n}."),
                content_rating: ContentRating::General,
                location_id: Some(f.location.clone()),
                ..Default::default()
            })
            .await
            .unwrap()
            .scene_id;
        f.set_voice(
            &f.inez,
            CharacterVoiceProfileData {
                established_in_scene_id: Some(source),
                ..voice(&format!("Accent from version {n}"), retained)
            },
        )
        .await;
    }
    let over_budget = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&over_budget)
            .unwrap()
            .contains(retained)
    );

    let fresh = "A new independent excerpt after the old profile is retired.";
    f.set_voice(&f.inez, voice("bright", fresh)).await;
    let restored = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(serde_json::to_string(&restored).unwrap().contains(fresh));
}

#[tokio::test]
async fn scene_craft_voice_source_lost_historical_witness_invalidates_preparation() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "PROFILE WITH A HISTORICAL WITNESS";
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("hushed", marker)
        },
    )
    .await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let mut target = f.prepare_input(9);
    target.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    target.character_ids = vec![f.inez.clone()];
    let before = f.svc.prepare_scene(target.clone()).await.unwrap();
    assert!(serde_json::to_string(&before).unwrap().contains(marker));

    f.svc
        .repository()
        .pool()
        .write(move |conn| conn.execute("DELETE FROM scene_version WHERE scene_id = ?1", [&source]))
        .await
        .unwrap();
    let after = f.svc.prepare_scene(target).await.unwrap();
    assert!(!serde_json::to_string(&after).unwrap().contains(marker));
    let freshness = f
        .svc
        .check_prepare_scene_freshness(
            &before.project_id,
            &before.branch_id,
            &before.placement,
            before.scene_id.as_deref(),
            &before.dependency_tokens,
        )
        .await
        .unwrap();
    assert_eq!(freshness.stale_components, ["canon"]);
}

fn chapter_guidance_input(
    f: &CraftFixture,
    content: &str,
) -> spindle_core::models::SetChapterOutlineInput {
    spindle_core::models::SetChapterOutlineInput {
        project_id: f.project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        entity_id: None,
        entity_type: None,
        format: None,
        content: Some(content.into()),
        beats: Vec::new(),
    }
}

#[tokio::test]
async fn t32_chapter_guidance_retains_its_source_through_rerating_and_replays() {
    const ORIGINAL: &str = "Keep the incriminating ledger page sealed under the flap.";
    const REVISED: &str = "Close with the sound of the ferry bell.";
    let f = CraftFixture::new().await;
    let scene_id = f.save_scene(9, ContentRating::Explicit).await;
    let outline = chapter_guidance_input(&f, ORIGINAL);
    f.svc.set_chapter_outline(outline.clone()).await.unwrap();

    let general = f.prepare_input(8);
    let explicit = f
        .svc
        .prepare_scene(PrepareSceneInput {
            intent: Some(PrepareSceneIntent::Revise),
            ..f.prepare_input(9)
        })
        .await
        .unwrap();
    assert_eq!(
        explicit.scene_purpose.content_rating,
        ContentRating::Explicit
    );
    assert_eq!(
        explicit.scene_purpose.chapter_guidance.unwrap().content,
        ORIGINAL
    );
    let before = f.svc.prepare_scene(general.clone()).await.unwrap();
    assert!(before.scene_purpose.chapter_guidance.is_none());

    assert_eq!(f.save_scene(9, ContentRating::General).await, scene_id);
    let rerated = f.svc.prepare_scene(general.clone()).await.unwrap();
    assert!(!serde_json::to_string(&rerated).unwrap().contains(ORIGINAL));

    f.svc.set_chapter_outline(outline.clone()).await.unwrap();
    f.svc
        .set_chapter_outline(spindle_core::models::SetChapterOutlineInput {
            format: Some("text".into()),
            content: Some(format!("  {ORIGINAL}  ")),
            ..outline
        })
        .await
        .unwrap();
    let replayed = f.svc.prepare_scene(general.clone()).await.unwrap();
    assert!(!serde_json::to_string(&replayed).unwrap().contains(ORIGINAL));

    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, REVISED))
        .await
        .unwrap();
    let edited = f.svc.prepare_scene(general).await.unwrap();
    assert_eq!(
        edited.scene_purpose.chapter_guidance.unwrap().content,
        REVISED
    );
    assert_ne!(
        replayed.dependency_tokens.plan_revision_hash,
        edited.dependency_tokens.plan_revision_hash
    );
}

#[tokio::test]
async fn t32_chapter_guidance_replay_in_a_child_keeps_the_inherited_source() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

    const INHERITED: &str = "The discarded ferry ticket should stay under the cushion.";
    const CHILD: &str = "Let the silence settle before the child opens the door.";
    let f = CraftFixture::new().await;
    let parent_scene = f.save_scene(9, ContentRating::Explicit).await;
    let outline = chapter_guidance_input(&f, INHERITED);
    f.svc.set_chapter_outline(outline.clone()).await.unwrap();
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "General alternative".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
    assert_ne!(f.save_scene(9, ContentRating::General).await, parent_scene);
    let inherited = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&inherited)
            .unwrap()
            .contains(INHERITED)
    );

    f.svc.set_chapter_outline(outline).await.unwrap();
    let replayed = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&replayed)
            .unwrap()
            .contains(INHERITED)
    );

    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, CHILD))
        .await
        .unwrap();
    let edited = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let guidance = edited.scene_purpose.chapter_guidance.unwrap();
    assert_eq!(guidance.content, CHILD);
    assert_eq!(guidance.branch_id, child.branch_id);
}

#[tokio::test]
async fn t32_chapter_guidance_clearance_omission_reaches_coverage() {
    const GUIDANCE: &str = "The last boat goes on without a new question.";
    let f = CraftFixture::new().await;
    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, GUIDANCE))
        .await
        .unwrap();
    let input = f.prepare_input(8);
    let clear = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert_eq!(
        clear.scene_purpose.chapter_guidance.unwrap().content,
        GUIDANCE
    );
    assert!(
        !clear
            .coverage
            .unavailable_passes
            .iter()
            .any(|pass| pass.pass == "chapter_guidance")
    );

    f.save_scene(9, ContentRating::Explicit).await;
    let withheld = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert!(withheld.scene_purpose.chapter_guidance.is_none());
    assert!(!serde_json::to_string(&withheld).unwrap().contains(GUIDANCE));
    let mut omissions = withheld
        .coverage
        .unavailable_passes
        .iter()
        .filter(|pass| pass.pass == "chapter_guidance");
    assert!(
        !omissions
            .next()
            .expect("missing chapter guidance omission")
            .reason
            .trim()
            .is_empty()
    );
    assert!(omissions.next().is_none());

    // A later source outside the outline's original scope only restricts its
    // current eligibility.
    f.save_scene(9, ContentRating::General).await;
    let clear_again = f.svc.prepare_scene(input).await.unwrap();
    assert_eq!(
        clear_again.scene_purpose.chapter_guidance.unwrap().content,
        GUIDANCE
    );
}

#[tokio::test]
async fn t32_draft_summary_fallback_respects_the_saved_scene_rating() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

    const MANUSCRIPT: &str = "The parent manuscript sat under a lead weight.";
    const SAVED_SUMMARY: &str = "The parent uncovers the harbor master's forged initials.";
    const PLAN_SUMMARY: &str = "Inez takes a copy of the ferry timetable.";
    let f = CraftFixture::new().await;
    let candidate = SaveSceneDraftInput {
        project_id: f.project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        scene_order: 8,
        full_text: MANUSCRIPT.into(),
        summary: SAVED_SUMMARY.into(),
        location_id: Some(f.location.clone()),
        content_rating: ContentRating::Explicit,
        ..Default::default()
    };
    let parent = f.svc.save_scene_draft(candidate.clone()).await.unwrap();
    let plan = PlanChapterInput {
        project_id: f.project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(f.inez.clone()),
        synopsis: "Read the log.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![
            f.planned_scene(2, "Inez opens the log.", "A beginning."),
            f.planned_scene(8, "", "A general-audience change in loyalty."),
        ],
    };
    for inherited in [false, true] {
        if inherited {
            let child = f
                .svc
                .create_branch(CreateBranchInput {
                    project_id: f.project.project_id.clone(),
                    name: "Lower-rated alternative".into(),
                    parent_branch_id: Some(f.project.branch_id.clone()),
                    description: None,
                    branch_type: "what_if".into(),
                })
                .await
                .unwrap();
            f.svc
                .switch_branch(SwitchBranchInput {
                    project_id: f.project.project_id.clone(),
                    branch_id: child.branch_id,
                })
                .await
                .unwrap();
        }
        f.svc.plan_chapter(plan.clone()).await.unwrap();

        let input = f.prepare_input(8);
        let draft = f.svc.prepare_scene(input.clone()).await.unwrap();
        assert_eq!(draft.scene_id.as_deref(), Some(parent.scene_id.as_str()));
        assert_eq!(draft.scene_purpose.content_rating, ContentRating::General);
        assert!(draft.existing_prose.is_none());
        assert!(
            draft.scene_purpose.scene_summary.is_none(),
            "inherited = {inherited}"
        );
        assert!(draft.drafting_packet_v1.is_some());
        assert!(
            !serde_json::to_string(&draft)
                .unwrap()
                .contains(SAVED_SUMMARY)
        );

        let revise = f
            .svc
            .prepare_scene(PrepareSceneInput {
                intent: Some(PrepareSceneIntent::Revise),
                ..input.clone()
            })
            .await
            .unwrap();
        assert_eq!(revise.scene_purpose.content_rating, ContentRating::Explicit);
        assert_eq!(revise.existing_prose.as_deref(), Some(MANUSCRIPT));
        assert_eq!(
            revise.scene_purpose.scene_summary.as_deref(),
            Some(SAVED_SUMMARY)
        );

        let mut with_summary = plan.clone();
        with_summary.scenes[1].summary = PLAN_SUMMARY.into();
        f.svc.plan_chapter(with_summary).await.unwrap();
        let draft = f.svc.prepare_scene(input).await.unwrap();
        assert_eq!(
            draft.scene_purpose.scene_summary.as_deref(),
            Some(PLAN_SUMMARY)
        );
        assert_eq!(
            draft.drafting_packet_v1.unwrap().scene_card.goal,
            PLAN_SUMMARY
        );
    }

    f.svc.plan_chapter(plan).await.unwrap();
    f.svc
        .save_scene_draft(SaveSceneDraftInput {
            content_rating: ContentRating::General,
            ..candidate
        })
        .await
        .unwrap();
    let clear = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(
        clear.scene_purpose.scene_summary.as_deref(),
        Some(SAVED_SUMMARY)
    );
    assert_eq!(
        clear.drafting_packet_v1.unwrap().scene_card.goal,
        SAVED_SUMMARY
    );
}

#[tokio::test]
async fn t49_incumbent_rating_clears_planned_guidance_before_fallbacks() {
    use crate::drafting::{assemble_packet, tests::VerifiedFixtureTokenizer, tests::budget};
    use spindle_core::models::CreateChapterInput;

    const TITLE: &str = "The night watch";
    const INCUMBENT: &str = "The watchman put his coat on its hook.";
    const PLAN_SUMMARY: &str = "The harbor doctor hid a second confession in a boot.";
    const PLAN_PURPOSE: &str = "Make the hidden confession sound like a farewell.";
    const PLAN_BEAT: &str = "Rip the confession from the yellow lining.";
    const PLAN_SYNOPSIS: &str = "The night watch uncovers the harbor doctor's motive.";
    const PRIVATE_FIELDS: [&str; 4] = [PLAN_SUMMARY, PLAN_PURPOSE, PLAN_BEAT, PLAN_SYNOPSIS];
    let f = CraftFixture::new().await;
    f.svc
        .create_chapter(CreateChapterInput {
            project_id: f.project.project_id.clone(),
            book_number: Some(1),
            book_id: None,
            chapter_number: Some(1),
            title: Some(TITLE.into()),
        })
        .await
        .unwrap();
    let earlier = f.save_scene(3, ContentRating::Mature).await;
    let saved = f
        .svc
        .save_scene_draft(SaveSceneDraftInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 8,
            full_text: INCUMBENT.into(),
            summary: String::new(),
            location_id: Some(f.location.clone()),
            content_rating: ContentRating::General,
            ..Default::default()
        })
        .await
        .unwrap();
    let mut planned = f.planned_scene(8, PLAN_SUMMARY, PLAN_PURPOSE);
    planned.content_rating = Some(ContentRating::Explicit);
    planned.beat_structure = vec![PLAN_BEAT.into()];
    f.svc
        .plan_chapter(PlanChapterInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(f.inez.clone()),
            synopsis: PLAN_SYNOPSIS.into(),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![f.planned_scene(3, SUMMARY, PURPOSE), planned],
        })
        .await
        .unwrap();

    let draft = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(draft.scene_purpose.content_rating, ContentRating::Explicit);
    assert_eq!(
        draft.scene_purpose.scene_summary.as_deref(),
        Some(PLAN_SUMMARY)
    );
    assert_eq!(
        draft.scene_purpose.planned_purpose.as_deref(),
        Some(PLAN_PURPOSE)
    );
    assert_eq!(draft.scene_purpose.expected_beats, [PLAN_BEAT]);
    let packet = draft.drafting_packet_v1.unwrap();
    assert_eq!(packet.scene_card.goal, PLAN_SUMMARY);
    assert_eq!(packet.scene_card.intended_outcome, PLAN_PURPOSE);
    assert_eq!(packet.scene_card.required_beats, [PLAN_BEAT]);
    assert!(
        packet
            .continuity
            .story_so_far
            .iter()
            .any(|item| item.text == PLAN_SYNOPSIS)
    );
    let rendered = assemble_packet(packet, &budget(), Some(&VerifiedFixtureTokenizer)).unwrap();
    for marker in PRIVATE_FIELDS {
        assert!(rendered.messages.user.contains(marker), "{marker}");
    }

    let opening = f.svc.prepare_scene(f.prepare_input(3)).await.unwrap();
    assert_eq!(opening.scene_purpose.content_rating, ContentRating::General);
    assert_eq!(
        opening.scene_purpose.scene_summary.as_deref(),
        Some(SUMMARY)
    );
    assert_eq!(
        opening.scene_purpose.planned_purpose.as_deref(),
        Some(PURPOSE)
    );

    let mut leaks = Vec::new();
    for intent in [PrepareSceneIntent::Revise, PrepareSceneIntent::Continue] {
        let prepared = f
            .svc
            .prepare_scene(PrepareSceneInput {
                intent: Some(intent),
                ..f.prepare_input(8)
            })
            .await
            .unwrap();
        assert_eq!(prepared.scene_id.as_deref(), Some(saved.scene_id.as_str()));
        assert_eq!(
            prepared.scene_purpose.content_rating,
            ContentRating::General
        );
        assert_eq!(prepared.existing_prose.as_deref(), Some(INCUMBENT));
        let output = serde_json::to_string(&prepared).unwrap();
        let packet = prepared.drafting_packet_v1.unwrap();
        let rendered = assemble_packet(packet, &budget(), Some(&VerifiedFixtureTokenizer)).unwrap();
        for marker in PRIVATE_FIELDS {
            if output.contains(marker) || rendered.messages.user.contains(marker) {
                leaks.push((intent.as_str(), marker));
            }
        }
    }
    let context = f.svc.get_scene_context(f.context_input(8)).await.unwrap();
    let tail = context.novel.previous_scene_tail.as_ref().unwrap();
    assert_eq!(tail.scene_id, earlier);
    assert_eq!(tail.excerpt, "The ferry landed.");
    assert!(tail.elided_reason.is_some());
    let rendered_context = crate::format::format_scene_context_markdown(
        None,
        &context.hard_constraints,
        &context.novel,
        &context.scene,
    );
    let context = serde_json::to_string(&context).unwrap();
    for marker in PRIVATE_FIELDS {
        assert!(
            !context.contains(marker) && !rendered_context.contains(marker),
            "{marker}"
        );
    }
    assert!(
        leaks.is_empty(),
        "the General incumbent received plan text: {leaks:?}"
    );
    assert_eq!(
        opening.scene_purpose.chapter_synopsis.as_deref(),
        Some(TITLE)
    );
}

#[tokio::test]
async fn t49_inherited_incumbent_cannot_reimport_derived_plan_beats() {
    use spindle_core::models::{CreateBranchInput, SwitchBranchInput};

    const SAVED_SUMMARY: &str = "The ferry landed.";
    const PLAN_SUMMARY: &str = "The harbor doctor shows Inez the drowned watch.";
    let f = CraftFixture::new().await;
    let parent_scene = f.save_scene(8, ContentRating::Teen).await;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            name: "Alternative landing".into(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id,
        })
        .await
        .unwrap();
    let mut target = f.planned_scene(8, PLAN_SUMMARY, "");
    target.content_rating = Some(ContentRating::Mature);
    target.beat_structure.clear();
    let mut plan = PlanChapterInput {
        project_id: f.project.project_id.clone(),
        book_number: 1,
        chapter_number: 1,
        pov_character_id: Some(f.inez.clone()),
        synopsis: "The ferry lands.".into(),
        target_theme_ids: Vec::new(),
        target_conflict_ids: Vec::new(),
        target_plot_line_ids: Vec::new(),
        scenes: vec![target],
    };
    f.svc.plan_chapter(plan.clone()).await.unwrap();

    let draft = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(draft.scene_purpose.expected_beats, [PLAN_SUMMARY]);
    let revise_input = PrepareSceneInput {
        intent: Some(PrepareSceneIntent::Revise),
        ..f.prepare_input(8)
    };
    let revise = f.svc.prepare_scene(revise_input.clone()).await.unwrap();
    assert_eq!(revise.scene_id.as_deref(), Some(parent_scene.as_str()));
    assert_eq!(revise.scene_purpose.content_rating, ContentRating::Teen);
    let leaked = serde_json::to_string(&revise)
        .unwrap()
        .contains(PLAN_SUMMARY);

    for rating in [Some(ContentRating::Teen), None] {
        plan.scenes[0].content_rating = rating;
        f.svc.plan_chapter(plan.clone()).await.unwrap();
        let allowed = f.svc.prepare_scene(revise_input.clone()).await.unwrap();
        assert_eq!(
            allowed.scene_purpose.scene_summary.as_deref(),
            Some(PLAN_SUMMARY)
        );
        assert_eq!(allowed.scene_purpose.expected_beats, [PLAN_SUMMARY]);
        assert_eq!(
            allowed.drafting_packet_v1.unwrap().scene_card.goal,
            PLAN_SUMMARY
        );
    }

    assert!(
        !leaked,
        "Teen revision received the child branch's Mature plan"
    );
    assert_eq!(
        revise.scene_purpose.scene_summary.as_deref(),
        Some(SAVED_SUMMARY)
    );
    assert!(revise.scene_purpose.expected_beats.is_empty());
    let packet = revise.drafting_packet_v1.unwrap();
    assert_eq!(packet.scene_card.goal, SAVED_SUMMARY);
    assert!(packet.scene_card.required_beats.is_empty());
}

#[tokio::test]
async fn t32_fresh_chapter_guidance_reaches_general_draft_before_planning() {
    const GUIDANCE: &str = "Open with the harbor bell just before dawn.";
    let f = CraftFixture::new().await;
    let mut outline = chapter_guidance_input(&f, GUIDANCE);
    outline.entity_id = Some(f.project.chapter_id.clone());
    f.svc
        .repository
        .delete_chapter_plans_for_chapter(&f.project.project_id, &f.project.branch_id, 1, 1)
        .await
        .unwrap();
    f.svc.set_chapter_outline(outline).await.unwrap();
    let draft = f.svc.prepare_scene(f.prepare_input(1)).await.unwrap();
    assert_eq!(draft.scene_purpose.content_rating, ContentRating::General);
    assert_eq!(
        draft.scene_purpose.chapter_guidance.unwrap().content,
        GUIDANCE
    );
}

#[tokio::test]
async fn t32_chapter_guidance_keeps_its_source_when_an_explicit_plan_is_replaced() {
    const GUIDANCE: &str = "Keep the unspoken quarrel central to the chapter.";
    let f = CraftFixture::new().await;
    let mut planned = f.planned_scene(8, "", "The quarrel reaches its conclusion.");
    planned.content_rating = Some(ContentRating::Explicit);
    f.svc
        .plan_chapter(PlanChapterInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(f.inez.clone()),
            synopsis: "Read the log.".into(),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![
                f.planned_scene(2, "Inez opens the log.", "A beginning."),
                planned,
            ],
        })
        .await
        .unwrap();
    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, GUIDANCE))
        .await
        .unwrap();
    let explicit = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(
        explicit.scene_purpose.chapter_guidance.unwrap().content,
        GUIDANCE
    );
    f.plan(2).await;
    let rerated = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&rerated).unwrap().contains(GUIDANCE));
}

#[tokio::test]
async fn t32_pre_source_v2_checkpoint_retries_and_restores_unknown_guidance() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    const LEGACY: &str = "The harbor watch kept the severed mooring line.";
    const FRESH: &str = "The bell marks the change of watch.";
    let f = CraftFixture::new().await;
    f.svc.repository.pool().write(|conn| {
        conn.execute(
            "UPDATE chapter_outline SET content = ?1, beats = '[]', format = 'markdown', origin = NULL",
            [LEGACY],
        )?;
        Ok(())
    }).await.unwrap();

    let input = CreateSavePointInput {
        project_id: f.project.project_id.clone(),
        name: "Chapter outline before source tracking".into(),
        description: None,
    };
    let save = f.svc.create_save_point(input.clone()).await.unwrap();
    let saved = f
        .svc
        .repository
        .get_save_point(&save.save_point_id)
        .await
        .unwrap();
    let path = f
        .svc
        .repository
        .data_dir()
        .join(saved.snapshot_file_path.unwrap());
    let mut payload: serde_json::Value =
        serde_json::from_slice(&std::fs::read(&path).unwrap()).unwrap();
    payload["tables"]["chapter_outline"][0]
        .as_object_mut()
        .unwrap()
        .remove("guidance_source_rating");
    std::fs::write(&path, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
    let unpublished = save.save_point_id.clone();
    f.svc
        .repository
        .pool()
        .write(move |conn| {
            conn.execute("DELETE FROM save_point WHERE id = ?1", [unpublished])?;
            Ok(())
        })
        .await
        .unwrap();
    let mut mismatched = payload.clone();
    mismatched["tables"]["chapter_outline"][0]["content"] = "Different stored guidance.".into();
    std::fs::write(&path, serde_json::to_vec_pretty(&mismatched).unwrap()).unwrap();
    let collision = f
        .svc
        .create_save_point_with_id(
            input.clone(),
            Some(&f.project.branch_id),
            &save.save_point_id,
        )
        .await
        .unwrap_err();
    assert!(collision.to_string().contains("different pre-image"));
    std::fs::write(&path, serde_json::to_vec_pretty(&payload).unwrap()).unwrap();
    f.svc
        .create_save_point_with_id(input, Some(&f.project.branch_id), &save.save_point_id)
        .await
        .unwrap();

    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, FRESH))
        .await
        .unwrap();
    let fresh = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(fresh.scene_purpose.chapter_guidance.unwrap().content, FRESH);
    let known = f
        .svc
        .create_save_point(CreateSavePointInput {
            project_id: f.project.project_id.clone(),
            name: "Chapter outline with source tracking".into(),
            description: None,
        })
        .await
        .unwrap();
    f.svc
        .restore_save_point(RestoreSavePointInput {
            project_id: f.project.project_id.clone(),
            save_point_id: save.save_point_id,
        })
        .await
        .unwrap();

    // A same-body retry cannot replace missing historical source provenance.
    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, LEGACY))
        .await
        .unwrap();
    let legacy = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&legacy).unwrap().contains(LEGACY));
    assert!(
        legacy
            .coverage
            .unavailable_passes
            .iter()
            .any(|pass| pass.pass == "chapter_guidance")
    );
    f.save_scene(9, ContentRating::Explicit).await;
    let explicit = f
        .svc
        .prepare_scene(PrepareSceneInput {
            intent: Some(PrepareSceneIntent::Revise),
            ..f.prepare_input(9)
        })
        .await
        .unwrap();
    assert_eq!(
        explicit.scene_purpose.chapter_guidance.unwrap().content,
        LEGACY
    );

    f.svc
        .restore_save_point(RestoreSavePointInput {
            project_id: f.project.project_id.clone(),
            save_point_id: known.save_point_id,
        })
        .await
        .unwrap();
    let restored = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(
        restored.scene_purpose.chapter_guidance.unwrap().content,
        FRESH
    );
}

#[tokio::test]
async fn t32_known_guidance_provenance_changes_preparation_and_checkpoint_identity() {
    use spindle_core::models::StandaloneCheckpoint;

    const GUIDANCE: &str = "Put the folded ferry schedule in Inez's pocket.";
    let f = CraftFixture::new().await;
    let scene_id = f.save_scene(8, ContentRating::General).await;
    f.svc
        .set_chapter_outline(chapter_guidance_input(&f, GUIDANCE))
        .await
        .unwrap();
    let repository = &f.svc.repository;
    let scope = StandaloneCheckpoint {
        run_id: "chapter-guidance-source".into(),
        branch_id: f.project.branch_id.clone(),
        book_number: 1,
        start_chapter: 1,
        end_chapter: 1,
        sampled_scene_ids: Some(vec![scene_id]),
    };
    let key = repository
        .checkpoint_key(&f.project.project_id, &scope)
        .await
        .unwrap();
    let clearance = repository.begin_checkpoint(&key).await.unwrap();
    let prepared = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert_eq!(
        prepared
            .scene_purpose
            .chapter_guidance
            .as_ref()
            .unwrap()
            .content,
        GUIDANCE
    );

    // Change only the stored provenance so the outline identity, timestamp,
    // text, and every live source remain identical.
    repository
        .pool()
        .write(|conn| {
            let changed = conn.execute(
                "UPDATE chapter_outline SET guidance_source_rating = 'Explicit'
             WHERE guidance_source_rating = 'General'",
                [],
            )?;
            assert_eq!(changed, 1);
            Ok(())
        })
        .await
        .unwrap();
    let changed_key = repository
        .checkpoint_key(&f.project.project_id, &scope)
        .await
        .unwrap();
    let withheld = repository.begin_checkpoint(&changed_key).await.unwrap();
    assert_ne!(clearance.save_point_id, withheld.save_point_id);
    let freshness = f
        .svc
        .check_prepare_scene_freshness(
            &prepared.project_id,
            &prepared.branch_id,
            &prepared.placement,
            prepared.scene_id.as_deref(),
            &prepared.dependency_tokens,
        )
        .await
        .unwrap();
    assert_eq!(freshness.stale_components, ["plan"]);
    assert!(
        f.svc
            .prepare_scene(f.prepare_input(8))
            .await
            .unwrap()
            .scene_purpose
            .chapter_guidance
            .is_none()
    );
}

#[tokio::test]
async fn scene_craft_previous_prose_respects_known_and_unknown_target_ratings() {
    let f = CraftFixture::new().await;
    let ratings = [
        ContentRating::General,
        ContentRating::Teen,
        ContentRating::Mature,
        ContentRating::Explicit,
    ];
    for (rank, rating) in ratings.iter().enumerate() {
        let id = f.save_scene(3, rating.clone()).await;
        // Slot four has neither prose nor a planned rating.
        let context = f
            .svc
            .get_scene_context_envelope(f.context_input(4))
            .await
            .unwrap();
        let tail = context.novel.previous_scene_tail.as_ref().unwrap();
        assert_eq!(tail.scene_id, id);
        assert_eq!(
            tail.elided_reason.is_none(),
            rank == 0,
            "{rating:?} -> unknown"
        );

        for (target_rank, target) in ratings.iter().enumerate() {
            f.save_scene(8, target.clone()).await;
            let input = PrepareSceneInput {
                intent: Some(PrepareSceneIntent::Revise),
                ..f.prepare_input(8)
            };
            let prep = f.svc.prepare_scene(input).await.unwrap();
            assert_eq!(&prep.scene_purpose.content_rating, target);
            let tail = prep.novel.previous_scene_tail.as_ref().unwrap();
            assert_eq!(tail.scene_id, id);
            assert_eq!(
                tail.elided_reason.is_none(),
                rank <= target_rank,
                "{rating:?} -> {target:?}"
            );
        }
    }
}

#[tokio::test]
async fn scene_craft_previous_prose_elides_higher_rated_tails_and_recent_text_in_preparation() {
    let f = CraftFixture::new().await;
    let source_text = "The ferry pulled up to the landing.";
    for rating in [
        ContentRating::General,
        ContentRating::Mature,
        ContentRating::Teen,
        ContentRating::Explicit,
    ] {
        let id = f.save_scene(3, rating.clone()).await;
        let prep = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
        assert_eq!(prep.scene_purpose.content_rating, ContentRating::General);
        let tail = prep.novel.previous_scene_tail.as_ref().unwrap();
        assert_eq!(tail.scene_id, id);
        let raw = serde_json::to_string(&prep).unwrap();
        if rating == ContentRating::General {
            assert!(raw.contains(source_text));
            assert!(tail.elided_reason.is_none());
        } else {
            assert!(
                !raw.contains(source_text),
                "{rating:?} body reached General preparation"
            );
            assert_eq!(tail.excerpt, "The ferry landed.");
            assert!(
                tail.elided_reason
                    .as_ref()
                    .unwrap()
                    .contains(rating.as_str())
            );
        }
    }
}

async fn checkpoint_with_pre_v77_cues() -> (
    CraftFixture,
    spindle_core::models::CreateSavePointInput,
    String,
    spindle_core::models::StandaloneCheckpoint,
    String,
) {
    use spindle_core::models::{
        CreateSavePointInput, SaveVoiceAnchorInput, StandaloneCheckpoint, VoiceAnchorKind,
    };
    let f = CraftFixture::new().await;
    let scene_id = f.save_scene(3, ContentRating::General).await;
    review_commit_marker(&f, scene_id.clone(), "show the council the original log").await;
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(scene_id.clone()),
            ..voice("terse", "The lake will keep its own record.")
        },
    )
    .await;
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            scene_id: Some(scene_id.clone()),
            excerpt: Some("Even the ferry stayed put.".into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            excerpt: Some("In winter she took the train.".into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap();

    let repo = f.svc.repository();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(
                "ALTER TABLE character_state DROP COLUMN drafting_source;
            ALTER TABLE character_state DROP COLUMN authored_fields;
            ALTER TABLE character_voice_profile DROP COLUMN drafting_source;
            ALTER TABLE voice_anchor DROP COLUMN drafting_source;",
            )?;
            Ok(())
        })
        .await
        .unwrap();

    let request = CreateSavePointInput {
        project_id: f.project.project_id.clone(),
        name: "Winter manifest".into(),
        description: None,
    };
    let old = f.svc.create_save_point(request.clone()).await.unwrap();
    let scope = StandaloneCheckpoint {
        run_id: "winter-manifest".into(),
        branch_id: f.project.branch_id.clone(),
        book_number: 1,
        start_chapter: 1,
        end_chapter: 1,
        sampled_scene_ids: Some(vec![scene_id]),
    };
    let key = repo
        .checkpoint_key(&f.project.project_id, &scope)
        .await
        .unwrap();
    let reservation = repo.begin_checkpoint(&key).await.unwrap();
    repo.pool()
        .write(|conn| {
            conn.execute_batch(include_str!(
                "../../../../../migrations/V0077__drafting_cue_sources.sql"
            ))?;
            Ok(())
        })
        .await
        .unwrap();

    (
        f,
        request,
        old.save_point_id,
        scope,
        reservation.save_point_id,
    )
}

#[tokio::test]
async fn scene_craft_pre_v77_cue_snapshot_restores_without_certifying_a_newer_source() {
    use spindle_core::models::RestoreSavePointInput;
    let (f, _, id, scope, _) = checkpoint_with_pre_v77_cues().await;
    let source = &scope.sampled_scene_ids.as_ref().unwrap()[0];
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("different", "A change after migration.")
        },
    )
    .await;
    let result = f
        .svc
        .restore_save_point(RestoreSavePointInput {
            project_id: f.project.project_id.clone(),
            save_point_id: id,
        })
        .await;
    assert!(result.is_ok(), "legacy restore: {:?}", result.err());
    let source = source.clone();
    f.svc.repository().pool().read(move|conn|{
        for (table,column) in [("character_state","scene_id"),("character_voice_profile","established_in_scene_id"),("voice_anchor","scene_id")] {
            let expected=serde_json::json!({"scene_id":source}).to_string();
            let sql=format!("SELECT drafting_source FROM {table} WHERE {column}=?1");
            let evidence:Option<String>=conn.query_row(&sql,[&source],|r| r.get(0))?;
            assert_eq!(evidence.as_deref(),Some(expected.as_str()),"{table}");
        }
        let unstamped:i64=conn.query_row("SELECT count(*) FROM voice_anchor WHERE scene_id IS NULL AND drafting_source IS NULL",[],|r|r.get(0))?;
        assert_eq!(unstamped,1);
        let masks:i64=conn.query_row("SELECT count(*) FROM character_state WHERE authored_fields IS NOT NULL",[],|r|r.get(0))?;
        assert_eq!(masks,0);
        Ok(())
    }).await.unwrap();
    let revised = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let reply = serde_json::to_string(&revised).unwrap();
    assert!(!reply.contains("A change after migration."));
    assert!(reply.contains("The lake will keep its own record."));
}

#[tokio::test]
async fn scene_craft_pre_v77_cue_checkpoint_keeps_its_identity_until_authorship_changes() {
    let (f, _, _, scope, before) = checkpoint_with_pre_v77_cues().await;
    let repo = f.svc.repository();
    let key = repo
        .checkpoint_key(&f.project.project_id, &scope)
        .await
        .unwrap();
    let migrated = repo.begin_checkpoint(&key).await.unwrap();
    assert_eq!(
        migrated.save_point_id, before,
        "a link-only migration is not a new review"
    );

    // A source with the same link but more information must have its own identity.
    repo.pool()
        .write(|conn| {
            let n = conn.execute(
                "UPDATE character_state SET authored_fields=json_object('emotional_state',json('false'),'goals',json('true'),'notes',json('false'),'status',json('false'),'source_summary',json('false')) WHERE scene_id IS NOT NULL",
                [],
            )?;
            assert!(n > 0);
            Ok(())
        })
        .await
        .unwrap();
    let changed_key = repo
        .checkpoint_key(&f.project.project_id, &scope)
        .await
        .unwrap();
    assert_ne!(
        repo.begin_checkpoint(&changed_key)
            .await
            .unwrap()
            .save_point_id,
        before
    );
}

#[tokio::test]
async fn scene_craft_pre_v77_cue_publication_retry_preserves_the_published_file() {
    let (f, request, id, _, _) = checkpoint_with_pre_v77_cues().await;
    let repo = f.svc.repository();
    let path = repo.data_dir().join(
        repo.get_save_point(&id)
            .await
            .unwrap()
            .snapshot_file_path
            .unwrap(),
    );
    let bytes = std::fs::read(&path).unwrap();
    let mut mixed: serde_json::Value = serde_json::from_slice(&bytes).unwrap();
    let anchors = mixed["tables"]["voice_anchor"].as_array_mut().unwrap();
    assert_eq!(anchors.len(), 2);
    assert!(anchors.iter().all(|v| v.get("drafting_source").is_none()));
    let saved = f
        .svc
        .create_save_point_with_id(request.clone(), Some(&f.project.branch_id), &id)
        .await
        .unwrap();
    assert_eq!(saved.save_point_id, id);
    let unpublished = id.clone();
    repo.pool()
        .write(move |conn| {
            conn.execute("DELETE FROM save_point WHERE id=?1", [unpublished])?;
            Ok(())
        })
        .await
        .unwrap();
    anchors[1]["drafting_source"] = serde_json::Value::Null;
    std::fs::write(&path, serde_json::to_vec_pretty(&mixed).unwrap()).unwrap();
    assert!(
        f.svc
            .create_save_point_with_id(request.clone(), Some(&f.project.branch_id), &id)
            .await
            .is_err()
    );
    std::fs::write(&path, &bytes).unwrap();
    let retried = f
        .svc
        .create_save_point_with_id(request, Some(&f.project.branch_id), &id)
        .await
        .unwrap();
    assert_eq!(retried.save_point_id, id);
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[tokio::test]
async fn scene_craft_pre_v77_cue_legacy_rows_do_not_inherit_later_authorship() {
    use crate::sqlite::repository::{BranchRestoreSnapshot, SnapshotVersion};

    let (f, _, id, scope, _) = checkpoint_with_pre_v77_cues().await;
    let repo = f.svc.repository();
    let path = repo.data_dir().join(
        repo.get_save_point(&id)
            .await
            .unwrap()
            .snapshot_file_path
            .unwrap(),
    );
    let old: serde_json::Value = serde_json::from_slice(&std::fs::read(path).unwrap()).unwrap();
    let source = &scope.sampled_scene_ids.as_ref().unwrap()[0];
    let mut snapshot = BranchRestoreSnapshot {
        version: SnapshotVersion::Legacy,
        rows_by_table: serde_json::from_value(old["tables"].clone()).unwrap(),
    };
    snapshot
        .rows_by_table
        .retain(|name, _| matches!(name.as_str(), "character_state" | "character_voice_profile"));
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            ..voice("strident", "Only on the newer page.")
        },
    )
    .await;
    repo.pool().write(|conn|{
        let n=conn.execute("UPDATE character_state SET authored_fields=json_object('emotional_state',json('true'),'goals',json('true'),'notes',json('false'),'status',json('false'),'source_summary',json('false')) WHERE scene_id IS NOT NULL",[])?;
        assert!(n>0);
        Ok(())
    }).await.unwrap();
    repo.restore_branch_snapshot(&f.project.project_id, &f.project.branch_id, &snapshot)
        .await
        .unwrap();

    let source = source.clone();
    repo.pool().read(move|conn|{
        let evidence:String=conn.query_row("SELECT drafting_source FROM character_voice_profile WHERE established_in_scene_id=?1",[&source],|row|row.get(0))?;
        let authors:i64=conn.query_row("SELECT count(*) FROM character_state WHERE authored_fields IS NOT NULL",[],|row|row.get(0))?;
        assert_eq!((serde_json::from_str::<serde_json::Value>(&evidence).unwrap(),authors),(serde_json::json!({"scene_id":source}),0));
        Ok(())
    }).await.unwrap();
}

#[tokio::test]
async fn scene_craft_voice_retention_declared_downgrade_with_excerpt_suffix_keeps_old_text_protected()
 {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};
    let f = CraftFixture::new().await;
    let marker = "A private sentence retained verbatim in a longer excerpt.";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            content_rating: Some(ContentRating::Explicit),
            excerpt: Some(marker.into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&general).unwrap().contains(marker));
    let mut higher = f.prepare_input(9);
    higher.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    assert!(
        serde_json::to_string(&f.svc.prepare_scene(higher).await.unwrap())
            .unwrap()
            .contains(marker)
    );
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            anchor_id: Some(anchor.id),
            excerpt: Some(format!("{marker} Then the ferry bell rang.")),
            content_rating: Some(ContentRating::General),
            ..Default::default()
        })
        .await
        .unwrap();
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&general).unwrap().contains(marker),
        "adding a sentence lowered the rating of the unchanged first sentence"
    );
}

#[tokio::test]
async fn scene_craft_voice_retention_voice_profile_example_suffix_keeps_old_text_protected() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "A private example retained verbatim in a longer example.";
    let profile = |example| CharacterVoiceProfileData {
        established_in_scene_id: Some(source.clone()),
        example_lines: vec![example],
        ..Default::default()
    };
    f.set_voice(&f.inez, profile(marker.into())).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&general).unwrap().contains(marker));
    let mut higher = f.prepare_input(9);
    higher.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    higher.character_ids = vec![f.inez.clone()];
    assert!(
        serde_json::to_string(&f.svc.prepare_scene(higher).await.unwrap())
            .unwrap()
            .contains(marker)
    );
    f.set_voice(&f.inez, profile(format!("{marker} The ferry bell rang.")))
        .await;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&general).unwrap().contains(marker),
        "adding a sentence rebound the unchanged example prose to the General scene"
    );
}

#[tokio::test]
async fn scene_craft_voice_retention_old_anchor_request_retry_after_replacement_keeps_original_binding()
 {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "Private anchor in the original exact edit request.";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            scene_id: Some(source.clone()),
            excerpt: Some("The old sample.".into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let original_edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(anchor.id),
        excerpt: Some(marker.into()),
        ..Default::default()
    };
    f.svc
        .save_voice_anchor(original_edit.clone())
        .await
        .unwrap();
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    assert!(
        !serde_json::to_string(&f.svc.prepare_scene(f.prepare_input(8)).await.unwrap())
            .unwrap()
            .contains(marker)
    );
    let new_sample = "The round ferry lamp threw long shadows.";
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some(new_sample.into()),
            ..original_edit.clone()
        })
        .await
        .unwrap();
    assert!(
        serde_json::to_string(&f.svc.prepare_scene(f.prepare_input(8)).await.unwrap())
            .unwrap()
            .contains(new_sample)
    );
    f.svc.save_voice_anchor(original_edit).await.unwrap();
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&general).unwrap().contains(marker),
        "the exact older request was rebound to the new rating after an intervening replacement"
    );
    let mut explicit = f.prepare_input(9);
    explicit.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    let explicit = f.svc.prepare_scene(explicit).await.unwrap();
    assert!(serde_json::to_string(&explicit).unwrap().contains(marker));
}

#[tokio::test]
async fn scene_craft_voice_retention_batch_profile_keeps_a_contained_example() {
    use spindle_core::models::{
        BatchSetCharacterVoiceProfileItem, BatchSetCharacterVoiceProfilesInput,
    };

    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "Fold the sealed letter before dawn.";
    let public = "The bell announced the arrival.";
    f.set_voice(
        &f.inez,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            example_lines: vec![format!(
                "The captain whispered. {marker} Leave it downstairs."
            )],
            ..Default::default()
        },
    )
    .await;
    f.set_voice(
        &f.rowan,
        CharacterVoiceProfileData {
            established_in_scene_id: Some(source.clone()),
            vocabulary: vec!["bell".into()],
            ..Default::default()
        },
    )
    .await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let batch = BatchSetCharacterVoiceProfilesInput {
        project_id: f.project.project_id.clone(),
        branch_id: f.project.branch_id.clone(),
        items: [
            (f.inez.clone(), "Fold the sealed  letter before dawn."),
            (f.rowan.clone(), public),
        ]
        .into_iter()
        .map(|(character_id, line)| BatchSetCharacterVoiceProfileItem {
            character_id,
            profile: CharacterVoiceProfileData {
                established_in_scene_id: Some(source.clone()),
                example_lines: vec![line.into()],
                ..Default::default()
            },
        })
        .collect(),
        dry_run: None,
    };
    f.svc
        .batch_set_character_voice_profiles(batch)
        .await
        .unwrap();

    let mut general = f.prepare_input(8);
    general.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let general = serde_json::to_string(&f.svc.prepare_scene(general).await.unwrap()).unwrap();
    assert!(
        general.contains(public),
        "a common word blocked a new example"
    );
    assert!(!general.contains("letter before dawn."));
    let mut explicit = f.prepare_input(9);
    explicit.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    explicit.character_ids = vec![f.inez.clone()];
    let explicit = serde_json::to_string(&f.svc.prepare_scene(explicit).await.unwrap()).unwrap();
    assert!(explicit.contains("letter before dawn."));
}

#[tokio::test]
async fn scene_craft_voice_retention_anti_example_note_keeps_provenance_through_edits() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "Underline the keeper's false testimony.";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::AntiExample),
            scene_id: Some(source.clone()),
            excerpt: Some("Old cadence.".into()),
            note: Some(format!(
                "The last instruction. {marker} Separate it from the log."
            )),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(anchor.id),
        excerpt: Some("Try an unrelated rhythm.".into()),
        note: Some("Underline the keeper's  false testimony.".into()),
        ..Default::default()
    };
    f.svc.save_voice_anchor(edit.clone()).await.unwrap();
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            note: Some(format!("Before filing the report. {marker}")),
            ..edit.clone()
        })
        .await
        .unwrap();
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&general).unwrap().contains(marker));
    let mut explicit = f.prepare_input(9);
    explicit.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    let explicit = f.svc.prepare_scene(explicit).await.unwrap();
    assert!(serde_json::to_string(&explicit).unwrap().contains(marker));

    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            note: Some("".into()),
            excerpt: Some("An independent public anti-example.".into()),
            ..edit
        })
        .await
        .unwrap();
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&general)
            .unwrap()
            .contains("An independent public anti-example.")
    );
}

#[tokio::test]
async fn scene_craft_voice_retention_replayed_parent_text_preserves_declared_rating_on_child() {
    use spindle_core::models::{
        CreateBranchInput, SaveVoiceAnchorInput, SwitchBranchInput, VoiceAnchorKind,
    };

    let f = CraftFixture::new().await;
    let marker = "The keeper never spoke of the broken oath.";
    let parent = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            excerpt: Some(marker.into()),
            content_rating: Some(ContentRating::Explicit),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            name: "Child voice replay".into(),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
    let edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(parent.id.clone()),
        content_rating: Some(ContentRating::General),
        ..Default::default()
    };
    let replacement = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some("The lamp glowed green through the rain.".into()),
            ..edit.clone()
        })
        .await
        .unwrap();
    assert_eq!(replacement.anchor.branch_id, child.branch_id);
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&general)
            .unwrap()
            .contains("The lamp glowed green through the rain.")
    );
    let replay = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some(marker.into()),
            ..edit
        })
        .await
        .unwrap();
    assert_eq!(replay.anchor.id, replacement.anchor.id);
    assert_eq!(replay.anchor.content_rating, ContentRating::Explicit);
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&general).unwrap().contains(marker));
    let mut explicit = f.prepare_input(9);
    explicit.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    let explicit = f.svc.prepare_scene(explicit).await.unwrap();
    assert!(serde_json::to_string(&explicit).unwrap().contains(marker));

    let parent = f
        .svc
        .repository()
        .get_voice_anchor(&f.project.project_id, &parent.id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(parent.excerpt, marker);
    assert_eq!(parent.content_rating, ContentRating::Explicit);
}

#[tokio::test]
async fn scene_craft_voice_retention_replay_stays_restricted_after_many_replacements() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "The sealed manifest was signed by a dead man.";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            scene_id: Some(source.clone()),
            excerpt: Some(marker.into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(anchor.id),
        ..Default::default()
    };
    for n in 0..32 {
        f.svc
            .save_voice_anchor(SaveVoiceAnchorInput {
                excerpt: Some(format!("The watchkeeper logged arrival {n} in the book.")),
                ..edit.clone()
            })
            .await
            .unwrap();
    }
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&general)
            .unwrap()
            .contains("The watchkeeper logged arrival 31 in the book.")
    );
    let id = edit.anchor_id.clone().unwrap();
    let stored: String = f
        .svc
        .repository()
        .pool()
        .read(move |conn| {
            conn.query_row(
                "SELECT drafting_source FROM voice_anchor WHERE id = ?1",
                [id],
                |row| row.get(0),
            )
        })
        .await
        .unwrap();
    assert!(!stored.contains(marker));
    assert!(
        stored.len() < 16_384,
        "stored replay evidence exceeded the bounded fixture size"
    );
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some(marker.into()),
            ..edit.clone()
        })
        .await
        .unwrap();
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&general).unwrap().contains(marker));
    let fresh = "Waves rolled gently up the empty beach.";
    f.svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some(fresh.into()),
            ..edit
        })
        .await
        .unwrap();
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(serde_json::to_string(&general).unwrap().contains(fresh));
}

#[tokio::test]
async fn scene_craft_voice_retention_short_standalone_sentence_keeps_declared_rating() {
    use spindle_core::models::{SaveVoiceAnchorInput, VoiceAnchorKind};

    let f = CraftFixture::new().await;
    let marker = "Hide it.";
    let anchor = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: f.project.project_id.clone(),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            content_rating: Some(ContentRating::Explicit),
            excerpt: Some(marker.into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor;
    let edit = SaveVoiceAnchorInput {
        project_id: f.project.project_id.clone(),
        anchor_id: Some(anchor.id),
        content_rating: Some(ContentRating::General),
        ..Default::default()
    };
    let appended = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some(format!("{marker} The ferry whistle sounded twice.")),
            ..edit.clone()
        })
        .await
        .unwrap()
        .anchor;
    assert_eq!(appended.content_rating, ContentRating::Explicit);
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&general).unwrap().contains(marker));

    let new_sample = "Find the cask and hide it.";
    let replacement = f
        .svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            excerpt: Some(new_sample.into()),
            ..edit
        })
        .await
        .unwrap()
        .anchor;
    assert_eq!(replacement.content_rating, ContentRating::General);
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&general)
            .unwrap()
            .contains(new_sample)
    );
}

#[tokio::test]
async fn t54_clean_merge_keeps_target_replay_history_without_reviving_superseded_state() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::Explicit).await;
    let restricted = "Inez remembers the exact restricted target-branch commitment.";
    let accepted = "Inez coils the rope on the landing at sunrise.";
    review_commit_marker(&f, target.clone(), restricted).await;

    let mut explicit = f.prepare_input(9);
    explicit.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    explicit.character_ids = vec![f.inez.clone()];
    let before = f.svc.prepare_scene(explicit.clone()).await.unwrap();
    assert!(
        serde_json::to_string(&before.scene.characters)
            .unwrap()
            .contains(restricted)
    );
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    t54_merge_state(&f, accepted, ContentRating::General).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    let mut at_source = f.prepare_input(2);
    at_source.scene_id = Some(target.clone());
    at_source.character_ids = vec![f.inez.clone()];
    let at_source = f.svc.prepare_scene(at_source).await.unwrap();
    let entry = serde_json::to_string(&at_source.scene.characters).unwrap();
    assert!(!entry.contains(accepted) && !entry.contains(restricted));

    let after = f.svc.prepare_scene(explicit.clone()).await.unwrap();
    let state = serde_json::to_string(&after.scene.characters).unwrap();
    assert!(state.contains(accepted) && !state.contains(restricted));

    review_commit_marker(&f, target.clone(), restricted).await;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&general.scene.characters).unwrap();
    assert_eq!(
        (state.contains(restricted), state.contains(accepted)),
        (false, true)
    );

    let replay = f.svc.prepare_scene(explicit).await.unwrap();
    assert!(
        serde_json::to_string(&replay.scene.characters)
            .unwrap()
            .contains(restricted)
    );

    let edited = "Inez plans to visit the lighthouse after breakfast.";
    review_commit_marker(&f, target, edited).await;
    let edit = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&edit.scene.characters)
            .unwrap()
            .contains(edited)
    );
}

#[tokio::test]
async fn t54_clean_merge_preserves_independently_cleared_public_state() {
    let f = CraftFixture::new().await;
    let original = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "Inez takes independent responsibility for the floodgate.";
    review_commit_marker(&f, original.clone(), marker).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, original);

    t54_merge_state(&f, marker, ContentRating::General).await;
    let merged = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&merged.scene.characters)
            .unwrap()
            .contains(marker)
    );

    let later = f.save_scene(3, ContentRating::General).await;
    review_commit_marker(&f, later, marker).await;
    let later = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&later.scene.characters)
            .unwrap()
            .contains(marker)
    );
}

#[tokio::test]
async fn t54_clean_merge_keeps_superseded_public_state_out_of_live_continuity() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let superseded = "Inez reports the missing luggage to the clerk.";
    let accepted = "Inez hides the letter beneath a loose stair.";
    review_commit_marker(&f, target.clone(), superseded).await;

    t54_merge_state(&f, accepted, ContentRating::Explicit).await;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&general.scene.characters).unwrap();
    assert!(!state.contains(superseded) && !state.contains(accepted));

    assert_eq!(f.save_scene(2, ContentRating::General).await, target);
    review_commit_marker(&f, target, superseded).await;
    let replay = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&replay.scene.characters).unwrap();
    assert!(state.contains(superseded) && !state.contains(accepted));
}

#[tokio::test]
async fn t54_clean_merge_replay_can_use_an_independently_authored_later_scene() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::Explicit).await;
    let restricted = "Inez takes responsibility for the floodgate.";
    review_commit_marker(&f, target.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    t54_merge_state(&f, "Inez coils the rope.", ContentRating::General).await;
    review_commit_marker(&f, target, restricted).await;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&general.scene.characters)
            .unwrap()
            .contains(restricted)
    );

    let separate = f.save_scene(3, ContentRating::General).await;
    review_commit_marker(&f, separate, restricted).await;
    let later = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&later.scene.characters)
            .unwrap()
            .contains(restricted)
    );
}

async fn t54_child_branch(f: &CraftFixture, name: &str) -> String {
    use spindle_core::models::CreateBranchInput;

    f.svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            name: name.into(),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap()
        .branch_id
}

async fn t54_switch_branch(f: &CraftFixture, branch_id: &str) {
    f.svc
        .switch_branch(spindle_core::models::SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: branch_id.into(),
        })
        .await
        .unwrap();
}

async fn t54_merge_branch(f: &CraftFixture, branch: String, applied_scenes: usize) {
    t54_switch_branch(f, &f.project.branch_id).await;
    let merged = f
        .svc
        .merge_branch(spindle_core::models::MergeBranchInput {
            project_id: f.project.project_id.clone(),
            source_branch_id: branch,
            target_branch_id: Some(f.project.branch_id.clone()),
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(!merged.has_conflicts);
    assert_eq!(
        (merged.applied_scenes, merged.applied_character_states),
        (applied_scenes, 1)
    );
}

async fn t54_merge_state(f: &CraftFixture, marker: &str, rating: ContentRating) {
    let child = t54_child_branch(f, &format!("Continuity for {marker}")).await;
    t54_switch_branch(f, &child).await;
    let source = f.save_scene(2, rating).await;
    let scenes = f
        .svc
        .repository()
        .list_scenes_resolved_for_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    assert_ne!(
        scenes
            .iter()
            .find(|scene| scene.scene_order == 2)
            .unwrap()
            .id,
        source
    );
    review_commit_marker(f, source, marker).await;
    t54_merge_branch(f, child, 1).await;
}

#[tokio::test]
async fn t54_clean_merge_keeps_legacy_public_fields_in_an_accepted_child_patch() {
    use spindle_core::models::CommitCharacterStateInput;

    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let legacy = "Inez has a key to the clerk's office.";
    review_commit_marker(&f, target.clone(), legacy).await;
    let legacy_source = target.clone();
    f.svc.repository().pool().write(move |conn| {
        conn.execute(
            "UPDATE character_state SET drafting_source = NULL, authored_fields = NULL WHERE scene_id = ?1",
            [&legacy_source],
        )?;
        Ok(())
    }).await.unwrap();

    let child = t54_child_branch(&f, "State-only child patch").await;
    t54_switch_branch(&f, &child).await;
    let public_status = "Inez is ready to deliver the receipt.";
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(target),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: None,
                status: Some(vec![public_status.into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
    t54_merge_branch(&f, child, 0).await;

    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&general.scene.characters).unwrap();
    assert!(state.contains(legacy) && state.contains(public_status));
}

#[tokio::test]
async fn t54_clean_merge_preserves_replay_history_for_preexisting_child_state() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::Explicit).await;
    let restricted = "Inez remembers the letter she hid.";
    review_commit_marker(&f, target.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    let child = t54_child_branch(&f, "Existing child state").await;
    t54_switch_branch(&f, &child).await;
    review_commit_marker(&f, target, restricted).await;
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&before.scene.characters)
            .unwrap()
            .contains(restricted)
    );

    t54_switch_branch(&f, &f.project.branch_id).await;
    t54_merge_state(&f, "Inez folds the blank receipt.", ContentRating::General).await;
    t54_switch_branch(&f, &child).await;
    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&after.scene.characters)
            .unwrap()
            .contains(restricted)
    );
}

#[tokio::test]
async fn t54_clean_merge_keeps_observations_newer_than_the_incoming_state() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let child = t54_child_branch(&f, "First public branch").await;
    t54_switch_branch(&f, &child).await;
    let source = f.save_scene(2, ContentRating::General).await;
    let public = "Inez folds the receipt.";
    review_commit_marker(&f, source, public).await;

    t54_switch_branch(&f, &f.project.branch_id).await;
    assert_eq!(f.save_scene(2, ContentRating::Explicit).await, target);
    for marker in ["Hidden motive.", "Hidden instruction.", "Hidden location."] {
        review_commit_marker(&f, target.clone(), marker).await;
    }
    let restricted = "Inez owes the captain a hidden favor.";
    review_commit_marker(&f, target.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    t54_merge_branch(&f, child, 1).await;
    review_commit_marker(&f, target, restricted).await;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&general.scene.characters).unwrap();
    assert!(state.contains(public) && !state.contains(restricted));
}

#[tokio::test]
async fn t54_clean_merge_keeps_target_replay_history_through_two_replacements() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::Explicit).await;
    let restricted = "Inez owes the captain a hidden favor.";
    review_commit_marker(&f, target.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    t54_merge_state(&f, "Inez folds the first receipt.", ContentRating::General).await;
    let accepted = "Inez folds the second receipt.";
    t54_merge_state(&f, accepted, ContentRating::General).await;

    review_commit_marker(&f, target, restricted).await;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&general.scene.characters).unwrap();
    assert!(state.contains(accepted) && !state.contains(restricted));
}

#[tokio::test]
async fn t54_clean_merge_replay_history_survives_restoring_a_saved_state() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let checkpoint = |name: &str| CreateSavePointInput {
        project_id: f.project.project_id.clone(),
        name: name.into(),
        description: None,
    };
    let initial = f
        .svc
        .create_save_point(checkpoint("Before the state merge"))
        .await
        .unwrap();

    let child = t54_child_branch(&f, "Public state to accept").await;
    t54_switch_branch(&f, &child).await;
    let source = f.save_scene(2, ContentRating::General).await;
    let public = "Inez folds the pier receipt.";
    review_commit_marker(&f, source, public).await;

    t54_switch_branch(&f, &f.project.branch_id).await;
    assert_eq!(f.save_scene(2, ContentRating::Explicit).await, target);
    for marker in ["Hidden motive.", "Hidden instruction.", "Hidden location."] {
        review_commit_marker(&f, target.clone(), marker).await;
    }
    let restricted = "Inez owes the captain a hidden favor.";
    review_commit_marker(&f, target.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);
    t54_merge_branch(&f, child, 1).await;
    let merged = f
        .svc
        .create_save_point(checkpoint("Accepted state"))
        .await
        .unwrap();

    for save_point_id in [initial.save_point_id, merged.save_point_id] {
        f.svc
            .restore_save_point(RestoreSavePointInput {
                project_id: f.project.project_id.clone(),
                save_point_id,
            })
            .await
            .unwrap();
    }
    let restored = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&restored.scene.characters).unwrap();
    assert!(state.contains(public) && !state.contains(restricted));

    review_commit_marker(&f, target, restricted).await;
    let replay = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&replay.scene.characters).unwrap();
    assert_eq!(
        (state.contains(restricted), state.contains(public)),
        (false, true)
    );
}

#[tokio::test]
async fn t54_clean_merge_withholds_unrecorded_replays_when_history_fills() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::Explicit).await;
    // Each exact patch records a distinct emotional field and goal, so the
    // delayed replay below falls after the first 64 distinct observations.
    for index in 0..35 {
        review_commit_marker(&f, target.clone(), &format!("Private clue number {index}.")).await;
    }
    let restricted = "Inez owes the harbor master a hidden favor.";
    review_commit_marker(&f, target.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    t54_merge_state(
        &f,
        "Inez leaves the ferry at sunrise.",
        ContentRating::General,
    )
    .await;
    let states = f
        .svc
        .repository()
        .list_character_states_by_project_and_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    let accepted = states.iter().find(|state| state.scene_order == 2).unwrap();
    let evidence = serde_json::to_string(&accepted.drafting_source).unwrap();
    assert!(evidence.len() < 24_000);
    assert!(!evidence.contains(restricted) && !evidence.contains("Private clue number"));

    review_commit_marker(&f, target, restricted).await;
    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&general.scene.characters)
            .unwrap()
            .contains(restricted)
    );
}

#[tokio::test]
async fn t21_29_review_replayed_character_state_keeps_same_scene_binding() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "Private continuity goal from the exact replayed commit.";
    review_commit_marker(&f, source.clone(), marker).await;
    let mut higher = f.prepare_input(9);
    higher.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    higher.character_ids = vec![f.inez.clone()];
    assert!(
        serde_json::to_string(&f.svc.prepare_scene(higher).await.unwrap())
            .unwrap()
            .contains(marker)
    );
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(!serde_json::to_string(&before).unwrap().contains(marker));
    review_commit_marker(&f, source, marker).await;
    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&after).unwrap().contains(marker),
        "exact commit replay established private state under the new General revision"
    );
}

#[tokio::test]
async fn t21_29_review_later_explicit_patch_preserves_prior_general_state_at_same_source() {
    use spindle_core::models::CommitCharacterStateInput;
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::General).await;
    let public_status = "Inez logged the arrival with the harbor master.";
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(source.clone()),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: None,
                status: Some(vec![public_status.into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&before)
            .unwrap()
            .contains(public_status)
    );
    assert_eq!(f.save_scene(2, ContentRating::Explicit).await, source);
    let rerated = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&rerated)
            .unwrap()
            .contains(public_status)
    );
    let private_goal = "A private objective added in the later scene revision.";
    review_commit_marker(&f, source, private_goal).await;
    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let actual = serde_json::to_string(&after).unwrap();
    assert!(!actual.contains(private_goal));
    assert!(
        actual.contains(public_status),
        "a withheld patch discarded an earlier cleared state at the same source scene"
    );
}

#[tokio::test]
async fn t21_29_review_clean_scene_merge_keeps_exactly_accepted_state_visible() {
    use spindle_core::models::{CreateBranchInput, MergeBranchInput, SwitchBranchInput};
    let f = CraftFixture::new().await;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            name: "Branch with new scene and state".into(),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
    let scene = f.save_scene(2, ContentRating::General).await;
    let marker = "Inez seeks the bell keeper after the accepted scene.";
    review_commit_marker(&f, scene.clone(), marker).await;
    let mut child_input = f.prepare_input(8);
    child_input.character_ids = vec![f.inez.clone()];
    assert!(
        serde_json::to_string(&f.svc.prepare_scene(child_input).await.unwrap())
            .unwrap()
            .contains(marker)
    );
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: f.project.branch_id.clone(),
        })
        .await
        .unwrap();
    assert!(
        !serde_json::to_string(&f.svc.prepare_scene(f.prepare_input(8)).await.unwrap())
            .unwrap()
            .contains(marker)
    );
    let merged = f
        .svc
        .merge_branch(MergeBranchInput {
            project_id: f.project.project_id.clone(),
            source_branch_id: child.branch_id,
            target_branch_id: Some(f.project.branch_id.clone()),
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(!merged.has_conflicts);
    assert_eq!(merged.applied_scenes, 1);
    assert_eq!(merged.applied_character_states, 1);
    let visible = f
        .svc
        .repository()
        .list_scenes_resolved_for_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    let copied = visible.iter().find(|row| row.scene_order == 2).unwrap();
    assert_ne!(copied.id, scene);
    assert_eq!(copied.content_rating, "General");
    let states = f
        .svc
        .repository()
        .list_character_states_by_project_and_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    let accepted = states
        .iter()
        .find(|state| state.goals.iter().any(|goal| goal == marker))
        .unwrap();
    assert_eq!(accepted.scene_id.as_deref(), Some(copied.id.as_str()));
    assert_eq!(
        (
            accepted.book_number,
            accepted.chapter_number,
            accepted.scene_order
        ),
        (1, 1, 2)
    );
    let mut at_source = f.prepare_input(2);
    at_source.scene_id = Some(copied.id.clone());
    at_source.character_ids = vec![f.inez.clone()];
    let entry = f.svc.prepare_scene(at_source).await.unwrap();
    assert!(
        !serde_json::to_string(&entry.scene.characters)
            .unwrap()
            .contains(marker)
    );
    let actual = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&actual).unwrap().contains(marker),
        "state reported as accepted by the merge stays tied to the now-off-branch scene"
    );
}

#[tokio::test]
async fn t21_29_review_batch_replay_with_a_new_status_keeps_each_field_rating() {
    use spindle_core::models::{CharacterStatePatchEntry, CommitSceneChangesInput};

    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "A restricted goal replayed as part of the batch.";
    let public_status = "Inez counts the lamps on the landing.";
    let batch = |status| CommitSceneChangesInput {
        project_id: f.project.project_id.clone(),
        scene_id: source.clone(),
        character_states: vec![CharacterStatePatchEntry {
            character_id: f.inez.clone(),
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: Some(vec![marker.into()]),
                status,
                notes: None,
                source_summary: None,
            },
        }],
        canonical_facts: Vec::new(),
        relationship_updates: Vec::new(),
        accept_world_rule_risks: false,
        accept_continuity_risks: false,
        continuity_gate: None,
    };
    f.svc.commit_scene_changes(batch(None)).await.unwrap();
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    f.svc
        .commit_scene_changes(batch(Some(vec![public_status.into()])))
        .await
        .unwrap();
    let actual =
        serde_json::to_string(&f.svc.prepare_scene(f.prepare_input(8)).await.unwrap()).unwrap();
    assert!(actual.contains(public_status));
    assert!(
        !actual.contains(marker),
        "a new status lowered the rating of an unchanged goal"
    );
}

#[tokio::test]
async fn t21_29_review_scene_commit_replay_after_intervening_replacement_keeps_original_binding() {
    use spindle_core::models::{CommitSceneInput, CommitSceneOutput};

    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let marker = "A restricted goal replayed in a scene commit.";
    review_commit_marker(&f, source.clone(), marker).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let replacement = "Inez shutters the oil lamp.";
    review_commit_marker(&f, source.clone(), replacement).await;
    let before =
        serde_json::to_string(&f.svc.prepare_scene(f.prepare_input(8)).await.unwrap()).unwrap();
    assert!(before.contains(replacement));
    assert!(!before.contains(marker));
    let input: CommitSceneInput = serde_json::from_value(serde_json::json!({
        "project_id": f.project.project_id,
        "scene_id": source,
        "expected_scene_version": 2,
        "full_text": "The ferry pulled up to the landing. Inez closed the gate.",
        "summary": "The ferry landed and Inez closed the gate.",
        "content_rating": "General",
        "continuity": {"character_states": [{
            "character_id": f.inez,
            "changes": {"goals": [marker]}
        }]}
    }))
    .unwrap();
    let committed: CommitSceneOutput = f.svc.commit_scene(input).await.unwrap();
    assert_eq!(committed.applied.character_state_ids.len(), 1);
    let actual =
        serde_json::to_string(&f.svc.prepare_scene(f.prepare_input(8)).await.unwrap()).unwrap();
    assert!(actual.contains(replacement));
    assert!(
        !actual.contains(marker),
        "replay rebound an earlier restricted goal after a replacement"
    );
}

#[tokio::test]
async fn t21_29_review_clean_merge_preserves_historical_state_rating() {
    use spindle_core::models::{
        CommitCharacterStateInput, CreateBranchInput, MergeBranchInput, SwitchBranchInput,
    };

    let f = CraftFixture::new().await;
    let branch = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            name: "Branch with a re-rated source".into(),
            description: None,
            branch_type: "what_if".into(),
        })
        .await
        .unwrap();
    let switch = |branch_id| SwitchBranchInput {
        project_id: f.project.project_id.clone(),
        branch_id,
    };
    f.svc
        .switch_branch(switch(branch.branch_id.clone()))
        .await
        .unwrap();
    let source = f.save_scene(2, ContentRating::General).await;
    let public = "Inez checked the cargo manifest.";
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(source.clone()),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: None,
                status: Some(vec![public.into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
    assert_eq!(f.save_scene(2, ContentRating::Explicit).await, source);
    let restricted = "Inez kept the evidence in a private ledger.";
    review_commit_marker(&f, source.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    let mut before = f.prepare_input(8);
    before.character_ids = vec![f.inez.clone()];
    assert!(
        !serde_json::to_string(&f.svc.prepare_scene(before).await.unwrap())
            .unwrap()
            .contains(restricted)
    );
    f.svc
        .switch_branch(switch(f.project.branch_id.clone()))
        .await
        .unwrap();
    let merged = f
        .svc
        .merge_branch(MergeBranchInput {
            project_id: f.project.project_id.clone(),
            source_branch_id: branch.branch_id,
            target_branch_id: Some(f.project.branch_id.clone()),
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(!merged.has_conflicts);
    assert_eq!(merged.applied_character_states, 1);

    let general = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let actual = serde_json::to_string(&general).unwrap();
    assert!(!actual.contains(restricted));
    assert!(
        actual.contains(public),
        "the accepted state lost its earlier public field"
    );
    let mut explicit = f.prepare_input(9);
    explicit.scene_id = Some(f.save_scene(9, ContentRating::Explicit).await);
    explicit.character_ids = vec![f.inez.clone()];
    let actual = serde_json::to_string(&f.svc.prepare_scene(explicit).await.unwrap()).unwrap();
    assert!(
        actual.contains(restricted),
        "the accepted state lost its original Explicit source"
    );
}

#[tokio::test]
async fn scene_craft_child_restore_does_not_revive_inherited_intensity() {
    assert_child_restore_skips_superseded_parent_intensity(false).await;
}

#[tokio::test]
async fn scene_craft_child_restore_does_not_revive_a_replaced_intensity_receipt() {
    assert_child_restore_skips_superseded_parent_intensity(true).await;
}

async fn assert_child_restore_skips_superseded_parent_intensity(replace_annotation: bool) {
    use spindle_core::models::{
        AnnotateSceneBeatsInput, CreateBranchInput, CreateSavePointInput, RestoreSavePointInput,
        SwitchBranchInput,
    };

    let f = CraftFixture::new().await;
    let svc = &f.svc;
    let project = &f.project;
    let scene_id = f.save_scene(3, ContentRating::General).await;
    let original = svc.repository().get_scene(&scene_id).await.unwrap();
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: project.project_id.clone(),
            parent_branch_id: Some(project.branch_id.clone()),
            name: "Child checkpoint".into(),
            branch_type: "alternative".into(),
            description: None,
        })
        .await
        .unwrap();
    let switch = |branch_id: &str| SwitchBranchInput {
        project_id: project.project_id.clone(),
        branch_id: branch_id.to_owned(),
    };
    svc.switch_branch(switch(&child.branch_id)).await.unwrap();
    let annotation = |intensity| AnnotateSceneBeatsInput {
        project_id: project.project_id.clone(),
        scene_id: scene_id.clone(),
        beats: vec![],
        motif_ids: vec![],
        theme_ids: vec![],
        conflict_ids: vec![],
        intensity: Some(intensity),
    };
    let child_annotation = svc
        .annotate_scene_beats_on_branch(annotation(0.67), &child.branch_id)
        .await
        .unwrap();
    let mut input = f.prepare_input(1);
    input.chapter_number = Some(2);
    input.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let before = svc.prepare_scene(input.clone()).await.unwrap();
    assert!(
        before
            .novel
            .realized_intensity_trend
            .as_deref()
            .unwrap()
            .contains("0.67")
    );

    let saved = svc
        .create_save_point(CreateSavePointInput {
            project_id: project.project_id.clone(),
            name: "Before main rewrites".into(),
            description: None,
        })
        .await
        .unwrap();
    svc.switch_branch(switch(&project.branch_id)).await.unwrap();
    assert_eq!(
        svc.save_scene_draft(SaveSceneDraftInput {
            project_id: project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            scene_order: 3,
            full_text: "Tess watched foam fill the basin in the afternoon.".into(),
            summary: "Tess watches the basin.".into(),
            ..Default::default()
        })
        .await
        .unwrap()
        .scene_id,
        scene_id
    );
    assert_eq!(f.save_scene(3, ContentRating::General).await, scene_id);
    let parent_before = svc.repository().get_scene(&scene_id).await.unwrap();
    assert_eq!(original.full_text, parent_before.full_text);
    assert_ne!(original.updated_at, parent_before.updated_at);
    svc.switch_branch(switch(&child.branch_id)).await.unwrap();
    let superseded = svc.prepare_scene(input.clone()).await.unwrap();
    assert!(superseded.novel.realized_intensity_trend.is_none());

    if replace_annotation {
        let replacement = svc
            .annotate_scene_beats_on_branch(annotation(0.42), &child.branch_id)
            .await
            .unwrap();
        assert_ne!(
            child_annotation.scene_annotation_id,
            replacement.scene_annotation_id
        );
        let changed = svc.prepare_scene(input.clone()).await.unwrap();
        assert!(
            changed
                .novel
                .realized_intensity_trend
                .as_deref()
                .unwrap()
                .contains("0.42")
        );
    }

    let restored = svc
        .restore_save_point(RestoreSavePointInput {
            project_id: project.project_id.clone(),
            save_point_id: saved.save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(restored.status, "restored");
    let parent_after = svc.repository().get_scene(&scene_id).await.unwrap();
    assert_eq!(parent_before.updated_at, parent_after.updated_at);
    let replayed = svc
        .repository()
        .get_scene_beat_annotation(&child.branch_id, &scene_id)
        .await
        .unwrap()
        .unwrap();
    assert_eq!(replayed.id, child_annotation.scene_annotation_id);
    assert_eq!(replayed.intensity, Some(0.67));
    let after = svc.prepare_scene(input).await.unwrap();
    assert_eq!(
        after.novel.realized_intensity_trend, None,
        "child restore resurrected {} without rewinding inherited prose",
        child_annotation.scene_annotation_id,
    );
}

#[tokio::test]
async fn scene_craft_intensity_does_not_cross_identical_child_shadow_prose() {
    use spindle_core::models::{AnnotateSceneBeatsInput, CreateBranchInput, SwitchBranchInput};

    let f = CraftFixture::new().await;
    let parent_scene = f.save_scene(3, ContentRating::General).await;
    let child = f
        .svc
        .create_branch(CreateBranchInput {
            project_id: f.project.project_id.clone(),
            parent_branch_id: Some(f.project.branch_id.clone()),
            name: "Identical child draft".into(),
            branch_type: "alternative".into(),
            description: None,
        })
        .await
        .unwrap();
    f.svc
        .switch_branch(SwitchBranchInput {
            project_id: f.project.project_id.clone(),
            branch_id: child.branch_id.clone(),
        })
        .await
        .unwrap();
    f.svc
        .annotate_scene_beats_on_branch(
            AnnotateSceneBeatsInput {
                project_id: f.project.project_id.clone(),
                scene_id: parent_scene.clone(),
                beats: vec![],
                motif_ids: vec![],
                theme_ids: vec![],
                conflict_ids: vec![],
                intensity: Some(0.45),
            },
            &child.branch_id,
        )
        .await
        .unwrap();

    let mut input = f.prepare_input(1);
    input.chapter_number = Some(2);
    input.character_ids = vec![f.inez.clone(), f.rowan.clone()];
    let before = f.svc.prepare_scene(input.clone()).await.unwrap();
    assert!(
        before
            .novel
            .realized_intensity_trend
            .unwrap()
            .contains("0.45")
    );

    let child_scene = f.save_scene(3, ContentRating::General).await;
    assert_ne!(child_scene, parent_scene);
    let scene = f.svc.repository().get_scene(&child_scene).await.unwrap();
    let inherited = f.svc.repository().get_scene(&parent_scene).await.unwrap();
    assert_eq!(scene.full_text, inherited.full_text);
    let after = f.svc.prepare_scene(input).await.unwrap();
    assert!(after.novel.realized_intensity_trend.is_none());
}

#[tokio::test]
async fn chapter_placement_survives_a_narrow_cast_and_a_revised_plan() {
    use spindle_core::models::ScenePreparationApproval;

    let f = CraftFixture::new().await;
    f.save_scene(8, ContentRating::General).await;
    let request = PrepareSceneInput {
        intent: Some(PrepareSceneIntent::Revise),
        ..f.prepare_input(8)
    };
    let before = f.svc.prepare_scene(request.clone()).await.unwrap();
    assert!(
        before
            .drafting_packet_v1
            .unwrap()
            .scene_card
            .chapter
            .is_closer
    );

    let mut target = f.planned_scene(8, "The recorded forgery.", "Expose the courier.");
    target.content_rating = Some(ContentRating::Explicit);
    f.svc
        .plan_chapter(PlanChapterInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(f.inez.clone()),
            synopsis: "The ledger traps the courier.".into(),
            target_theme_ids: Vec::new(),
            target_conflict_ids: Vec::new(),
            target_plot_line_ids: Vec::new(),
            scenes: vec![
                f.planned_scene(3, SUMMARY, PURPOSE),
                target,
                f.planned_scene(13, "Interview the dispatcher.", "Close in silence."),
            ],
        })
        .await
        .unwrap();
    let complete = f.svc.prepare_scene(request.clone()).await.unwrap();
    assert_ne!(
        complete.context_revision_token,
        before.context_revision_token
    );
    assert!(
        !complete
            .drafting_packet_v1
            .unwrap()
            .scene_card
            .chapter
            .is_closer
    );
    assert_eq!(
        complete.scene_purpose.content_rating,
        ContentRating::General
    );
    assert!(complete.scene_purpose.planned_purpose.is_none());

    let narrowed = PrepareSceneInput {
        character_ids: vec![f.rowan],
        ..request
    };
    let prepared = f.svc.prepare_scene(narrowed.clone()).await.unwrap();
    assert_eq!(
        prepared.context_revision_token,
        complete.context_revision_token
    );
    assert_ne!(prepared.preparation_id, complete.preparation_id);
    assert!(prepared.drafting_packet_v1.is_none());
    assert!(
        prepared
            .coverage
            .unavailable_passes
            .iter()
            .any(|pass| pass.pass == "drafting_packet_v1" && pass.reason.contains("assigned POV"))
    );
    let approved = f
        .svc
        .prepare_scene(PrepareSceneInput {
            approved_context: Some(ScenePreparationApproval {
                expected_preparation_id: prepared.preparation_id.clone(),
                expected_context_revision_token: prepared.context_revision_token.clone(),
                max_content_rating: ContentRating::General,
            }),
            ..narrowed
        })
        .await
        .unwrap();
    assert_eq!(approved.preparation_id, prepared.preparation_id);
    assert!(approved.drafting_packet_v1.is_none());
    assert!(approved.scene_purpose.planned_purpose.is_none());
    let placement = |purpose: &spindle_core::models::PrepareScenePurpose| {
        serde_json::to_value(purpose).unwrap()["chapter_placement"].clone()
    };
    assert_eq!(
        placement(&before.scene_purpose),
        serde_json::json!({
            "planned_scene_count": 2, "is_closer": true
        })
    );
    assert_eq!(
        placement(&approved.scene_purpose),
        serde_json::json!({
            "planned_scene_count": 3, "is_closer": false
        })
    );
    assert_eq!(
        placement(&approved.scene_purpose),
        placement(&complete.scene_purpose)
    );
}

#[tokio::test]
async fn chapter_placement_records_an_explicitly_cleared_plan_without_a_packet() {
    let f = CraftFixture::new().await;
    f.save_scene(8, ContentRating::General).await;
    let mut request = f.prepare_input(8);
    request.intent = Some(PrepareSceneIntent::Revise);
    request.character_ids = vec![f.rowan.clone()];
    let before = f.svc.prepare_scene(request.clone()).await.unwrap();
    assert!(before.scene_purpose.chapter_placement.unwrap().is_closer);
    assert!(before.drafting_packet_v1.is_none());

    f.svc
        .plan_chapter(PlanChapterInput {
            project_id: f.project.project_id.clone(),
            book_number: 1,
            chapter_number: 1,
            pov_character_id: Some(f.inez.clone()),
            synopsis: String::new(),
            scenes: vec![],
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
        })
        .await
        .unwrap();

    let fresh = f.svc.prepare_scene(request.clone()).await.unwrap();
    assert_ne!(fresh.context_revision_token, before.context_revision_token);
    assert!(fresh.drafting_packet_v1.is_none());
    let empty = Some(spindle_core::models::PrepareSceneChapterPlacement {
        planned_scene_count: 0,
        is_closer: false,
    });
    assert_eq!(fresh.scene_purpose.chapter_placement, empty);
    request.approved_context = Some(spindle_core::models::ScenePreparationApproval {
        expected_preparation_id: fresh.preparation_id,
        expected_context_revision_token: fresh.context_revision_token,
        max_content_rating: ContentRating::General,
    });
    let approved = f.svc.prepare_scene(request).await.unwrap();
    assert!(approved.drafting_packet_v1.is_none());
    assert_eq!(approved.scene_purpose.chapter_placement, empty);
}

#[tokio::test]
async fn t64_bounded_history_keeps_independently_authored_public_fields() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::Explicit).await;
    for index in 0..35 {
        review_commit_marker(
            &f,
            target.clone(),
            &format!("The smuggler admitted clue {index}."),
        )
        .await;
    }
    let restricted = "Inez owes the harbor master a hidden favor.";
    review_commit_marker(&f, target.clone(), restricted).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);
    let accepted = "Inez writes a shopping list before dawn.";
    t54_merge_state(&f, accepted, ContentRating::General).await;

    let merged = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let merged_state = serde_json::to_string(&merged.scene.characters).unwrap();
    review_commit_marker(&f, target, restricted).await;
    let replay = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let replay_state = serde_json::to_string(&replay.scene.characters).unwrap();
    assert!(!merged_state.contains(restricted) && !replay_state.contains(restricted));
    assert_eq!(
        (
            merged_state.contains(accepted),
            replay_state.contains(accepted)
        ),
        (true, true),
    );
}

#[tokio::test]
async fn t64_distinct_scene_merge_preserves_eligible_inherited_field() {
    use spindle_core::models::CommitCharacterStateInput;

    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let inherited = "Inez plans to return the receipt to its owner.";
    review_commit_marker(&f, target.clone(), inherited).await;
    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&before.scene.characters)
            .unwrap()
            .contains(inherited)
    );

    let child = t54_child_branch(&f, "Public child with a local scene").await;
    t54_switch_branch(&f, &child).await;
    let source = f.save_scene(2, ContentRating::General).await;
    assert_ne!(target, source);
    let authored = "Inez manages the ferry queue.";
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(source),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: None,
                status: Some(vec![authored.into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
    t54_merge_branch(&f, child, 1).await;

    // Guard that the real merge accepted the inherited goal, not just the new status.
    let raw_states = f
        .svc
        .repository()
        .list_character_states_by_project_and_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    let accepted = raw_states
        .iter()
        .find(|state| state.scene_order == 2)
        .unwrap();
    assert!(accepted.goals.iter().any(|goal| goal == inherited));
    assert!(accepted.status.iter().any(|status| status == authored));

    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let state = serde_json::to_string(&after.scene.characters).unwrap();
    assert!(state.contains(authored));
    assert!(state.contains(inherited));
}

#[tokio::test]
async fn t64_same_scene_merge_keeps_earlier_public_authorship() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let child = t54_child_branch(&f, "Early General take").await;
    t54_switch_branch(&f, &child).await;
    let public = "Inez lays a rope across the empty jetty.";
    review_commit_marker(&f, target.clone(), public).await;
    let child_packet = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&child_packet.scene.characters)
            .unwrap()
            .contains(public)
    );

    t54_switch_branch(&f, &f.project.branch_id).await;
    assert_eq!(f.save_scene(2, ContentRating::Explicit).await, target);
    review_commit_marker(&f, target.clone(), public).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);
    let parent_packet = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        !serde_json::to_string(&parent_packet.scene.characters)
            .unwrap()
            .contains(public)
    );

    t54_merge_branch(&f, child, 0).await;
    let merged_packet = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    assert!(
        serde_json::to_string(&merged_packet.scene.characters)
            .unwrap()
            .contains(public)
    );
}

#[tokio::test]
async fn t64_legacy_child_merge_withholds_an_inherited_restricted_field() {
    use spindle_core::models::CommitCharacterStateInput;

    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::Explicit).await;
    let inherited = "Inez knows where the harbor master buried the ledger.";
    review_commit_marker(&f, target.clone(), inherited).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, target);

    let child = t54_child_branch(&f, "Legacy child with a local scene").await;
    t54_switch_branch(&f, &child).await;
    let source = f.save_scene(2, ContentRating::General).await;
    assert_ne!(target, source);
    let authored = "Inez works the ticket window.";
    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: Some(source.clone()),
            anchor: None,
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: None,
                status: Some(vec![authored.into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();

    // Reproduce the metadata shape of a snapshot written before V0077.
    f.svc
        .repository()
        .pool()
        .write(move |conn| {
            assert_eq!(
            conn.execute(
                "UPDATE character_state SET drafting_source = json_object('scene_id', scene_id),
                   authored_fields = NULL WHERE scene_id = ?1",
                [&source],
            )?,
            1
        );
            Ok(())
        })
        .await
        .unwrap();

    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let before_state = serde_json::to_string(&before.scene.characters).unwrap();
    assert!(before_state.contains(authored));
    assert!(!before_state.contains(inherited));

    t54_merge_branch(&f, child, 1).await;
    let after = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let after_state = serde_json::to_string(&after.scene.characters).unwrap();
    assert!(after_state.contains(authored));
    assert!(!after_state.contains(inherited));
}

#[tokio::test]
async fn t64_accepted_inherited_restriction_survives_same_slot_replays() {
    use spindle_core::models::CommitCharacterStateInput;

    let f = CraftFixture::new().await;
    let restricted = "Inez has the sealed confession inside her coat.";
    let donor = f.save_scene(1, ContentRating::Explicit).await;
    review_commit_marker(&f, donor, restricted).await;
    let target = f.save_scene(2, ContentRating::General).await;

    async fn change_status(f: &CraftFixture, scene_id: String, status: &str) {
        f.svc
            .commit_character_state(CommitCharacterStateInput {
                character_id: f.inez.clone(),
                scene_id: Some(scene_id),
                anchor: None,
                changes: CharacterStatePatch {
                    emotional_state: BTreeMap::new(),
                    goals: None,
                    status: Some(vec![status.into()]),
                    notes: None,
                    source_summary: None,
                },
            })
            .await
            .unwrap();
    }
    change_status(&f, target.clone(), "Inez has relief at the pier.").await;
    let child = t54_child_branch(&f, "A local edit with an earlier restricted donor").await;
    t54_switch_branch(&f, &child).await;
    let source = f.save_scene(2, ContentRating::General).await;
    change_status(&f, source, "Inez counts the spare life jackets.").await;
    t54_merge_branch(&f, child, 1).await;

    let before = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let before = serde_json::to_string(&before.scene.characters).unwrap();
    assert!(before.contains("Inez counts the spare life jackets."));
    assert!(!before.contains(restricted));

    review_commit_marker(&f, target.clone(), restricted).await;
    let live_replay = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let live_replay = serde_json::to_string(&live_replay.scene.characters).unwrap();
    let replacement = "Inez inspects the rope ladder after lunch.";
    t54_merge_state(&f, replacement, ContentRating::General).await;
    review_commit_marker(&f, target, restricted).await;
    let archived_replay = f.svc.prepare_scene(f.prepare_input(8)).await.unwrap();
    let archived_replay = serde_json::to_string(&archived_replay.scene.characters).unwrap();
    assert_eq!(
        (
            live_replay.contains(restricted),
            archived_replay.contains(restricted)
        ),
        (false, false),
    );
    assert!(archived_replay.contains(replacement));
}

async fn t73_patch_state(
    f: &CraftFixture,
    scene_id: Option<&str>,
    goals: Option<&str>,
    status: Option<&str>,
) {
    use spindle_core::models::{CharacterStateAnchor, CommitCharacterStateInput};

    f.svc
        .commit_character_state(CommitCharacterStateInput {
            character_id: f.inez.clone(),
            scene_id: scene_id.map(str::to_owned),
            anchor: scene_id
                .is_none()
                .then_some(CharacterStateAnchor::StoryStart),
            changes: CharacterStatePatch {
                emotional_state: BTreeMap::new(),
                goals: goals.map(|goal| vec![goal.into()]),
                status: status.map(|status| vec![status.into()]),
                notes: None,
                source_summary: None,
            },
        })
        .await
        .unwrap();
}

async fn t73_prepared_state(
    f: &CraftFixture,
    order: i32,
) -> spindle_core::models::CharacterStateSummary {
    let mut input = f.prepare_input(order);
    input.character_ids = vec![f.inez.clone()];
    f.svc
        .prepare_scene(input)
        .await
        .unwrap()
        .scene
        .characters
        .into_iter()
        .find(|character| character.character_id == f.inez)
        .unwrap()
}

#[tokio::test]
async fn t73_story_start_merge_preserves_the_authors_inherited_goal() {
    let f = CraftFixture::new().await;
    let goal = "Inez intends to identify the ferry's new owner.";
    let status = "Inez has the pier assignment.";
    t73_patch_state(&f, None, Some(goal), None).await;
    let child = t54_child_branch(&f, "Story start status amendment").await;
    t54_switch_branch(&f, &child).await;
    t73_patch_state(&f, None, None, Some(status)).await;
    let before = t73_prepared_state(&f, 8).await;
    assert_eq!(before.goals, [goal]);
    assert_eq!(before.status, [status]);

    t54_merge_branch(&f, child, 0).await;
    let raw = f
        .svc
        .repository()
        .list_character_states_by_project_and_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    let accepted = raw.iter().find(|state| state.scene_order == 0).unwrap();
    assert_eq!(accepted.goals, [goal]);
    assert_eq!(accepted.status, [status]);

    let after = t73_prepared_state(&f, 8).await;
    assert_eq!(after.status, [status]);
    assert_eq!(after.goals, [goal]);
}

#[tokio::test]
async fn t73_story_start_restore_and_remerge_preserve_legacy_goal() {
    use spindle_core::models::{CreateSavePointInput, RestoreSavePointInput};

    let f = CraftFixture::new().await;
    let checkpoint = |name: &str| CreateSavePointInput {
        project_id: f.project.project_id.clone(),
        name: name.into(),
        description: None,
    };
    let original = f
        .svc
        .create_save_point(checkpoint("Initial state"))
        .await
        .unwrap();
    // The character's initial state has no authored-fields mask.
    let child = t54_child_branch(&f, "Initial status").await;
    t54_switch_branch(&f, &child).await;
    t73_patch_state(&f, None, None, Some("Inez opens the ferry terminal.")).await;
    t54_merge_branch(&f, child, 0).await;
    let accepted = f
        .svc
        .create_save_point(checkpoint("Accepted state"))
        .await
        .unwrap();

    for save_point_id in [original.save_point_id, accepted.save_point_id] {
        f.svc
            .restore_save_point(RestoreSavePointInput {
                project_id: f.project.project_id.clone(),
                save_point_id,
            })
            .await
            .unwrap();
    }
    let restored = t73_prepared_state(&f, 8).await;

    let replay = t54_child_branch(&f, "Replace restored status").await;
    t54_switch_branch(&f, &replay).await;
    let status = "Inez locks the terminal gate.";
    t73_patch_state(&f, None, None, Some(status)).await;
    t54_merge_branch(&f, replay, 0).await;
    let remerged = t73_prepared_state(&f, 8).await;

    assert_eq!(restored.status, ["Inez opens the ferry terminal."]);
    assert_eq!(remerged.status, [status]);
    let goal = "find the original log";
    assert_eq!(
        (restored.goals, remerged.goals),
        (vec![goal.to_owned()], vec![goal.to_owned()])
    );
}

#[tokio::test]
async fn t73_story_start_merge_withholds_unverified_scene_less_sources() {
    for unverified_child in [false, true] {
        let f = CraftFixture::new().await;
        let goal = "Inez can recite the sealed coordinates.";
        t73_patch_state(&f, None, Some(goal), None).await;
        let child = t54_child_branch(&f, "Status beside an unverified source").await;
        t54_switch_branch(&f, &child).await;
        let status = "Inez checks the time of the next ferry.";
        t73_patch_state(&f, None, None, Some(status)).await;

        // An old source link may survive after its scene no longer exists.
        // The position alone cannot establish a scene-less row's provenance.
        let branch_id = if unverified_child {
            child.clone()
        } else {
            f.project.branch_id.clone()
        };
        let character_id = f.inez.clone();
        let source_id = if unverified_child {
            ""
        } else {
            "scene:missing"
        };
        f.svc
            .repository()
            .pool()
            .write(move |conn| {
                assert_eq!(
                    conn.execute(
                        "UPDATE character_state
                         SET drafting_source = json_object('scene_id', ?3)
                         WHERE id = (SELECT id FROM character_state
                         WHERE branch_id = ?1 AND character_id = ?2 ORDER BY rowid DESC LIMIT 1)",
                        [branch_id.as_str(), character_id.as_str(), source_id],
                    )?,
                    1
                );
                Ok(())
            })
            .await
            .unwrap();

        t54_merge_branch(&f, child, 0).await;
        let after = t73_prepared_state(&f, 8).await;
        assert!(after.goals.is_empty(), "{:?}", after.goals);
        if unverified_child {
            assert!(after.status.is_empty(), "{:?}", after.status);
        } else {
            assert_eq!(after.status, [status]);
        }
    }
}

#[tokio::test]
async fn t73_story_start_merge_keeps_scene_donors_separate_from_authored_fields() {
    let f = CraftFixture::new().await;
    let early = f.save_scene(1, ContentRating::Explicit).await;
    let later = f.save_scene(3, ContentRating::Explicit).await;
    let early_goal = "Inez means to burn the confiscated statement.";
    let later_goal = "Inez plans to retrieve the blackmail letter.";
    t73_patch_state(&f, Some(&early), Some(early_goal), None).await;
    t73_patch_state(&f, Some(&later), Some(later_goal), None).await;

    let goal = "Inez tries to identify the ferry's new owner.";
    t73_patch_state(&f, None, Some(goal), None).await;
    let child = t54_child_branch(&f, "Opening and handover status").await;
    t54_switch_branch(&f, &child).await;
    let opening = "Inez has the early shift.";
    t73_patch_state(&f, None, None, Some(opening)).await;
    let source = f.save_scene(2, ContentRating::General).await;
    let handover = "Inez has signed for the keys.";
    t73_patch_state(&f, Some(&source), None, Some(handover)).await;

    t54_switch_branch(&f, &f.project.branch_id).await;
    let merged = f
        .svc
        .merge_branch(spindle_core::models::MergeBranchInput {
            project_id: f.project.project_id.clone(),
            source_branch_id: child,
            target_branch_id: Some(f.project.branch_id.clone()),
            merge_type: "fast_forward".into(),
        })
        .await
        .unwrap();
    assert!(!merged.has_conflicts);
    assert_eq!(
        (merged.applied_scenes, merged.applied_character_states),
        (1, 2)
    );
    let raw = f
        .svc
        .repository()
        .list_character_states_by_project_and_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    let accepted = raw.iter().find(|state| state.scene_order == 2).unwrap();
    assert_eq!(accepted.goals, [later_goal]);

    let first = t73_prepared_state(&f, 1).await;
    assert_eq!(first.status, [opening]);
    assert_eq!(first.goals, [goal]);
    let late = t73_prepared_state(&f, 8).await;
    assert_eq!(late.status, [handover]);
    assert_eq!(late.goals, [goal]);
}

const T78_EARLIER_GOAL: &str = "Inez checks the one empty stall.";
const T78_LATEST_GOAL: &str = "Inez checks the two empty stalls.";
const T78_EARLIER_ID: &str = "character_state:01M9R0GT7PZZZZZZZZZZZZZZZZ";

async fn t78_checkpoint(f: &CraftFixture, name: &str) -> String {
    f.svc
        .create_save_point(spindle_core::models::CreateSavePointInput {
            project_id: f.project.project_id.clone(),
            name: name.into(),
            description: None,
        })
        .await
        .unwrap()
        .save_point_id
}

async fn t78_restore(f: &CraftFixture, save_point_id: String) {
    let output = f
        .svc
        .restore_save_point(spindle_core::models::RestoreSavePointInput {
            project_id: f.project.project_id.clone(),
            save_point_id,
        })
        .await
        .unwrap();
    assert_eq!(output.status, "restored");
}

async fn t78_state_history_with_inverted_ids(f: &CraftFixture, branch: &str, same_time: bool) {
    let states = f
        .svc
        .repository()
        .list_character_state_history_for_branch(&f.project.project_id, branch)
        .await
        .unwrap();
    let mut copies: Vec<_> = states
        .iter()
        .filter(|state| state.branch_id == branch && state.scene_order == 2)
        .collect();
    assert_eq!(copies.len(), 2);
    copies.sort_by_key(|state| state.rowid);
    assert_eq!(copies[0].goals, [T78_EARLIER_GOAL]);
    assert_eq!(copies[1].goals, [T78_LATEST_GOAL]);
    if same_time {
        assert_eq!(copies[0].created_at, copies[1].created_at);
    } else {
        assert!(copies[0].created_at < copies[1].created_at);
    }

    invert_state_ids(f, copies[0], copies[1]).await;
}

async fn invert_state_ids(
    f: &CraftFixture,
    first: &crate::sqlite::records::CharacterState,
    last: &crate::sqlite::records::CharacterState,
) {
    // Same-millisecond ULIDs allow either key order. Force the inverted
    // ordering to keep the round-trip probe deterministic.
    let latest_id = last.id.clone();
    let earlier_id = first.id.clone();
    f.svc
        .repository()
        .pool()
        .write(move |conn| {
            assert_eq!(
                conn.execute(
                    "UPDATE character_state SET id = ?1 WHERE id = ?2",
                    ["character_state:01M9R0GT7P0000000000000000", &latest_id],
                )?,
                1
            );
            assert_eq!(
                conn.execute(
                    "UPDATE character_state SET id = ?1 WHERE id = ?2",
                    [T78_EARLIER_ID, &earlier_id],
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
}

async fn t78_accept_two_states(f: &CraftFixture, status: &str) {
    let child = t54_child_branch(f, "Two author updates").await;
    t54_switch_branch(f, &child).await;
    let source = f.save_scene(2, ContentRating::General).await;
    t73_patch_state(f, Some(&source), Some(T78_EARLIER_GOAL), Some(status)).await;
    t73_patch_state(f, Some(&source), Some(T78_LATEST_GOAL), None).await;
    t54_merge_branch(f, child, 1).await;
    t78_state_history_with_inverted_ids(f, &f.project.branch_id, true).await;
}

#[tokio::test]
async fn t78_restore_preserves_same_merge_live_precedence() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    review_commit_marker(&f, target, "The original assignment.").await;
    let initial = t78_checkpoint(&f, "Before").await;

    let status = "Inez carries the stall ledger.";
    t78_accept_two_states(&f, status).await;
    let before = t73_prepared_state(&f, 8).await;
    assert_eq!(before.goals, [T78_LATEST_GOAL]);
    assert_eq!(before.status, [status]);
    let accepted = t78_checkpoint(&f, "Accepted").await;
    t78_restore(&f, initial).await;
    let rewound = t73_prepared_state(&f, 8).await;
    assert_eq!(rewound.goals, ["The original assignment."]);
    t78_restore(&f, accepted).await;
    let after = t73_prepared_state(&f, 8).await;
    assert_eq!(after.goals, [T78_LATEST_GOAL]);
    assert_eq!(after.status, [status]);
}

#[tokio::test]
async fn t78_restore_orders_inserted_history_before_the_retained_latest_state() {
    let f = CraftFixture::new().await;
    let target = f.save_scene(2, ContentRating::General).await;
    let status = "Inez has already counted the market stalls.";
    t78_accept_two_states(&f, status).await;
    let accepted = t78_checkpoint(&f, "Keep both observations").await;

    f.svc
        .repository()
        .pool()
        .write(|conn| {
            assert_eq!(
                conn.execute(
                    "DELETE FROM character_state WHERE id = ?1",
                    [T78_EARLIER_ID]
                )?,
                1
            );
            Ok(())
        })
        .await
        .unwrap();
    let retained = t73_prepared_state(&f, 8).await;
    assert_eq!(retained.goals, [T78_LATEST_GOAL]);
    t78_restore(&f, accepted.clone()).await;
    t78_restore(&f, accepted).await;

    let restored = t73_prepared_state(&f, 8).await;
    assert_eq!(restored.goals, [T78_LATEST_GOAL]);
    assert_eq!(restored.status, [status]);
    let history = f
        .svc
        .repository()
        .list_character_state_history_for_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    assert!(history.iter().any(|state| {
        state.id == T78_EARLIER_ID && state.goals == [T78_EARLIER_GOAL] && state.status == [status]
    }));

    let child = t54_child_branch(&f, "Status update after restore").await;
    t54_switch_branch(&f, &child).await;
    let next_status = "Inez posts the new stall assignments.";
    t73_patch_state(&f, Some(&target), None, Some(next_status)).await;
    t54_merge_branch(&f, child, 0).await;
    let remerged = t73_prepared_state(&f, 8).await;
    assert_eq!(remerged.goals, [T78_LATEST_GOAL]);
    assert_eq!(remerged.status, [next_status]);
}

#[tokio::test]
async fn t78_merge_keeps_the_newer_timestamp_after_restoring_a_source_branch() {
    let f = CraftFixture::new().await;
    f.save_scene(2, ContentRating::General).await;
    let child = t54_child_branch(&f, "Restore this source before merge").await;
    t54_switch_branch(&f, &child).await;
    let scene = f.save_scene(2, ContentRating::General).await;
    let initial = t78_checkpoint(&f, "Before the state edits").await;

    t73_patch_state(&f, Some(&scene), Some(T78_EARLIER_GOAL), None).await;
    t73_patch_state(&f, Some(&scene), Some(T78_LATEST_GOAL), None).await;
    t78_state_history_with_inverted_ids(&f, &child, false).await;
    let accepted = t78_checkpoint(&f, "Two edits at different times").await;
    t78_restore(&f, initial).await;
    t78_restore(&f, accepted).await;
    assert_eq!(t73_prepared_state(&f, 8).await.goals, [T78_LATEST_GOAL]);

    t54_merge_branch(&f, child, 1).await;
    assert_eq!(t73_prepared_state(&f, 8).await.goals, [T78_LATEST_GOAL]);
}

#[tokio::test]
async fn t78_restore_accepts_old_checkpoints_and_rejects_incomplete_recorded_order() {
    use crate::sqlite::repository::{BranchRestoreSnapshot, SnapshotVersion};

    let f = CraftFixture::new().await;
    f.save_scene(2, ContentRating::General).await;
    t78_accept_two_states(&f, "Inez carries the ledger.").await;
    let id = t78_checkpoint(&f, "Record receipt").await;
    let repo = f.svc.repository();
    let record = repo.get_save_point(&id).await.unwrap();
    let payload: serde_json::Value = serde_json::from_slice(
        &std::fs::read(repo.data_dir().join(record.snapshot_file_path.unwrap())).unwrap(),
    )
    .unwrap();
    let snapshot = BranchRestoreSnapshot {
        version: SnapshotVersion::Current,
        rows_by_table: serde_json::from_value(payload["tables"].clone()).unwrap(),
    };
    let mut older = snapshot.clone();
    let mut markers = 0;
    for row in older.rows_by_table.get_mut("character_state").unwrap() {
        if row.remove("$state_restore_order").is_some() {
            markers += 1;
        }
    }
    assert_eq!(markers, 2);
    repo.restore_branch_snapshot(&f.project.project_id, &f.project.branch_id, &older)
        .await
        .unwrap();
    assert_eq!(t73_prepared_state(&f, 8).await.goals, [T78_LATEST_GOAL]);

    for invalid_rank in [None, Some(2.into())] {
        let mut malformed = snapshot.clone();
        let earlier = malformed
            .rows_by_table
            .get_mut("character_state")
            .unwrap()
            .iter_mut()
            .find(|row| row.get("id").and_then(serde_json::Value::as_str) == Some(T78_EARLIER_ID))
            .unwrap();
        match invalid_rank {
            None => earlier.remove("$state_restore_order"),
            Some(rank) => earlier.insert("$state_restore_order".into(), rank),
        };
        assert!(
            repo.restore_branch_snapshot(&f.project.project_id, &f.project.branch_id, &malformed)
                .await
                .is_err()
        );
        assert_eq!(t73_prepared_state(&f, 8).await.goals, [T78_LATEST_GOAL]);
    }
}

async fn restore_two_goal_updates(f: &CraftFixture, initial: String) {
    let mut states = f
        .svc
        .repository()
        .list_character_state_history_for_branch(&f.project.project_id, &f.project.branch_id)
        .await
        .unwrap();
    states.retain(|row| row.character_id == f.inez && row.scene_order >= 2);
    states.sort_by_key(|row| row.rowid);
    assert_eq!(states.len(), 2);
    assert!(states[0].created_at < states[1].created_at);
    invert_state_ids(f, &states[0], &states[1]).await;
    let accepted = t78_checkpoint(f, "After both changes").await;
    t78_restore(f, initial).await;
    t78_restore(f, accepted).await;
}

#[tokio::test]
async fn restore_different_write_times_keeps_an_earlier_replay_restriction() {
    let f = CraftFixture::new().await;
    let source = f.save_scene(2, ContentRating::Explicit).await;
    let initial = t78_checkpoint(&f, "Before the updates").await;
    let goal = "Inez has a confidential dispatch for the ferry.";
    let status = "Inez checks the lights.";
    t73_patch_state(&f, Some(&source), Some(goal), None).await;
    assert_eq!(f.save_scene(2, ContentRating::General).await, source);
    t73_patch_state(&f, Some(&source), Some(goal), Some(status)).await;
    let before = t73_prepared_state(&f, 8).await;
    assert!(!before.goals.contains(&goal.to_owned()));
    assert_eq!(before.status, [status]);
    restore_two_goal_updates(&f, initial).await;
    let after = t73_prepared_state(&f, 8).await;
    assert_eq!(after.status, [status]);
    assert_eq!(
        after.goals, before.goals,
        "a replay lost its original rating on restore"
    );
}

#[tokio::test]
async fn restore_different_write_times_preserves_later_scene_inheritance() {
    let f = CraftFixture::new().await;
    let first = f.save_scene(2, ContentRating::General).await;
    let next = f.save_scene(3, ContentRating::General).await;
    let initial = t78_checkpoint(&f, "Before the updates").await;
    let goal = "Bring the last passenger home.";
    let status = "Inez checks the lights.";
    t73_patch_state(&f, Some(&next), Some(goal), None).await;
    t73_patch_state(&f, Some(&first), None, Some(status)).await;
    let before = t73_prepared_state(&f, 3).await;
    assert!(!before.goals.contains(&goal.to_owned()));
    assert_eq!(before.status, [status]);
    assert_eq!(t73_prepared_state(&f, 8).await.goals, [goal]);
    restore_two_goal_updates(&f, initial).await;
    let after = t73_prepared_state(&f, 3).await;
    assert_eq!(after.status, [status]);
    assert_eq!(after.goals, before.goals);
    assert_eq!(t73_prepared_state(&f, 8).await.goals, [goal]);
}

#[tokio::test]
async fn restore_different_write_times_preserves_a_childs_inherited_goal() {
    let f = CraftFixture::new().await;
    let initial = t78_checkpoint(&f, "Before the new goal").await;
    let goal = "Meet the passenger who left the letter.";
    let status = "Inez takes her place in the line.";
    t73_patch_state(&f, None, Some(goal), None).await;
    let updated = t78_checkpoint(&f, "Goal before the fork").await;
    let child = t54_child_branch(&f, "A different place in line").await;
    t54_switch_branch(&f, &child).await;
    t73_patch_state(&f, None, None, Some(status)).await;
    let before = t73_prepared_state(&f, 8).await;
    assert_eq!(before.goals, [goal]);
    assert_eq!(before.status, [status]);
    t54_switch_branch(&f, &f.project.branch_id).await;
    t78_restore(&f, initial).await;
    t78_restore(&f, updated).await;
    t54_switch_branch(&f, &child).await;
    let after = t73_prepared_state(&f, 8).await;
    assert_eq!(after.status, [status]);
    assert_eq!(
        after.goals, before.goals,
        "a restored inherited goal is still older than this branch's change"
    );
}
