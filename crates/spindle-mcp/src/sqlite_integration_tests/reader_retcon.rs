//! Rewind one episode without rewriting the reader's parent branch.
use super::*;
use spindle_core::models::{
    CommitSceneChangesInput, ContextFormat, CreateChapterInput, ExportEpubInput,
    GetChapterBriefingInput, ListCanonDeltasInput, MineSceneCanonInput, PrepareSceneInput,
    SaveVoiceAnchorInput, VoiceAnchorKind,
};
use spindle_core::serial::ReadEpisodeInput;

const FIRST: &str = "Mara took the southern path. The lantern was out. She counted the brass keys twice and kept walking toward the river gate.";
const REVISED: &str = "Mara took the northern path. The lantern burned blue. She gave one brass key to the watchman and kept walking.";
const SECOND: &str = "The watchman locked the river gate. At the next bell, a small boat drifted under the bridge without a pilot.";
const THIRD: &str = "Mara found a gray stone next to the bridge. MOCK_CANON_MINE was written across its face in blue chalk.";
const OLD_VOICE: &str = "The river was a black thread under the bridge.";
const NEW_VOICE: &str = "Black water.\nUnder the boards a single oar tapped time.";
const QUESTION: &str = "Why was the southern lantern dark?";
const CURRENT: &str = "Who lit the northern lantern?";

struct Serial {
    project: String,
    main: String,
    character: String,
    location: String,
    third: String,
    origin: String,
}

impl Serial {
    fn draft(&self, chapter_number: i32, prose: &str) -> SaveSceneDraftInput {
        SaveSceneDraftInput {
            project_id: self.project.clone(),
            book_number: 1,
            chapter_number,
            scene_order: 1,
            full_text: prose.into(),
            summary: prose.into(),
            content_rating: ContentRating::General,
            ..Default::default()
        }
    }

    fn episode(&self, chapter_number: i32) -> ReadEpisodeInput {
        ReadEpisodeInput {
            project_id: self.project.clone(),
            branch_id: None,
            book_number: 1,
            chapter_number,
            force: false,
        }
    }

    fn prepare(&self, branch: &str, budget: usize) -> PrepareSceneInput {
        PrepareSceneInput {
            project_id: self.project.clone(),
            branch_id: Some(branch.into()),
            book_number: Some(1),
            chapter_number: Some(3),
            scene_order: Some(1),
            character_ids: vec![self.character.clone()],
            location_id: Some(self.location.clone()),
            budget_tokens: Some(budget),
            ..Default::default()
        }
    }

    fn fact(
        &self,
        scene: &str,
        key: &str,
        value: &str,
        scope: CanonicalFactScope,
    ) -> CommitSceneChangesInput {
        serde_json::from_value(serde_json::json!({
            "project_id": self.project, "scene_id": scene,
            "canonical_facts": [{"key": key, "value": value, "scope": scope}],
            "character_states": [], "relationship_updates": [],
        }))
        .unwrap()
    }

    async fn facts(&self, svc: &SqliteSpindleService, chapter_number: i32, expected: &str) {
        let briefing = svc
            .get_chapter_briefing(GetChapterBriefingInput {
                project_id: self.project.clone(),
                book_number: 1,
                chapter_number,
                scene_order: Some(2),
                character_ids: vec![],
                location_id: None,
                format: Some(ContextFormat::Json),
                budget_tokens: Some(8000),
                recent_chapter_limit: None,
                token_budget: None,
            })
            .await
            .unwrap();
        for (predicate, value) in [("remaining_keys", expected), ("gate_motto", "Stand watch.")] {
            let values: Vec<_> = briefing
                .canonical_facts
                .iter()
                .filter(|f| f.predicate == predicate)
                .filter_map(|f| f.value_text.as_deref())
                .collect();
            assert_eq!(values, [value], "{predicate} in chapter {chapter_number}");
        }
    }

    fn mine(&self) -> MineSceneCanonInput {
        MineSceneCanonInput {
            project_id: self.project.clone(),
            scene_id: self.third.clone(),
        }
    }

    async fn check_queue(&self, svc: &SqliteSpindleService, expected: &str) {
        let queue = svc
            .list_canon_deltas(ListCanonDeltasInput {
                project_id: self.project.clone(),
                status: Some("staged".into()),
                scene_id: Some(self.third.clone()),
                chapter_range: None,
            })
            .await
            .unwrap()
            .deltas;
        assert_eq!(queue.len(), 1);
        assert_eq!(queue[0].id, expected);
    }

    async fn reader(
        &self,
        svc: &SqliteSpindleService,
        chapter: i32,
        question: &'static str,
    ) -> String {
        // Only the answer is synthetic. The service records the real source
        // history, branch, model and rating, and checks them again on reuse.
        let read = svc.read_episode(self.episode(chapter)).await.unwrap();
        assert!(!read.memory.cached);
        let id = read.memory.stored_memory_id.unwrap();
        svc.repository().pool().write(move |conn| {
            let rows = conn.execute(
                "UPDATE reader_memory SET payload=json_set(payload,'$.open_questions',json_array(?1)) WHERE id=?2",
                [question, id.as_str()],
            )?;
            assert_eq!(rows, 1);
            Ok(())
        }).await.unwrap();
        let again = svc.read_episode(self.episode(chapter)).await.unwrap();
        assert!(again.memory.cached);
        assert_eq!(again.memory.source_hash, read.memory.source_hash);
        again.memory.source_hash
    }

    async fn check_packet(
        &self,
        svc: &SqliteSpindleService,
        branch: &str,
        question: Option<&str>,
        voice: &str,
    ) {
        let out = Box::pin(svc.prepare_scene(self.prepare(branch, 16_000)))
            .await
            .unwrap();
        assert_eq!(out.branch_id, branch);
        assert_eq!(out.voice_samples.len(), 1);
        assert_eq!(out.voice_samples[0].excerpt, voice);
        assert!(out.coverage.estimated_tokens <= 16_000);
        let packet = out.drafting_packet_v1.unwrap();
        assert_eq!(packet.voice.exemplars.len(), 1);
        assert_eq!(packet.voice.exemplars[0].item.text, voice);
        assert_eq!(packet.voice.exemplars[0].item.source.branch_id, branch);
        let limit = out.coverage.estimated_tokens - 1;
        let tight = Box::pin(svc.prepare_scene(self.prepare(branch, limit)))
            .await
            .unwrap();
        assert_eq!(tight.coverage.voice_samples_omitted, Some(1));
        assert!(tight.voice_samples.is_empty());
        assert!(tight.coverage.estimated_tokens <= limit);
        let trimmed = tight
            .drafting_packet_v1
            .expect("narrative context still fits");
        assert!(trimmed.voice.exemplars.is_empty());
        assert_eq!(
            trimmed.continuity.open_threads,
            packet.continuity.open_threads
        );
        for candidate in [QUESTION, CURRENT] {
            assert_eq!(
                packet
                    .continuity
                    .open_threads
                    .iter()
                    .filter(|t| t.text.contains(candidate))
                    .count(),
                usize::from(Some(candidate) == question),
                "reader thread {candidate:?} on {branch}"
            );
        }
    }

    async fn export_first(&self, svc: &SqliteSpindleService, expected: &str) {
        let epub = svc
            .export_epub(ExportEpubInput {
                project_id: self.project.clone(),
                author: None,
                book_number: Some(1),
                start_chapter_number: Some(1),
                end_chapter_number: Some(1),
            })
            .await
            .unwrap();
        let mut zip = zip::ZipArchive::new(std::fs::File::open(epub.file_path).unwrap()).unwrap();
        let mut read = |path: &str| {
            use std::io::Read;
            let mut data = String::new();
            zip.by_name(path)
                .unwrap()
                .read_to_string(&mut data)
                .unwrap();
            data
        };
        let opf = read("OEBPS/content.opf");
        let package = roxmltree::Document::parse(&opf).unwrap();
        let spine: Vec<_> = package
            .descendants()
            .filter(|n| n.has_tag_name("itemref"))
            .filter_map(|n| n.attribute("idref"))
            .collect();
        assert_eq!(spine, ["title", "toc", "ch_1_1"]);
        let href = package
            .descendants()
            .find(|n| n.has_tag_name("item") && n.attribute("id") == Some("ch_1_1"))
            .unwrap()
            .attribute("href")
            .unwrap();
        let xhtml = read(&format!("OEBPS/{href}"));
        let chapter = roxmltree::Document::parse_with_options(
            &xhtml,
            roxmltree::ParsingOptions {
                allow_dtd: true,
                ..Default::default()
            },
        )
        .unwrap();
        let paragraphs: Vec<_> = chapter
            .descendants()
            .filter(|n| n.has_tag_name("p"))
            .map(|n| n.text().unwrap())
            .collect();
        assert_eq!(paragraphs, [expected]);
    }
}

async fn setup(svc: &SqliteSpindleService) -> Serial {
    let created = svc
        .create_project(CreateProjectInput {
            name: "Keys to the river".into(),
            project_type: "webserial".into(),
            genre: "fantasy".into(),
            reader_contract: ReaderContract {
                promise: "The watch keeps its word.".into(),
                style_notes: vec!["fast-paced page-turner with cliffhanger endings".into()],
                boundaries: vec![],
            },
        })
        .await
        .unwrap();
    let project = created.project_id;
    let main = created.branch_id;
    let character = svc
        .create_character(CreateCharacterInput {
            project_id: project.clone(),
            name: "Mara".into(),
            summary: "The gatekeeper.".into(),
            role: "protagonist".into(),
            realm: None,
            aliases: vec![],
            voice_profile: Default::default(),
            emotional_profile: Default::default(),
            initial_state: None,
        })
        .await
        .unwrap()
        .character_id;
    let location = svc
        .create_location(CreateLocationInput {
            project_id: project.clone(),
            name: "River Gate".into(),
            kind: "gate".into(),
            realm: None,
            summary: "The river entrance.".into(),
            initial_state: Default::default(),
        })
        .await
        .unwrap()
        .location_id;
    let origin = svc
        .save_voice_anchor(SaveVoiceAnchorInput {
            project_id: project.clone(),
            branch_id: Some(main.clone()),
            kind: Some(VoiceAnchorKind::NarratorVoice),
            excerpt: Some(OLD_VOICE.into()),
            pinned: Some(true),
            ..Default::default()
        })
        .await
        .unwrap()
        .anchor
        .id;
    for chapter_number in 1..=3 {
        if chapter_number > 1 {
            svc.create_chapter(CreateChapterInput {
                project_id: project.clone(),
                book_number: Some(1),
                book_id: None,
                chapter_number: Some(chapter_number),
                title: None,
            })
            .await
            .unwrap();
        }
        svc.plan_chapter(PlanChapterInput {
            project_id: project.clone(),
            book_number: 1,
            chapter_number,
            pov_character_id: Some(character.clone()),
            synopsis: "Guard the gate".into(),
            target_theme_ids: vec![],
            target_conflict_ids: vec![],
            target_plot_line_ids: vec![],
            scenes: vec![PlanChapterSceneInput {
                scene_order: 1,
                purpose: "Find the keys".into(),
                summary: "Check the lock".into(),
                beat_structure: vec!["Check the chart".into()],
                character_ids: vec![character.clone()],
                location_id: Some(location.clone()),
                content_rating: Some(ContentRating::General),
                ..Default::default()
            }],
        })
        .await
        .unwrap();
    }
    let mut serial = Serial {
        project,
        main,
        character,
        location,
        origin,
        third: String::new(),
    };
    let first = svc
        .save_scene_draft(serial.draft(1, FIRST))
        .await
        .unwrap()
        .scene_id;
    let second = svc
        .save_scene_draft(serial.draft(2, SECOND))
        .await
        .unwrap()
        .scene_id;
    serial.third = svc
        .save_scene_draft(serial.draft(3, THIRD))
        .await
        .unwrap()
        .scene_id;
    for (scene, predicate, value, scope) in [
        (
            &first,
            "gate_motto",
            "Stand watch.",
            CanonicalFactScope::Invariant,
        ),
        (&second, "remaining_keys", "1", CanonicalFactScope::Evolving),
        (&first, "remaining_keys", "2", CanonicalFactScope::Evolving),
    ] {
        svc.commit_scene_changes(serial.fact(scene, predicate, value, scope))
            .await
            .unwrap();
    }
    serial
}

async fn child_reader(svc: &SqliteSpindleService, book: &Serial) -> (String, String) {
    let child = svc
        .create_branch(CreateBranchInput {
            project_id: book.project.clone(),
            name: "North".into(),
            parent_branch_id: Some(book.main.clone()),
            branch_type: "draft".into(),
            description: None,
        })
        .await
        .unwrap()
        .branch_id;
    svc.switch_branch(SwitchBranchInput {
        project_id: book.project.clone(),
        branch_id: child.clone(),
    })
    .await
    .unwrap();
    svc.save_voice_anchor(SaveVoiceAnchorInput {
        project_id: book.project.clone(),
        branch_id: Some(child.clone()),
        anchor_id: Some(book.origin.clone()),
        excerpt: Some(NEW_VOICE.into()),
        ..Default::default()
    })
    .await
    .unwrap();
    // Read both on this branch before the first episode is rewritten.
    let first = svc
        .save_scene_draft(book.draft(1, FIRST))
        .await
        .unwrap()
        .scene_id;
    let second = svc
        .save_scene_draft(book.draft(2, SECOND))
        .await
        .unwrap()
        .scene_id;
    svc.commit_scene_changes(book.fact(
        &second,
        "remaining_keys",
        "0",
        CanonicalFactScope::Evolving,
    ))
    .await
    .unwrap();
    let conflict = svc
        .commit_scene_changes(book.fact(
            &first,
            "gate_motto",
            "Leave the gate.",
            CanonicalFactScope::Invariant,
        ))
        .await
        .unwrap_err();
    assert!(conflict.to_string().contains("gate_motto"), "{conflict}");
    book.reader(svc, 1, "Whose keys are these?").await;
    let hash = book.reader(svc, 2, QUESTION).await;
    book.check_packet(svc, &child, Some(QUESTION), NEW_VOICE)
        .await;
    book.facts(svc, 1, "2").await;
    book.facts(svc, 2, "0").await;
    (child, hash)
}

#[tokio::test]
async fn reader_after_retcon_and_branch_remine() {
    use spindle_adapters::ai::reader_test_support::ReaderHttpFixture;

    let (tmp, svc) = fresh_service().await;
    drop(svc);
    let reader = ReaderHttpFixture::start().await;
    let config = reader.write_config(tmp.path(), "reader_sim", "fixture-reader", &["general"]);
    let reopen = || async {
        let svc = reopen_service(&tmp).await;
        svc.repository()
            .model_router()
            .configure(config.to_str())
            .unwrap();
        svc
    };
    let svc = reopen().await;
    let book = Box::pin(setup(&svc)).await;
    let parent = svc.mine_scene_canon(book.mine()).await.unwrap();
    assert_eq!(parent.staged.len(), 1);
    let parent_id = &parent.staged[0].id;
    book.check_queue(&svc, parent_id).await;
    book.facts(&svc, 1, "2").await;
    book.facts(&svc, 2, "1").await;
    let (child, old_hash) = Box::pin(child_reader(&svc, &book)).await;
    drop(svc);

    let svc = reopen().await;
    let retcon = svc.save_scene_draft(book.draft(1, REVISED)).await.unwrap();
    svc.commit_scene_changes(book.fact(
        &retcon.scene_id,
        "remaining_keys",
        "3",
        CanonicalFactScope::Evolving,
    ))
    .await
    .unwrap();
    // The later chapter didn't change. Its old question is invalid because the
    // cumulative reader source did. Check before any re-read can refresh it.
    Box::pin(book.check_packet(&svc, &child, None, NEW_VOICE)).await;
    let new_hash = book.reader(&svc, 2, CURRENT).await;
    assert_ne!(new_hash, old_hash);
    Box::pin(book.check_packet(&svc, &child, Some(CURRENT), NEW_VOICE)).await;
    let first = svc.mine_scene_canon(book.mine()).await.unwrap();
    assert_eq!((first.staged.len(), first.superseded_count), (1, 0));
    let mined = svc.mine_scene_canon(book.mine()).await.unwrap();
    assert_eq!((mined.staged.len(), mined.superseded_count), (1, 1));
    let child_id = &mined.staged[0].id;
    assert_ne!(child_id, parent_id);
    assert_ne!(child_id, &first.staged[0].id);
    drop(svc);

    let svc = reopen().await;
    book.check_queue(&svc, child_id).await;
    book.facts(&svc, 1, "3").await;
    book.facts(&svc, 2, "0").await;
    Box::pin(book.check_packet(&svc, &child, Some(CURRENT), NEW_VOICE)).await;
    book.export_first(&svc, REVISED).await;
    svc.switch_branch(SwitchBranchInput {
        project_id: book.project.clone(),
        branch_id: book.main.clone(),
    })
    .await
    .unwrap();
    drop(svc);

    let svc = reopen().await;
    book.check_queue(&svc, parent_id).await;
    book.facts(&svc, 1, "2").await;
    book.facts(&svc, 2, "1").await;
    Box::pin(book.check_packet(&svc, &book.main, None, OLD_VOICE)).await;
    book.export_first(&svc, FIRST).await;
}
