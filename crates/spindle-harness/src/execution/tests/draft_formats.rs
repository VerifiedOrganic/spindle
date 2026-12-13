use super::*;
use crate::mcp::DraftFixture;
use std::path::PathBuf;

const INCUMBENT: &str =
    "  La campana sonó — «mañana», dijo Inés.\r\n\r\n````\r\n雪が扉を白くした。  ";
const EDITED_INCUMBENT: &str = "La campana calló.\n雪の中、イネスは鍵を返した。";

struct Run {
    state_path: PathBuf,
    store: ArtifactStore,
}

impl Drop for Run {
    fn drop(&mut self) {
        std::fs::remove_dir_all(self.state_path.parent().unwrap()).unwrap();
    }
}

impl Run {
    fn new(revision: bool, decoupled: bool) -> Self {
        use std::sync::atomic::{AtomicU64, Ordering};
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unique = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let root = std::env::temp_dir().join(format!(
            "spindle-draft-format-{}-{unique}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed)
        ));
        std::fs::create_dir(&root).unwrap();
        let state_path = root.join("run.json");
        let rel = ArtifactStore::scene_relative_path(1, 1);
        let mut scene = sample_scene();
        if revision {
            scene.phase = ScenePhase::DraftSaved;
            scene.scene_artifact_path = Some(rel.clone());
            scene.scene_id = Some("scene:shop".into());
            scene.verify_status = Some("findings".into());
        }
        scene.research_required = Some(false);
        scene.research_tags.clear();
        let mut chapter = sample_chapter();
        chapter.scenes.push(scene);
        let mut initial = sample_state();
        initial.chapters.push(chapter);
        initial.max_revise_attempts = Some(1);
        if decoupled {
            initial.draft_mode = Some("decoupled_prose".into());
        }
        initial.artifact_run_id = Some(crate::artifacts::new_artifact_run_id());
        initial.save(&state_path).unwrap();
        let store = ArtifactStore::for_state(&state_path, &initial);

        Self { state_path, store }
    }

    fn state(&self) -> HarnessState {
        HarnessState::load(&self.state_path).unwrap()
    }

    fn artifact_path(&self) -> String {
        self.state().chapters[0].scenes[0]
            .scene_artifact_path
            .clone()
            .unwrap()
    }

    fn artifact(&self) -> SceneGenerationArtifact {
        ArtifactStore::for_state(&self.state_path, &self.state())
            .load_json(&self.artifact_path())
            .unwrap()
    }

    async fn execute(&self, revision: bool, client: &McpHarnessClient) -> Result<String> {
        let mut state = self.state();
        let store = ArtifactStore::for_state(&self.state_path, &state);
        if revision {
            let attempt = state.chapters[0].scenes[0].revise_attempts + 1;
            revise_scene(&self.state_path, &mut state, client, &store, 1, 1, attempt).await
        } else {
            draft_scene(&self.state_path, &mut state, client, &store, 1, 1, None).await
        }
    }
}

fn fixture(pull: bool) -> DraftFixture {
    if pull {
        let mut server = scene_handoff_fixture(true, 1);
        server.source_text = Some(INCUMBENT);
        server.echo_prepare_request = true;
        server
    } else {
        legacy_fixture(false)
    }
}

fn legacy_fixture(pull: bool) -> DraftFixture {
    let mut fixture = DraftFixture::new(
        pull,
        serde_json::to_value(sample_envelope(vec![], vec![])).unwrap(),
    );
    fixture.source_text = Some(INCUMBENT);
    fixture
}

async fn refused_revision_prompts(decoupled: bool, attempts: usize) -> Vec<String> {
    let run = Run::new(true, decoupled);
    let mut server = fixture(true);
    server.refuse_save = true;
    let client = server.connect().await;
    for _ in 0..attempts {
        let e = run.execute(true, &client).await.unwrap_err();
        assert!(
            format!("{e:#}").contains("fixture refused the save"),
            "unexpected failure: {e:#}"
        );
        assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 0);
        let ready = run.artifact();
        assert!(ready.package.is_some() && ready.save_draft_output.is_none());
    }
    assert_eq!(server.calls("continue_generation").len(), 1);
    let saves = server.calls("save_scene_draft");
    assert_eq!(saves.len(), attempts);
    assert_eq!(saves[0]["content_rating"], "mature");
    assert_eq!(saves[0]["save_operation"]["source_revision"], "before-save");
    assert!(server.accepted_saves().is_empty());
    if attempts == 2 {
        assert_eq!(
            saves[0], saves[1],
            "the validated save request must replay byte-for-byte"
        );
    }
    server
        .calls("test_agent")
        .iter()
        .map(|args| args["test_prompt"].as_str().unwrap().to_owned())
        .collect()
}
#[tokio::test]
async fn pull_revision_has_one_json_contract_even_in_decoupled_runs() {
    let prompts = refused_revision_prompts(true, 1).await;
    assert_eq!(prompts.len(), 1);
    assert!(prompts[0].contains("Use a concrete ending."));
    assert!(prompts[0].contains("return JSON only"));
    assert!(
        !prompts[0].contains("ONLY raw UTF-8 scene prose"),
        "Pull revision requested JSON and raw prose simultaneously"
    );
}

#[tokio::test]
async fn retrying_an_unsaved_revision_reuses_the_validated_package() {
    let prompts = refused_revision_prompts(false, 2).await;
    assert!(prompts[0].contains("Use a concrete ending."));
    assert!(
        prompts[0].contains(INCUMBENT),
        "missing exact source on retry"
    );
    assert_eq!(
        prompts.len(),
        1,
        "Identical revision retry dispatched again despite a validated unsaved package"
    );
}

#[tokio::test]
async fn revision_retries_a_pre_upgrade_validated_package_with_its_original_identity() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.refuse_save = true;
    run.execute(true, &server.connect().await)
        .await
        .unwrap_err();

    // Model the persisted prompt and identity used before the saved prose was
    // appended. The prepared save bytes and operation remain unchanged.
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    let mut artifact = run.artifact();
    if let Some((legacy_prompt, _)) = artifact.prompt.split_once("\n\n## Saved manuscript\n") {
        artifact.prompt = legacy_prompt.to_owned();
    }
    artifact.revision_identity.as_mut().unwrap().prompt_digest =
        compute_prompt_packet_hash(&artifact.prompt);
    let original_identity = artifact.revision_identity.clone();
    store.save_json(&run.artifact_path(), &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();

    server.refuse_save = false;
    run.execute(true, &server.connect().await).await.unwrap();
    assert_eq!(server.calls("test_agent").len(), 1);
    let saves = server.calls("save_scene_draft");
    assert_eq!(saves.len(), 2);
    assert_eq!(saves[0], saves[1]);
    assert_eq!(run.artifact().revision_identity, original_identity);
}

#[tokio::test]
async fn revision_rebuilds_a_pre_upgrade_package_after_a_metadata_edit() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.refuse_save = true;
    run.execute(true, &server.connect().await)
        .await
        .unwrap_err();
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    let mut artifact = run.artifact();
    let (legacy_prompt, _) = artifact
        .prompt
        .split_once("\n\n## Saved manuscript\n")
        .unwrap();
    artifact.prompt = legacy_prompt.to_owned();
    artifact.revision_identity.as_mut().unwrap().prompt_digest =
        compute_prompt_packet_hash(&artifact.prompt);
    let legacy_selected = run.artifact_path();
    store.save_json(&legacy_selected, &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();
    let prior_operation = server.calls("save_scene_draft")[0]["save_operation"]["id"].clone();

    // An independent metadata-only edit retains the incumbent bytes and rating.
    server.source_revision = "metadata-only-edit";
    server.refuse_save = false;
    run.execute(true, &server.connect().await).await.unwrap();
    let writer_calls = server.calls("test_agent");
    assert_eq!(writer_calls.len(), 2);
    assert!(
        writer_calls[1]["test_prompt"]
            .as_str()
            .unwrap()
            .contains(INCUMBENT)
    );
    let new_save = &server.calls("save_scene_draft")[1];
    assert_ne!(new_save["save_operation"]["id"], prior_operation);
    assert_eq!(
        new_save["save_operation"]["source_revision"],
        "metadata-only-edit"
    );
    assert_eq!(new_save["content_rating"], "mature");
}

#[tokio::test]
async fn revision_recomposes_an_unfinished_pre_upgrade_prompt_with_the_manuscript() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.interrupt = true;
    let failure = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(
        format!("{failure:#}").contains("fixture continuation interrupted"),
        "{failure:#}"
    );
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    let mut artifact = run.artifact();
    assert!(artifact.truncated);
    assert_eq!(artifact.completion_fragments.len(), 1);
    assert!(artifact.package.is_none());
    assert!(artifact.revision_save.is_none());
    let (legacy_prompt, _) = artifact
        .prompt
        .split_once("\n\n## Saved manuscript\n")
        .unwrap();
    artifact.prompt = legacy_prompt.to_owned();
    artifact.revision_identity.as_mut().unwrap().prompt_digest =
        compute_prompt_packet_hash(&artifact.prompt);
    store.save_json(&run.artifact_path(), &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();

    server.interrupt = false;
    run.execute(true, &server.connect().await).await.unwrap();
    let continuations = server.calls("continue_generation");
    let post_upgrade = continuations.last().unwrap()["original_prompt"]
        .as_str()
        .unwrap();
    assert!(
        post_upgrade.contains(INCUMBENT),
        "post-upgrade continuation still used the source-less prompt, despite the old generation having no verified package"
    );
}

#[tokio::test]
async fn revision_rejects_a_source_from_a_different_slot() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.source_scene_order = 2;
    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("no longer belongs to the selected run slot"));
    assert!(server.calls("test_agent").is_empty());
    assert!(server.calls("save_scene_draft").is_empty());
    assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 0);
}

#[tokio::test]
async fn revision_requires_saved_manuscript_text_before_writing() {
    for source_text in [None, Some(" \n\t")] {
        let run = Run::new(true, false);
        let mut server = fixture(true);
        server.source_text = source_text;
        let error = run
            .execute(true, &server.connect().await)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("revision source has no saved prose"));
        assert!(server.calls("test_agent").is_empty());
        assert!(server.calls("save_scene_draft").is_empty());
        assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 0);
    }
}

#[tokio::test]
async fn revision_refuses_to_send_saved_prose_to_a_lower_rated_writer() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.source_rating = "explicit";
    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("revision source rating exceeds the run scene rating"));
    assert!(server.calls("test_agent").is_empty());
    assert!(server.calls("save_scene_draft").is_empty());
    assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 0);
}

#[tokio::test]
async fn revision_recovers_accepted_save_before_checking_current_findings() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.lose_save_response = true;
    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture lost the accepted save response"));
    assert_eq!(server.accepted_saves().len(), 1);
    assert!(run.artifact().save_draft_output.is_none());
    assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 0);

    // The completed save remains recoverable after a route reconfiguration.
    server.pull = false;
    run.execute(true, &server.connect().await).await.unwrap();
    let scene = &run.state().chapters[0].scenes[0];
    assert_eq!(scene.revise_attempts, 1);
    assert!(scene.verify_status.is_none());
    assert_eq!(server.accepted_saves().len(), 1);
    assert_eq!(server.calls("test_agent").len(), 1);
    assert_eq!(server.calls("continue_generation").len(), 1);
    assert_eq!(server.calls("check_consistency").len(), 1);
    assert_eq!(server.calls("save_scene_draft").len(), 1);
    let artifact = run.artifact();
    assert_eq!(artifact.save_draft_output.unwrap().scene_id, "scene:shop");
    assert_eq!(
        artifact.package.unwrap().full_text,
        "He folded the apron and locked the shop."
    );
}

#[tokio::test]
async fn revision_retries_with_changed_inputs_preserve_previous_package() {
    for changed in [
        "source",
        "prompt",
        "findings",
        "run manifest",
        "cleared plan",
        "persisted plan",
    ] {
        let run = Run::new(true, false);
        let mut server = fixture(changed == "persisted plan");
        if changed == "cleared plan" {
            server.briefing_plan = Some(scoped_briefing_plan("mature", "mature"));
        }
        server.refuse_save = true;
        let error = run
            .execute(true, &server.connect().await)
            .await
            .unwrap_err();
        assert!(format!("{error:#}").contains("fixture refused the save"));
        let old_path = run.artifact_path();
        let old = std::fs::read(run.store.root().join(&old_path)).unwrap();
        server.refuse_save = false;
        match changed {
            "source" => {
                server.source_revision = "manually-edited-source";
                server.source_text = Some(EDITED_INCUMBENT);
            }
            "prompt" => server.writer_skill = "End on a line of dialogue.",
            "findings" => server.finding = "Clarify the speaker.",
            "persisted plan" => server.persisted_plan = Some("No prior plan for the harbor"),
            "cleared plan" => {
                server.briefing_plan.as_mut().unwrap()["synopsis"] =
                    serde_json::json!("Include the night watchman.");
            }
            "run manifest" => {
                let mut state = run.state();
                state.chapters[0]
                    .synopsis
                    .push_str(" Include the night watchman.");
                state.save(&run.state_path).unwrap();
            }
            _ => unreachable!(),
        }
        run.execute(true, &server.connect().await).await.unwrap();
        assert_eq!(server.calls("test_agent").len(), 2, "{changed}");
        let calls = server.calls("test_agent");
        if changed == "source" {
            let old_prompt = calls[0]["test_prompt"].as_str().unwrap();
            let new_prompt = calls[1]["test_prompt"].as_str().unwrap();
            assert!(old_prompt.contains(INCUMBENT));
            assert!(new_prompt.contains(EDITED_INCUMBENT));
            assert!(!new_prompt.contains(INCUMBENT));
            assert_eq!(
                server.accepted_saves()[0]["save_operation"]["source_revision"],
                "manually-edited-source"
            );
        } else if matches!(changed, "persisted plan" | "run manifest") {
            assert_eq!(calls[0]["test_prompt"], calls[1]["test_prompt"]);
        } else if changed == "cleared plan" {
            let original = scene_handoff_manifest(calls[0]["test_prompt"].as_str().unwrap());
            let updated = scene_handoff_manifest(calls[1]["test_prompt"].as_str().unwrap());
            assert_eq!(original["chapter_synopsis"], SCOPED_SYNOPSIS);
            assert_eq!(updated["chapter_synopsis"], "Include the night watchman.");
        } else {
            assert_ne!(
                calls[0]["test_prompt"], calls[1]["test_prompt"],
                "{changed}"
            );
        }
        assert_eq!(
            std::fs::read(run.store.root().join(&old_path)).unwrap(),
            old
        );
        assert_ne!(run.artifact_path(), old_path);
        assert_eq!(server.accepted_saves().len(), 1);
        assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 1);
        assert_ne!(
            server.calls("save_scene_draft")[0]["save_operation"]["id"],
            server.calls("save_scene_draft")[1]["save_operation"]["id"],
            "{changed}"
        );
    }
}

#[tokio::test]
async fn revision_retries_with_changed_route_model_after_refused_save() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.refuse_save = true;
    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture refused the save"));
    server.refuse_save = false;
    server.configured_model = "fixture-v2";
    run.execute(true, &server.connect().await).await.unwrap();
    let calls = server.calls("test_agent");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["test_prompt"], calls[1]["test_prompt"]);
    assert_eq!(calls[0]["agent_id"], calls[1]["agent_id"]);
    assert_eq!(server.accepted_saves().len(), 1);
    assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 1);
}

#[tokio::test]
async fn revision_refuses_to_select_a_package_after_in_flight_route_reconfiguration() {
    let run = Run::new(false, false);
    run.execute(false, &fixture(true).connect().await)
        .await
        .unwrap();
    let mut state = run.state();
    state.chapters[0].scenes[0].verify_status = Some("findings".into());
    state.save(&run.state_path).unwrap();
    let path = run.artifact_path();
    let original = std::fs::read(run.store.root().join(&path)).unwrap();

    let mut server = fixture(true);
    server.reconfigure_during_dispatch = true;
    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("draft dispatch configuration changed during revision"),
        "{error:#}"
    );
    assert_eq!(server.calls("test_agent").len(), 1);
    assert_eq!(server.calls("continue_generation").len(), 1);
    assert!(server.calls("save_scene_draft").is_empty());
    assert_eq!(run.artifact_path(), path);
    assert_eq!(
        std::fs::read(run.store.root().join(path)).unwrap(),
        original
    );
    assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 0);
}

#[tokio::test]
async fn revision_retry_stops_before_model_or_save_when_the_package_digest_is_wrong() {
    let run = Run::new(true, false);
    let mut server = fixture(true);
    server.refuse_save = true;
    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture refused the save"));
    let mut artifact = run.artifact();
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    artifact.package.as_mut().unwrap().summary = "Corrupted continuity package.".into();
    store.save_json(&run.artifact_path(), &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();
    let path = run.artifact_path();
    let before = std::fs::read(run.store.root().join(&path)).unwrap();

    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("generated revision package is corrupt"),
        "{error:#}"
    );
    assert_eq!(server.calls("test_agent").len(), 1);
    assert_eq!(server.calls("save_scene_draft").len(), 1);
    assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 0);
    assert_eq!(run.artifact_path(), path);
    assert_eq!(std::fs::read(run.store.root().join(&path)).unwrap(), before);
}

#[tokio::test]
async fn route_and_run_mode_select_one_contract_through_verify() {
    for revision in [false, true] {
        for pull in [false, true] {
            for decoupled in [false, true] {
                let run = Run::new(revision, decoupled);
                let mut server = fixture(pull);
                if revision && decoupled && !pull {
                    // A lower-rated incumbent must not lower the approved route or save.
                    server.source_rating = "General";
                }
                let client = server.connect().await;
                run.execute(revision, &client).await.unwrap();
                let prose = decoupled && !pull;
                let template = if pull {
                    HARNESS_MCP_PULL_SCENE_DRAFT_PROMPT_TEMPLATE_ID
                } else if prose {
                    HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID
                } else {
                    HARNESS_HOST_SCENE_DRAFT_PROMPT_TEMPLATE_ID
                };
                let calls = server.calls("test_agent");
                assert_eq!(calls.len(), 1 + usize::from(prose));
                assert_eq!(server.calls("routes").len(), calls.len());
                if prose {
                    assert_eq!(
                        calls[1]["prompt_template_id"],
                        HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID
                    );
                    assert!(
                        calls[1]["test_prompt"]
                            .as_str()
                            .unwrap()
                            .contains("locked the shop.")
                    );
                    assert!(
                        !calls[1]["test_prompt"]
                            .as_str()
                            .unwrap()
                            .contains(INCUMBENT),
                        "extraction received the previous draft"
                    );
                    assert_eq!(calls[1]["rating"], "mature");
                }
                assert_eq!(calls[0]["prompt_template_id"], template);
                let prompt = calls[0]["test_prompt"].as_str().unwrap();
                assert_eq!(
                    prompt.matches(INCUMBENT).count(),
                    usize::from(revision),
                    "exact incumbent occurrences for {template}, revision={revision}"
                );
                if revision {
                    assert!(prompt.contains("quoted manuscript"));
                    assert!(prompt.contains("Preserve unaffected passages"));
                    assert!(prompt.contains("localized"));
                    assert!(prompt.contains("\n`````\n"));
                }
                assert_eq!(calls[0]["rating"], "mature");
                assert_eq!(prompt.contains("Use a concrete ending."), revision);
                assert_eq!(prompt.contains("return JSON only"), !prose);
                assert_eq!(prompt.contains("ONLY raw UTF-8 scene prose"), prose);
                assert_eq!(prompt.contains("strict JSON package"), revision && !prose);
                let continued = server.calls("continue_generation");
                assert_eq!(continued.len(), 1);
                assert_eq!(continued[0]["original_prompt"], prompt);
                assert_eq!(continued[0]["prompt_template_id"], template);
                assert_eq!(
                    continued[0]["context_packet_hash"],
                    calls[0]["context_packet_hash"]
                );
                let saved = server.calls("save_scene_draft");
                assert_eq!(saved.len(), 1);
                assert_eq!(saved[0]["content_rating"], "mature");
                assert_eq!(
                    saved[0]["full_text"],
                    "He folded the apron and locked the shop."
                );
                assert_eq!(saved[0]["summary"], "He closed up.");
                let artifact = run.artifact();
                assert_eq!(artifact.prompt, prompt);
                assert_eq!(
                    artifact.draft_mode.as_deref(),
                    prose.then_some("decoupled_prose")
                );
                assert!(artifact.package.is_some() && artifact.save_draft_output.is_some());
                let mut state = run.state();
                assert_eq!(
                    state.chapters[0].scenes[0].revise_attempts,
                    i32::from(revision)
                );
                verify_scene(&run.state_path, &mut state, &client, 1, 1)
                    .await
                    .unwrap();
                assert_eq!(
                    run.state().chapters[0].scenes[0].verify_status.as_deref(),
                    Some("clean")
                );
                assert_eq!(
                    server.calls("check_consistency").len(),
                    1 + usize::from(revision)
                );
            }
        }
    }
}

#[tokio::test]
async fn partial_draft_can_only_resume_with_a_compatible_route() {
    for (pull, decoupled) in [(false, true), (true, true), (true, false), (false, false)] {
        let run = Run::new(false, decoupled);
        let mut server = fixture(pull);
        server.interrupt = true;
        let error = run
            .execute(false, &server.connect().await)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("fixture continuation interrupted"),
            "{error:#}"
        );
        let path = run.store.root().join(run.artifact_path());
        let before = std::fs::read(&path).unwrap();
        assert_eq!(run.artifact().completion_fragments.len(), 1);
        let other = fixture(!pull);
        let error = run
            .execute(false, &other.connect().await)
            .await
            .unwrap_err();
        assert!(
            format!("{error:#}").contains("draft route or format changed"),
            "{error:#}"
        );
        for op in ["test_agent", "continue_generation", "save_scene_draft"] {
            assert!(other.calls(op).is_empty(), "{op}");
        }
        assert_eq!(std::fs::read(&path).unwrap(), before);
        let original = fixture(pull);
        run.execute(false, &original.connect().await).await.unwrap();
        assert_eq!(original.calls("continue_generation").len(), 1);
        assert_eq!(
            original.calls("test_agent").len(),
            usize::from(!pull && decoupled)
        );
        assert_eq!(original.calls("save_scene_draft").len(), 1);
    }
}

async fn interrupt_revision_extraction(run: &Run) -> SceneGenerationArtifact {
    let mut host = fixture(false);
    host.refuse_extraction = true;
    let error = run.execute(true, &host.connect().await).await.unwrap_err();
    assert!(format!("{error:#}").contains("fixture extraction unavailable"));
    let calls = host.calls("test_agent");
    assert_eq!(calls.len(), 2);
    assert_eq!(
        calls[0]["prompt_template_id"],
        HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID
    );
    assert_eq!(
        calls[1]["prompt_template_id"],
        HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID
    );
    assert_eq!(host.calls("continue_generation").len(), 1);
    assert!(host.calls("save_scene_draft").is_empty());

    let artifact = run.artifact();
    assert_eq!(
        artifact.plain_text_prose.as_deref(),
        Some("He folded the apron and locked the shop.")
    );
    assert!(artifact.package.is_none());
    assert!(artifact.save_draft_output.is_none());
    artifact
}

#[tokio::test]
async fn revision_extraction_retry_preserves_prose_when_the_draft_route_changes() {
    let run = Run::new(true, true);
    let artifact = interrupt_revision_extraction(&run).await;
    assert_revision_extraction_can_resume(&run, &artifact).await;
}

#[tokio::test]
async fn selected_revision_prose_survives_route_switch_and_reopening() {
    let run = Run::new(true, true);
    let artifact = interrupt_revision_extraction(&run).await;
    let first = run.artifact_path();
    assert_ne!(first, ArtifactStore::scene_relative_path(1, 1));
    let path = run.store.root().join(&first);
    let bytes = std::fs::read(&path).unwrap();
    assert_revision_extraction_can_resume(&run, &artifact).await;
    assert_ne!(first, run.artifact_path());
    assert_eq!(std::fs::read(&path).unwrap(), bytes);
}

#[tokio::test]
async fn legacy_revision_extraction_retry_preserves_prose_when_the_draft_route_changes() {
    let run = Run::new(true, true);
    let mut artifact = interrupt_revision_extraction(&run).await;
    artifact.revision_attempt = None;
    artifact.revision_identity = None;
    artifact.revision_base_artifact_path = None;
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    store.save_json(&run.artifact_path(), &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();
    assert_revision_extraction_can_resume(&run, &artifact).await;
}

async fn assert_revision_extraction_can_resume(run: &Run, artifact: &SceneGenerationArtifact) {
    let prose = artifact.plain_text_prose.as_deref().unwrap();
    let path = run.store.root().join(run.artifact_path());
    let before = std::fs::read(&path).unwrap();
    let state_before = std::fs::read(&run.state_path).unwrap();

    let pull = fixture(true);
    let result = run.execute(true, &pull.connect().await).await;
    assert_eq!(
        (
            pull.calls("test_agent").len(),
            pull.calls("continue_generation").len(),
            pull.calls("save_scene_draft").len(),
            std::fs::read(&path).unwrap() == before,
            std::fs::read(&run.state_path).unwrap() == state_before,
        ),
        (0, 0, 0, true, true),
        "route switch must preserve the pending revision: {result:?}"
    );
    let error = result.unwrap_err();
    assert!(format!("{error:#}").contains("draft route or format changed"));

    let restored = fixture(false);
    run.execute(true, &restored.connect().await).await.unwrap();
    let calls = restored.calls("test_agent");
    assert_eq!(calls.len(), 1);
    assert_eq!(
        calls[0]["prompt_template_id"],
        HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID
    );
    assert!(calls[0]["test_prompt"].as_str().unwrap().contains(prose));
    assert!(restored.calls("continue_generation").is_empty());
    let saves = restored.calls("save_scene_draft");
    assert_eq!(saves.len(), 1);
    assert_eq!(saves[0]["full_text"], prose);
    let saved = run.artifact();
    assert_eq!(saved.plain_text_prose.as_deref(), Some(prose));
    assert_eq!(saved.package.unwrap().full_text, prose);
    assert!(saved.save_draft_output.is_some());
    let state = run.state();
    let scene = &state.chapters[0].scenes[0];
    assert_eq!(scene.phase, ScenePhase::DraftSaved);
    assert_eq!(scene.revise_attempts, 1);
    assert!(scene.verify_status.is_none());
}

#[tokio::test]
async fn a_later_revision_attempt_rebuilds_prose_even_with_the_same_directives() {
    let run = Run::new(true, true);
    interrupt_revision_extraction(&run).await;

    // Advance to attempt 2 with attempt 1's artifact still selected.
    let mut state = run.state();
    state.max_revise_attempts = Some(2);
    state.chapters[0].scenes[0].revise_attempts = 1;
    state.save(&run.state_path).unwrap();
    let host = fixture(false);
    run.execute(true, &host.connect().await).await.unwrap();
    let templates: Vec<_> = host
        .calls("test_agent")
        .into_iter()
        .map(|args| args["prompt_template_id"].as_str().unwrap().to_owned())
        .collect();
    assert_eq!(
        templates,
        [
            HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID,
            HARNESS_DECOUPLED_SCENE_EXTRACT_PROMPT_TEMPLATE_ID
        ]
    );
    assert_eq!(host.calls("continue_generation").len(), 1);
    assert_eq!(host.calls("save_scene_draft").len(), 1);
    assert_eq!(run.state().chapters[0].scenes[0].revise_attempts, 2);
}

#[tokio::test]
async fn failed_check_does_not_dispatch_a_revision_without_findings() {
    let run = Run::new(true, true);
    let before = std::fs::read(&run.state_path).unwrap();
    let mut server = fixture(true);
    server.fail_check = true;
    let error = run
        .execute(true, &server.connect().await)
        .await
        .unwrap_err();
    assert!(
        format!("{error:#}").contains("fixture check unavailable"),
        "{error:#}"
    );
    assert!(server.calls("test_agent").is_empty());
    assert!(server.calls("save_scene_draft").is_empty());
    assert_eq!(std::fs::read(&run.state_path).unwrap(), before);
}

#[tokio::test]
async fn cleared_findings_keep_the_verified_draft_without_spending_an_attempt() {
    let run = Run::new(true, true);
    let mut server = fixture(true);
    server.clear_check = true;
    run.execute(true, &server.connect().await).await.unwrap();
    assert!(server.calls("test_agent").is_empty());
    assert!(server.calls("save_scene_draft").is_empty());
    assert_eq!(server.calls("check_consistency").len(), 1);
    let state = run.state();
    let scene = &state.chapters[0].scenes[0];
    assert_eq!(scene.verify_status.as_deref(), Some("clean"));
    assert_eq!(scene.revise_attempts, 0);
    assert_eq!(scene.phase, ScenePhase::DraftSaved);
}

#[tokio::test]
async fn cleared_findings_reselect_the_prior_accepted_package_after_a_refused_revision() {
    let run = Run::new(false, false);
    let original = fixture(true);
    run.execute(false, &original.connect().await).await.unwrap();
    let base = run.artifact_path();
    let base_bytes = std::fs::read(run.store.root().join(&base)).unwrap();
    let mut state = run.state();
    state.chapters[0].scenes[0].verify_status = Some("findings".to_owned());
    state.save(&run.state_path).unwrap();

    let mut revision = fixture(true);
    revision.refuse_save = true;
    let error = run
        .execute(true, &revision.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture refused the save"));
    let staged = run.artifact_path();
    assert_ne!(base, staged);
    assert!(run.artifact().save_draft_output.is_none());

    revision.clear_check = true;
    run.execute(true, &revision.connect().await).await.unwrap();
    let state = run.state();
    let scene = &state.chapters[0].scenes[0];
    assert_eq!(scene.revise_attempts, 0);
    assert_eq!(scene.verify_status.as_deref(), Some("clean"));
    assert_eq!(run.artifact_path(), base);
    assert_eq!(
        std::fs::read(run.store.root().join(base)).unwrap(),
        base_bytes
    );
    assert!(run.store.root().join(staged).exists());
    assert_eq!(revision.calls("test_agent").len(), 1);
    assert_eq!(revision.calls("save_scene_draft").len(), 1);
}

#[tokio::test]
async fn discarding_generation_keeps_the_contract_of_the_retained_prompt() {
    let run = Run::new(false, true);
    let mut server = fixture(false);
    server.interrupt = true;
    let error = run
        .execute(false, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture continuation interrupted"));
    let mut artifact = run.artifact();
    artifact.clear_generation();
    assert_eq!(artifact.draft_mode.as_deref(), Some("decoupled_prose"));
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    store.save_json(&run.artifact_path(), &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();
    let retry = fixture(false);
    run.execute(false, &retry.connect().await).await.unwrap();
    let calls = retry.calls("test_agent");
    assert_eq!(calls.len(), 2);
    assert_eq!(calls[0]["test_prompt"], artifact.prompt);
    assert_eq!(
        calls[0]["prompt_template_id"],
        HARNESS_DECOUPLED_SCENE_DRAFT_PROMPT_TEMPLATE_ID
    );
}

#[tokio::test]
async fn legacy_cleared_prose_artifact_recovers_the_original_format() {
    let run = Run::new(false, true);
    let mut server = fixture(false);
    server.interrupt = true;
    let error = run
        .execute(false, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture continuation interrupted"));
    let mut artifact = run.artifact();
    artifact.clear_generation();
    artifact.draft_mode = None;
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    store.save_json(&run.artifact_path(), &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();
    let other = fixture(true);
    let error = run
        .execute(false, &other.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("draft route or format changed"));
    assert!(other.calls("test_agent").is_empty());
    let retry = fixture(false);
    run.execute(false, &retry.connect().await).await.unwrap();
    assert_eq!(
        run.artifact().draft_mode.as_deref(),
        Some("decoupled_prose")
    );
    assert_eq!(retry.calls("test_agent")[0]["test_prompt"], artifact.prompt);
}

const OFFER_TO_HELP: &str = "Let the audit wait. End on the offer to help.";

fn scene_handoff_fixture(pull: bool, scene_order: i32) -> DraftFixture {
    use serde_json::json;
    use spindle_core::style::StyleDirective;

    let mut envelope = sample_envelope(vec![], vec![]);
    envelope.novel.style_directive = Some(StyleDirective::assemble(
        "Mystery",
        "webseries",
        "A clue can change what loyalty costs.",
        vec![],
        vec![],
        vec![],
        None,
    ));
    let mut response = serde_json::to_value(envelope).unwrap();
    response["scene"]["characters"] = json!([
        {
            "character_id": "character:dave", "name": "Dave", "summary": "", "role": "lead",
            "emotional_state": {"hope": "guarded"}, "goals": ["find the original log"],
            "notes": [], "status": [],
            "voice_profile": {
                "tone": "measured", "sentence_structure": ["short imperatives"],
                "forbidden_words": ["whatever"], "example_lines": ["Check the knot twice."]
            },
            "emotional_profile": {
                "suppressed": ["shame"], "triggers": ["struck names"],
                "defense_mechanisms": ["counts tools"]
            }
        },
        {
            "character_id": "character:ricky", "name": "Ricky", "summary": "", "role": "partner",
            "emotional_state": {"regret": "barely contained"}, "goals": ["keep the ferry running"],
            "notes": [], "status": [],
            "voice_profile": {"tone": "ornate", "example_lines": ["A fine hour to borrow trouble."]},
            "emotional_profile": {"suppressed": ["envy"]}
        }
    ]);
    response["scene"]["relationships"] = json!([{
        "relationship_id": "relationship:debt",
        "source_character_id": "character:dave",
        "target_character_id": "character:ricky",
        "relationship_type": "former partners",
        "trust": 6, "tension": 2, "dynamics": ["A favor still binds them."]
    }]);
    response["novel"]["reader_contract"] = json!({
        "promise": "A clue can change what loyalty costs.", "style_notes": [], "boundaries": []
    });
    let mut legacy = response.clone();
    legacy["voice_samples"] = json!([{
        "speaker": "Tess", "excerpt": "UNAVAILABLE EXAMPLE", "source": "stale voice anchor"
    }]);
    legacy["novel"]["active_threads"] = json!([
        {
            "id": "question:private", "kind": "reader_question",
            "name": "Prior reader question", "statement": "HIGHER RATED READER QUESTION",
            "status": "open"
        }
    ]);
    let mut server = DraftFixture::new(pull, legacy);
    response["reader_contract"] = response["novel"]["reader_contract"].take();
    response["style_directive"] = response["novel"]["style_directive"].take();
    response["novel"]["reader_contract"] = json!({"promise": ""});
    response.as_object_mut().unwrap().extend(
        json!({
            "preparation_id": "prep:fixture",
            "project_id": "project:test",
            "branch_id": "branch:main",
            "branch_name": "main",
            "intent": "draft",
            "placement": {"book_number": 1, "chapter_number": 1, "scene_order": scene_order},
            "context_revision_token": "revision:1",
            "dependency_tokens": {
                "scene_text_hash": "scene-text:1", "canon_snapshot_hash": "canon:1",
                "style_revision_hash": "style:1", "plan_revision_hash": "plan:1"
            },
            "writer_cursor": {},
            "scene_purpose": {
                "planned_purpose": "Let loyalty take the place of certainty.",
                "scene_summary": "Dave returns the ledger.",
                "location_id": "location:vegas-strip",
                "character_ids": ["character:dave", "character:ricky"],
                "pov_character_id": "character:dave",
                "content_rating": "mature",
                "active_threads": [{
                    "id": "question:safe", "kind": "reader_question",
                    "name": "Prior reader question", "statement": "Who closed the north gate?",
                    "status": "open"
                }],
                "expected_beats": [if scene_order == 8 { OFFER_TO_HELP } else { "Read the disputed entry." }]
            },
            "coverage": {"budget_tokens": 7000, "estimated_tokens": 900, "hard_constraint_tokens": 100},
            "existing_prose": "WRONG MANUSCRIPT FROM PREPARATION"
        })
        .as_object()
        .unwrap()
        .clone(),
    );
    server.prepared_context = Some(response);
    server
}

async fn scene_handoff_dispatch(
    server: &DraftFixture,
    decoupled: bool,
    scene_order: i32,
    pov_id: &str,
) -> Result<String> {
    let run = Run::new(false, decoupled);
    let mut state = run.state();
    let chapter = &mut state.chapters[0];
    chapter.pov_character_id = Some(pov_id.into());
    chapter.scenes[0].scene_order = 2;
    let mut closing = chapter.scenes[0].clone();
    closing.scene_order = 8;
    chapter.scenes.push(closing);
    state.save(&run.state_path)?;
    let client = server.connect().await;
    draft_scene(
        &run.state_path,
        &mut state,
        &client,
        &run.store,
        1,
        scene_order,
        None,
    )
    .await
}

fn scene_handoff_prompt(server: &DraftFixture) -> String {
    server.calls("test_agent")[0]["test_prompt"]
        .as_str()
        .unwrap()
        .to_owned()
}

#[tokio::test]
async fn scene_handoff_host_json_preserves_scoped_cues_and_turn() {
    let mut server = scene_handoff_fixture(false, 8);
    server.briefing_markdown = "UNSCOPED BRIEFING VOICE";
    scene_handoff_dispatch(&server, false, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(prompt.starts_with(HOST_JSON_OPENING));
    assert!(prompt.contains(OFFER_TO_HELP));
    assert!(prompt.contains("Let loyalty take the place of certainty."));
    let context = prompt
        .split_once("Scene context envelope:\n")
        .unwrap()
        .1
        .split_once("\n\nScene-writer skill guidance:")
        .unwrap()
        .0;
    let actual: serde_json::Value = serde_json::from_str(context).unwrap();
    let dave = &actual["scene"]["characters"][0];
    assert_eq!(dave["goals"][0], "find the original log");
    assert_eq!(dave["emotional_profile"]["suppressed"][0], "shame");
    assert_eq!(dave["voice_profile"]["tone"], "measured");
    let ricky = &actual["scene"]["characters"][1];
    assert_eq!(ricky["goals"][0], "keep the ferry running");
    assert_eq!(ricky["emotional_profile"]["suppressed"][0], "envy");
    assert_eq!(ricky["voice_profile"]["tone"], "ornate");
    assert_eq!(
        actual["scene"]["relationships"][0]["dynamics"][0],
        "A favor still binds them."
    );
    assert!(prompt.contains("A clue can change what loyalty costs."));
    assert!(!prompt.contains("UNAVAILABLE EXAMPLE"));
    assert!(!prompt.contains("WRONG MANUSCRIPT FROM PREPARATION"));
    assert!(!prompt.contains("UNSCOPED BRIEFING VOICE"));
    assert!(!prompt.contains("HIGHER RATED READER QUESTION"));
    assert!(prompt.contains("Who closed the north gate?"));
    let requests = server.calls("prepare_scene");
    assert_eq!(requests.len(), 1);
    let request = &requests[0];
    assert_eq!(request["project_id"], "project:test");
    assert_eq!(request["branch_id"], "branch:main");
    assert_eq!(request["scene_order"], 8);
    assert_eq!(request["location_id"], "location:vegas-strip");
    assert_eq!(
        request["character_ids"],
        serde_json::json!(["character:dave", "character:ricky"])
    );
    assert_eq!(request["intent"], "draft");
    assert_eq!(request["budget_tokens"], 32_000);
    assert!(server.calls("get_scene_context").is_empty());
}

#[tokio::test]
async fn scene_handoff_decoupled_preserves_speaker_specific_cues_and_quiet_close() {
    let server = scene_handoff_fixture(false, 8);
    scene_handoff_dispatch(&server, true, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(prompt.starts_with(HOST_PROSE_OPENING));
    assert!(prompt.contains(OFFER_TO_HELP));
    assert!(prompt.contains("Scene 8 (chapter closer)"));
    assert!(!prompt.contains("Scene 8 of 2"));
    assert!(!prompt.contains("Chapter closer hook: End on"));
    assert!(
        prompt
            .contains("Default chapter closer hook: If the plan gives no direction for the close")
    );
    for cue in [
        "hope=guarded",
        "find the original log",
        "short imperatives",
        "shame",
        "regret=barely contained",
        "keep the ferry running",
        "ornate",
        "envy",
        "A favor still binds them.",
        "Let loyalty take the place of certainty.",
        "A clue can change what loyalty costs.",
    ] {
        assert!(prompt.contains(cue), "missing decoupled cue {cue}");
    }
    assert!(!prompt.contains("UNAVAILABLE EXAMPLE"));
    assert!(!prompt.contains("WRONG MANUSCRIPT FROM PREPARATION"));
}

#[tokio::test]
async fn scene_handoff_sparse_opening_keeps_unavailable_named_pov() {
    let server = scene_handoff_fixture(false, 2);
    scene_handoff_dispatch(&server, true, 2, "character:inez")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(!prompt.contains("(chapter closer)"));
    assert!(!prompt.contains("scene-specific closing direction takes precedence"));
    assert!(!prompt.contains("Default chapter closer hook:"));
    assert!(!prompt.contains(OFFER_TO_HELP));
    assert!(prompt.contains("Read the disputed entry."));
    assert!(prompt.contains("POV: character:inez"));
    assert!(!prompt.contains("POV: Dave"));
}

#[tokio::test]
async fn scene_handoff_pull_requests_current_scoped_cues() {
    let server = scene_handoff_fixture(true, 8);
    scene_handoff_dispatch(&server, true, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(prompt.starts_with(PULL_JSON_OPENING));
    for required in [
        "prepare_scene",
        "\"branch_id\": \"branch:main\"",
        "scene_purpose.expected_beats",
        "emotional_profile",
        "voice_profile",
        "reader_contract",
    ] {
        assert!(
            prompt.contains(required),
            "missing pull instruction {required}"
        );
    }
    assert!(!prompt.contains("UNAVAILABLE EXAMPLE"));
    assert!(!prompt.contains("Check the knot twice."));
    assert_eq!(server.calls("prepare_scene").len(), 1);
    assert!(server.calls("get_scene_context").is_empty());
}

#[tokio::test]
async fn scene_handoff_rejects_preparation_from_wrong_rating() {
    let mut server = scene_handoff_fixture(false, 8);
    server.prepared_context.as_mut().unwrap()["scene_purpose"]["content_rating"] =
        serde_json::json!("explicit");
    let error = scene_handoff_dispatch(&server, false, 8, "character:dave")
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("rating"), "{error:#}");
    assert!(server.calls("test_agent").is_empty());
}

#[tokio::test]
async fn scene_handoff_recovers_when_preparation_is_unavailable() {
    let mut server = fixture(false);
    server.source_scene_order = 8;
    scene_handoff_dispatch(&server, false, 8, "character:dave")
        .await
        .unwrap();
    assert_eq!(server.calls("prepare_scene").len(), 1);
    assert_eq!(server.calls("get_scene_context").len(), 1);
    assert!(scene_handoff_prompt(&server).starts_with(HOST_JSON_OPENING));
}

#[tokio::test]
async fn scene_handoff_legacy_fallback_blocks_higher_rated_scene_and_briefing() {
    let mut server = scene_handoff_fixture(false, 8);
    server.prepared_context = None;
    server.source_scene_order = 8;
    server.source_rating = "Explicit";
    server.briefing_markdown = "HIGHER RATED BRIEFING CONTENT";
    let error = scene_handoff_dispatch(&server, false, 8, "character:dave")
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("rating"), "{error:#}");
    assert!(server.calls("get_scene_context").is_empty());
    assert!(server.calls("test_agent").is_empty());
}

#[tokio::test]
async fn scene_handoff_legacy_fallback_blocks_unknown_target_rating() {
    let server = fixture(false);
    let error = scene_handoff_dispatch(&server, false, 8, "character:dave")
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("rating"), "{error:#}");
    assert!(server.calls("test_agent").is_empty());
}

#[tokio::test]
async fn scene_handoff_decoupled_extracts_only_scoped_fact_values() {
    use serde_json::json;
    let mut server = scene_handoff_fixture(false, 8);
    server.briefing_facts = vec![json!({
        "canonical_fact_id": "fact:ledger", "predicate": "ledger_custodian", "subject_table": "project",
        "scope": "evolving", "value_kind": "string", "value_text": "UNSCOPED CUSTODIAN"
    })];
    server.prepared_context.as_mut().unwrap()["hard_constraints"] = json!([{
        "id": "ledger_custodian", "statement": "Dave guarded the ledger"
    }]);
    scene_handoff_dispatch(&server, true, 8, "character:dave")
        .await
        .unwrap();
    let calls = server.calls("test_agent");
    let extraction = calls[1]["test_prompt"].as_str().unwrap();
    assert!(extraction.contains("ledger_custodian (current: Dave guarded the ledger)"));
    assert!(!extraction.contains("UNSCOPED CUSTODIAN"));
}

#[tokio::test]
async fn scene_handoff_pull_uses_prepared_reader_question_for_lower_rated_run() {
    let mut server = scene_handoff_fixture(true, 8);
    server.source_rating = "Explicit";
    server.source_scene_order = 8;
    scene_handoff_dispatch(&server, true, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(!prompt.contains("HIGHER RATED READER QUESTION"));
    assert!(prompt.contains("Who closed the north gate?"));
    assert!(server.calls("get_scene_context").is_empty());
}

#[tokio::test]
async fn scene_handoff_quiet_close_overrides_generic_project_hook() {
    for (pull, decoupled) in [(false, false), (false, true), (true, false)] {
        let mut server = scene_handoff_fixture(pull, 8);
        let prepared = server.prepared_context.as_mut().unwrap();
        prepared["style_directive"]["style_notes"] = serde_json::json!([
            "Always end chapters with a cliffhanger.",
            "Favor concrete gestures."
        ]);
        scene_handoff_dispatch(&server, decoupled, 8, "character:dave")
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        if !pull {
            assert!(prompt.contains(OFFER_TO_HELP));
            assert!(prompt.contains("Always end chapters with a cliffhanger."));
            assert!(prompt.contains("Favor concrete gestures."));
        }
        assert!(prompt.contains("scene-specific closing direction takes precedence"));
        assert!(!prompt.contains("Chapter closer hook: End on"));
        if decoupled {
            assert!(prompt.contains(
                "Default chapter closer hook: If the plan gives no direction for the close"
            ));
        }
        assert!(
            !prompt.contains("a quiet/reflective/grief beat instead of a hook, it has failed"),
            "the writer's style block condemns its authored quiet closing beat"
        );
    }
}

#[tokio::test]
async fn scene_handoff_approved_purpose_alone_can_direct_a_quiet_close() {
    const QUIET: &str =
        "End quietly on their grief; the ferry keeps running and no new question opens.";
    for (pull, decoupled) in [(false, true), (false, false), (true, false)] {
        let mut server = scene_handoff_fixture(pull, 8);
        let prepared = server.prepared_context.as_mut().unwrap();
        prepared["style_directive"]["style_notes"] = serde_json::json!([
            "Always end chapters with a cliffhanger.",
            "Favor concrete gestures."
        ]);
        prepared["scene_purpose"]["expected_beats"] = serde_json::json!([]);
        prepared["scene_purpose"]["planned_purpose"] = serde_json::json!(QUIET);

        scene_handoff_dispatch(&server, decoupled, 8, "character:dave")
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        if pull {
            let manifest = scene_handoff_manifest(&prompt);
            let approved = &manifest["prepare_scene_request"]["approved_context"];
            assert_eq!(approved["expected_preparation_id"], "prep:fixture");
            assert_eq!(approved["expected_context_revision_token"], "revision:1");
            assert_eq!(
                approved["expected_context_revision_token"],
                manifest["context_revision_token"]
            );
            assert!(prompt.contains("Stop and report that the approved context is unavailable"));
        } else {
            assert!(prompt.contains(QUIET));
            assert!(prompt.contains("Favor concrete gestures."));
        }
        assert!(
            !prompt.contains("Chapter closer hook: End on"),
            "approved closing purpose was given an unconditional project hook"
        );
        assert!(!prompt.contains("a quiet/reflective/grief beat instead of a hook, it has failed"));
        assert!(prompt.contains("scene-specific closing direction takes precedence"));
        assert!(prompt.contains("planned purpose"));
    }
}

#[tokio::test]
async fn scene_handoff_opening_only_outline_keeps_a_hook_as_the_default() {
    const OPENING: &str = "Open on Inez rowing into the fog. Keep the descriptions here spare.";
    let mut server = scene_handoff_fixture(false, 8);
    let prepared = server.prepared_context.as_mut().unwrap();
    prepared["style_directive"]["style_notes"] =
        serde_json::json!(["Always end chapters with a cliffhanger."]);
    prepared["scene_purpose"]["expected_beats"] = serde_json::json!([]);
    prepared["scene_purpose"]["planned_purpose"] = serde_json::Value::Null;
    prepared["scene_purpose"]["chapter_guidance"] = serde_json::json!({
        "chapter_id": "chapter:gate", "branch_id": "branch:main",
        "format": "markdown", "updated_at": "2026-12-13T00:00:00Z", "content": OPENING
    });

    scene_handoff_dispatch(&server, true, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(prompt.contains(OPENING));
    assert!(prompt.contains("(chapter closer)"));
    assert!(
        prompt.lines().any(|line| {
            line.contains("chapter closer hook")
                && line.contains("If the plan gives no direction for the close")
                && line.contains("active tension")
        }),
        "opening-only guidance removed the default hook for an unspecified ending"
    );
}

#[tokio::test]
async fn scene_handoff_freeform_close_keeps_its_intended_end_even_with_opening_guidance() {
    const CHAPTER: &str =
        "Open on Inez rowing into fog. At the final image, let the light burn without an answer.";
    for (pull, decoupled) in [(false, true), (false, false), (true, false)] {
        let mut server = scene_handoff_fixture(pull, 8);
        let prepared = server.prepared_context.as_mut().unwrap();
        prepared["style_directive"]["style_notes"] =
            serde_json::json!(["Always end chapters with a cliffhanger."]);
        prepared["scene_purpose"]["expected_beats"] =
            serde_json::json!(["On arrival, Inez unties her skiff."]);
        prepared["scene_purpose"]["chapter_guidance"] = serde_json::json!({
            "chapter_id": "chapter:gate", "branch_id": "branch:main",
            "format": "markdown", "updated_at": "2026-12-13T00:00:00Z", "content": CHAPTER
        });

        scene_handoff_dispatch(&server, decoupled, 8, "character:dave")
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        assert!(prompt.contains(CHAPTER));
        assert!(prompt.contains("scene-specific closing direction takes precedence"));
        assert!(
            prompt.contains(
                "Directions for the opening or earlier beats leave those defaults in effect"
            ),
            "the writer must apply precedence to the directions that actually concern the ending"
        );
        if decoupled {
            assert!(!prompt.contains("Planned closing turn: On arrival"));
            assert!(prompt.contains("On arrival, Inez unties her skiff."));
        }
    }
}

#[tokio::test]
async fn scene_handoff_host_json_knows_sparse_chapter_closing_position() {
    let opening = scene_handoff_fixture(false, 2);
    let closing = scene_handoff_fixture(false, 8);
    for (server, order) in [(&opening, 2), (&closing, 8)] {
        scene_handoff_dispatch(server, false, order, "character:dave")
            .await
            .unwrap();
    }
    let opening = scene_handoff_prompt(&opening);
    let closing = scene_handoff_prompt(&closing);
    assert!(opening.contains("Read the disputed entry."));
    assert!(closing.contains(OFFER_TO_HELP));
    assert_eq!(scene_handoff_manifest(&opening)["is_chapter_closer"], false);
    assert_eq!(scene_handoff_manifest(&closing)["is_chapter_closer"], true);

    let mut legacy = fixture(false);
    legacy.source_scene_order = 8;
    scene_handoff_dispatch(&legacy, false, 8, "character:dave")
        .await
        .unwrap();
    let legacy = scene_handoff_prompt(&legacy);
    assert_eq!(scene_handoff_manifest(&legacy)["is_chapter_closer"], true);
    assert!(scene_handoff_manifest(&legacy)["prepared_turn"].is_null());
}

fn scene_handoff_manifest(prompt: &str) -> serde_json::Value {
    let (_, manifest) = prompt.split_once("Scene manifest:\n").unwrap();
    serde_json::from_str(manifest.split_once("\n\n").unwrap().0).unwrap()
}

#[tokio::test]
async fn scene_handoff_prose_only_outline_guides_writers_separately_from_turn() {
    use serde_json::json;
    const GUIDANCE: &str = "Let their shared work earn the reconciliation.";
    for (pull, decoupled) in [(false, false), (false, true), (true, false)] {
        let mut server = scene_handoff_fixture(pull, 8);
        server.prepared_context.as_mut().unwrap()["scene_purpose"]["chapter_guidance"] = json!({
            "chapter_id": "chapter:gate", "branch_id": "branch:ancestor",
            "format": "markdown", "updated_at": "2026-12-13T00:00:00Z",
            "content": format!("{GUIDANCE} {} SECRET PAST THE GUIDANCE LIMIT", "é".repeat(720))
        });
        scene_handoff_dispatch(&server, decoupled, 8, "character:dave")
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        let (_, chapter) = prompt.split_once("## Chapter guidance\n").unwrap();
        assert!(chapter.starts_with(GUIDANCE));
        assert_eq!(prompt.matches(GUIDANCE).count(), 1);
        assert!(!prompt.contains("SECRET PAST THE GUIDANCE LIMIT"));
        if !pull && !decoupled {
            let manifest = scene_handoff_manifest(&prompt);
            assert_eq!(
                manifest["prepared_turn"]["expected_beats"][0],
                OFFER_TO_HELP
            );
        }
        if decoupled {
            assert!(prompt.contains(&format!(
                "Planned beats for the closing scene: {OFFER_TO_HELP}"
            )));
        }
    }
}

#[tokio::test]
async fn scene_handoff_reports_when_chapter_guidance_is_unavailable() {
    for (pull, decoupled) in [(false, false), (false, true), (true, false)] {
        let mut server = scene_handoff_fixture(pull, 2);
        server.prepared_context.as_mut().unwrap()["coverage"]["unavailable_passes"] = serde_json::json!([{"pass": "chapter_guidance", "reason": "Not cleared for this rating."}]);
        scene_handoff_dispatch(&server, decoupled, 2, "character:dave")
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        let (_, chapter) = prompt.split_once("## Chapter guidance\n").unwrap();
        assert!(chapter.starts_with("Not cleared for this rating."));
    }
}

#[tokio::test]
async fn scene_handoff_keeps_generic_closer_hook_without_a_prepared_turn() {
    let mut server = scene_handoff_fixture(false, 8);
    let prepared = server.prepared_context.as_mut().unwrap();
    prepared["style_directive"]["style_notes"] =
        serde_json::json!(["Always end chapters with a cliffhanger."]);
    prepared["scene_purpose"]["expected_beats"] = serde_json::json!([]);
    scene_handoff_dispatch(&server, true, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(
        prompt
            .contains("Default chapter closer hook: If the plan gives no direction for the close")
    );
    assert!(!prompt.contains("a quiet/reflective/grief beat instead of a hook, it has failed"));
}

#[tokio::test]
async fn scene_handoff_legacy_host_fallback_skips_unscoped_linked_beats() {
    let mut server = legacy_fixture(false);
    server.source_scene_order = 2;
    server.briefing_outline = Some(serde_json::json!({
        "chapter_id": "chapter:gate", "branch_id": "branch:main", "format": "markdown",
        "content": "", "updated_at": "2026-12-13T00:00:00Z",
        "beats": [{
            "order": 2, "scene_id": "scene:explicit",
            "summary": "CLOSER WORDING ABOVE RUN RATING", "status": "planned"
        }, {
            "order": 2, "scene_id": "scene:future",
            "summary": "CLOSER WORDING LINKED TO A FUTURE SCENE", "status": "planned"
        }]
    }));
    scene_handoff_dispatch(&server, false, 2, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(!prompt.contains("CLOSER WORDING"));
    assert!(!prompt.contains("get_chapter_briefing"));
    assert!(prompt.contains("No chapter guidance was supplied for this scene."));
    assert!(prompt.starts_with(HOST_JSON_OPENING));
    assert_eq!(server.calls("get_scene_context").len(), 1);
}
#[tokio::test]
async fn scene_handoff_pull_does_not_reuse_revision_after_preparation_changes() {
    let run = Run::new(true, false);
    let mut original = scene_handoff_fixture(true, 1);
    original.refuse_save = true;
    original.prepared_context.as_mut().unwrap()["intent"] = serde_json::json!("revise");
    let first = run
        .execute(true, &original.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{first:#}").contains("fixture refused the save"));
    assert_eq!(original.calls("test_agent").len(), 1);
    assert!(run.artifact().package.is_some());
    let initial_plan_digest = run.artifact().revision_identity.unwrap().plan_digest;
    let mut unchanged = scene_handoff_fixture(true, 1);
    unchanged.refuse_save = true;
    let unchanged_response = unchanged.prepared_context.as_mut().unwrap();
    unchanged_response["intent"] = serde_json::json!("revise");
    // Coverage estimates can vary without changing the approved preparation.
    unchanged_response["coverage"]["estimated_tokens"] = serde_json::json!(901);
    let same = run
        .execute(true, &unchanged.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{same:#}").contains("fixture refused the save"));
    assert!(unchanged.calls("test_agent").is_empty());
    assert_eq!(
        original.calls("save_scene_draft"),
        unchanged.calls("save_scene_draft")
    );

    let mut updated = scene_handoff_fixture(true, 1);
    updated.prepared_context.as_mut().unwrap()["intent"] = serde_json::json!("revise");
    let reply = updated.prepared_context.as_mut().unwrap();
    // An effective inherited outline can change while the direct briefing on the
    // active branch stays empty. The native preparation carries that change.
    reply["scene_purpose"]["expected_beats"] = serde_json::json!(["NEWLY APPROVED TURN"]);
    reply["dependency_tokens"]["plan_revision_hash"] = serde_json::json!("plan:2");
    reply["context_revision_token"] = serde_json::json!("revision:2");
    reply["preparation_id"] = serde_json::json!("prep:updated");
    run.execute(true, &updated.connect().await).await.unwrap();
    assert_eq!(updated.calls("prepare_scene").len(), 1);
    assert_eq!(
        updated.calls("test_agent").len(),
        1,
        "the unchanged pull brief masked a changed preparation, so stale output was saved without redispatch"
    );
    let prompt = scene_handoff_prompt(&updated);
    assert_eq!(
        scene_handoff_manifest(&prompt)["context_revision_token"],
        "revision:2"
    );
    assert_eq!(
        scene_handoff_manifest(&prompt)["prepare_scene_request"]["approved_context"],
        serde_json::json!({
            "expected_preparation_id": "prep:updated",
            "expected_context_revision_token": "revision:2",
            "max_content_rating": "mature"
        })
    );
    assert_ne!(
        run.artifact().revision_identity.unwrap().plan_digest,
        initial_plan_digest
    );
}

#[tokio::test]
async fn generated_summary_save_identifies_the_branch_that_supplied_the_run() {
    let run = Run::new(false, false);
    let mut state = run.state();
    let server = DraftFixture::new(false, serde_json::json!({}));
    let client = server.connect().await;
    let mut artifact =
        ChapterSummaryArtifact::new(1, "draft".into(), "fixture".into(), "summary".into());
    artifact.package = Some(
        serde_json::from_value(serde_json::json!({
            "summary":"She stayed.",
            "arc_advances":["She made a decision."]
        }))
        .unwrap(),
    );
    let file = ArtifactStore::summary_relative_path(1);
    run.store.save_json(&file, &artifact).unwrap();
    state.chapters[0].summary_artifact_path = Some(file);

    save_chapter_summary(&run.state_path, &mut state, &client, &run.store, 1)
        .await
        .unwrap();

    let args = server.calls("save_summary");
    assert_eq!(args.len(), 1);
    assert_eq!(args[0]["arc_advances"][0], "She made a decision.");
    assert!(!state.active_branch_id.is_empty());
    assert_eq!(args[0]["generated_for_branch"], state.active_branch_id);
}

#[tokio::test]
async fn scene_handoff_guarded_pull_copies_exact_preflight_request() {
    for revision in [false, true] {
        let run = Run::new(revision, false);
        let mut server = scene_handoff_fixture(true, 1);
        let intent = if revision { "revise" } else { "draft" };
        server.prepared_context.as_mut().unwrap()["intent"] = serde_json::json!(intent);
        run.execute(revision, &server.connect().await)
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        let manifest = scene_handoff_manifest(&prompt);
        let pull = &manifest["prepare_scene_request"];
        let mut preflight = server.calls("prepare_scene")[0].clone();
        preflight
            .as_object_mut()
            .unwrap()
            .remove("approved_context");
        let mut delivered = pull.clone();
        let guard = delivered
            .as_object_mut()
            .expect("routed writer needs a copyable prepare_scene request")
            .remove("approved_context");
        assert_eq!(delivered, preflight);
        assert!(
            delivered
                .as_object()
                .unwrap()
                .values()
                .all(|value| !value.is_null()),
            "omitted optional arguments must not be sent as null"
        );
        assert_eq!(delivered["intent"], intent);
        assert_eq!(delivered["scene_order"], 1);
        assert_eq!(
            guard,
            Some(serde_json::json!({
                "expected_preparation_id": "prep:fixture",
                "expected_context_revision_token": "revision:1",
                "max_content_rating": "mature"
            }))
        );
        assert!(
            prompt.contains("call prepare_scene with prepare_scene_request exactly as provided")
        );
        assert!(prompt.contains("schema advertises approved_context"));
        assert!(prompt.contains("Stop and report that the approved context is unavailable"));
        assert!(!prompt.contains("use get_scene_context"));
        assert!(server.calls("get_scene_context").is_empty());
    }
}

#[tokio::test]
async fn scene_handoff_guarded_pull_refuses_legacy_preflight_failure() {
    let server = legacy_fixture(true);
    let result = Run::new(false, false)
        .execute(false, &server.connect().await)
        .await;
    assert!(
        result.is_err(),
        "routed provider dispatched without approved preparation"
    );
    let error = result.unwrap_err().to_string();
    assert!(error.contains("routed scene requires approved preparation"));
    assert!(server.calls("test_agent").is_empty());
    assert!(server.calls("get_scene_context").is_empty());
}

#[tokio::test]
async fn scene_handoff_guarded_pull_rejects_server_without_advertised_support() {
    let run = Run::new(false, false);
    let mut server = scene_handoff_fixture(true, 1);
    server.advertise_guarded_prepare = false;
    let result = run.execute(false, &server.connect().await).await;
    assert!(
        result.is_err(),
        "routed writer dispatched against an MCP server that ignores the guard"
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("guarded prepare_scene")
    );
    assert!(server.calls("test_agent").is_empty());
}

#[tokio::test]
async fn scene_handoff_guarded_pull_refuses_pre_upgrade_continuation() {
    let run = Run::new(false, false);
    let mut server = scene_handoff_fixture(true, 1);
    server.interrupt = true;
    let error = run
        .execute(false, &server.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture continuation interrupted"));

    // A partial generation saved by a previous release has no guarded request.
    let mut state = run.state();
    let store = ArtifactStore::for_state(&run.state_path, &state);
    let mut artifact = run.artifact();
    artifact.prompt =
        format!("{PULL_JSON_OPENING}\nScene manifest:\n{{\"project_id\": \"project:test\"}}\n\n");
    store.save_json(&run.artifact_path(), &artifact).unwrap();
    state.save_with_artifacts(&run.state_path, &store).unwrap();

    let resumed = scene_handoff_fixture(true, 1);
    let result = run.execute(false, &resumed.connect().await).await;
    assert!(
        result.is_err(),
        "continued a pre-upgrade unguarded scene pull"
    );
    assert!(
        result
            .unwrap_err()
            .to_string()
            .contains("restart this unfinished scene")
    );
    assert!(resumed.calls("test_agent").is_empty());
    assert!(resumed.calls("continue_generation").is_empty());
    assert!(resumed.calls("save_scene_draft").is_empty());
}

#[tokio::test]
async fn guarded_writer_refusal_reprepares_on_next_execution() {
    let run = Run::new(false, false);
    let mut outdated = scene_handoff_fixture(true, 1);
    outdated.current_guard_token = Some("revision:2");
    let error = run
        .execute(false, &outdated.connect().await)
        .await
        .unwrap_err();
    assert_eq!(outdated.calls("prepare_scene").len(), 1);
    assert_eq!(outdated.calls("test_agent").len(), 1);
    assert!(outdated.calls("continue_generation").is_empty());
    assert!(outdated.calls("save_scene_draft").is_empty());
    let refused = run.artifact();
    assert_eq!(
        refused.generation_id.as_deref(),
        Some("model_generation:guard-test")
    );
    assert!(refused.package.is_none());
    assert_eq!(run.state().chapters[0].scenes[0].phase, ScenePhase::Pending);
    let refused_prompt = scene_handoff_prompt(&outdated);
    assert_eq!(
        scene_handoff_manifest(&refused_prompt)["context_revision_token"],
        "revision:1"
    );

    let unavailable = DraftFixture::new(true, serde_json::Value::Null);
    let result = run.execute(false, &unavailable.connect().await).await;
    assert!(result.is_err());
    assert_eq!(unavailable.calls("prepare_scene").len(), 1);
    assert!(unavailable.calls("test_agent").is_empty());
    assert!(unavailable.calls("continue_generation").is_empty());
    assert!(unavailable.calls("save_scene_draft").is_empty());

    let mut current = scene_handoff_fixture(true, 1);
    let prepared = current.prepared_context.as_mut().unwrap();
    prepared["context_revision_token"] = serde_json::json!("revision:2");
    prepared["preparation_id"] = serde_json::json!("prep:updated");
    prepared["dependency_tokens"]["plan_revision_hash"] = serde_json::json!("plan:2");
    current.current_guard_token = Some("revision:2");
    let retry = run.execute(false, &current.connect().await).await;
    assert!(
        retry.is_ok(),
        "retry did not obtain a fresh approval: {retry:#?}"
    );
    assert_eq!(current.calls("prepare_scene").len(), 1);
    assert_eq!(current.calls("test_agent").len(), 1);
    assert!(current.calls("continue_generation").is_empty());
    assert_eq!(current.calls("save_scene_draft").len(), 1);
    let refreshed_prompt = scene_handoff_prompt(&current);
    assert_eq!(
        scene_handoff_manifest(&refreshed_prompt)["context_revision_token"],
        "revision:2"
    );
    assert_ne!(refused_prompt, refreshed_prompt);
    assert!(
        error.to_string().contains("retry for fresh context"),
        "{error:#}"
    );
}

#[tokio::test]
async fn guarded_writer_revision_recovers_after_transient_refusal() {
    let run = Run::new(true, false);
    let mut refused = fixture(true);
    refused.current_guard_token = Some("revision:2");
    let error = run
        .execute(true, &refused.connect().await)
        .await
        .unwrap_err();
    assert!(refused.calls("save_scene_draft").is_empty());

    let current = fixture(true);
    run.execute(true, &current.connect().await).await.unwrap();
    assert_eq!(current.calls("prepare_scene").len(), 1);
    assert_eq!(current.calls("test_agent").len(), 1);
    assert_eq!(current.calls("save_scene_draft").len(), 1);
    assert!(
        error.to_string().contains("retry for fresh context"),
        "{error:#}"
    );
}

#[tokio::test]
async fn guarded_writer_invalid_reply_preserves_approval_for_retry() {
    let run = Run::new(false, false);
    let mut initial = scene_handoff_fixture(true, 1);
    initial.routed_reply =
        Some(r#"{"error":"approved scene context is unavailable","extra":true}"#);
    let error = run
        .execute(false, &initial.connect().await)
        .await
        .unwrap_err();
    assert!(
        error.to_string().contains("not valid scene JSON"),
        "{error:#}"
    );
    let prompt = scene_handoff_prompt(&initial);
    assert_eq!(run.artifact().prompt, prompt);
    assert!(run.artifact().completion_fragments.is_empty());
    assert!(initial.calls("save_scene_draft").is_empty());

    let retry = scene_handoff_fixture(true, 1);
    run.execute(false, &retry.connect().await).await.unwrap();
    assert!(retry.calls("prepare_scene").is_empty());
    assert_eq!(scene_handoff_prompt(&retry), prompt);
    assert_eq!(retry.calls("save_scene_draft").len(), 1);
}

#[tokio::test]
async fn guarded_writer_interrupted_reply_continues_with_exact_approval() {
    let run = Run::new(false, false);
    let mut initial = scene_handoff_fixture(true, 1);
    initial.interrupt = true;
    let error = run
        .execute(false, &initial.connect().await)
        .await
        .unwrap_err();
    assert!(format!("{error:#}").contains("fixture continuation interrupted"));
    let prompt = run.artifact().prompt;

    let retry = scene_handoff_fixture(true, 1);
    run.execute(false, &retry.connect().await).await.unwrap();
    assert!(retry.calls("prepare_scene").is_empty());
    assert!(retry.calls("test_agent").is_empty());
    assert_eq!(
        retry.calls("continue_generation")[0]["original_prompt"],
        prompt
    );
    assert_eq!(retry.calls("save_scene_draft").len(), 1);
}

#[tokio::test]
async fn guarded_writer_instruction_supersedes_standalone_workflow() {
    let server = scene_handoff_fixture(true, 8);
    scene_handoff_dispatch(&server, false, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(prompt.contains("bible://skills/scene-writer"));
    assert!(
        prompt.contains("workflow steps are superseded by the guarded request"),
        "{prompt}"
    );
}

fn handoff_native_packet(placement: Option<(u32, bool)>) -> serde_json::Value {
    use serde_json::json;
    let source =
        json!({"branch_id":"branch:main","source_id":"plan:1:1:8","revision_hash":"plan:2"});
    json!({
        "schema_version":"drafting_packet_v1","packet_id":"prep:fixture",
        "project_id":"project:test","branch_id":"branch:main",
        "canon_snapshot_hash":"canon:1","plan_revision":"plan:2","source_versions":[source],
        "scene_card":{
            "source":source,
            "pov":{"character_id":"character:dave","display_name":"Dave","person":"third","tense":"past","source":source},
            "goal":"Read the ledger.","opposition":"","turn":"","intended_outcome":"",
            "value_shift":{"axis":"","before":"","after":""},"emotion":{"entry":"","exit":""},
            "chapter":{"book_number":1,"number":1,"scene_index":8,
                "planned_scene_count":placement.map(|(count, _)| count),
                "is_closer":placement.is_some_and(|(_, closer)| closer)},
            "target_words":{"min":800,"preferred":1500,"max":3000},
            "location":{"id":"location:vegas-strip","name":"Pier"},"story_clock":"","rating":"mature",
            "participants":[],"required_beats":[],"promises_due":[],"prohibited_outcomes":[]
        },
        "hard_constraints":[],
        "continuity":spindle_core::drafting::PacketContinuity::default(),
        "voice":spindle_core::drafting::PacketVoice::default(),
        "editorial_memory":spindle_core::drafting::EditorialMemory::default(),
        "craft_rubric":{"version":"1","text":""},
        "research_evidence":[]
    })
}

#[tokio::test]
async fn prepared_closing_placement_controls_all_writer_routes() {
    use serde_json::json;

    for (pull, decoupled) in [(false, true), (false, false), (true, false)] {
        for (closer, orders, count) in [(false, [2, 8], 3), (true, [8, 11], 1)] {
            let mut server = scene_handoff_fixture(pull, 8);
            server.briefing_plan = Some(json!({
                "synopsis":"Earlier plan",
                "scenes":orders.map(|order| json!({
                    "scene_order":order,"summary":"Earlier summary","purpose":"Earlier purpose"
                }))
            }));
            let prepared = server.prepared_context.as_mut().unwrap();
            prepared["drafting_packet_v1"] = handoff_native_packet(Some((count, closer)));
            prepared["dependency_tokens"]["plan_revision_hash"] = json!("plan:2");
            prepared["context_revision_token"] = json!("revision:2");

            scene_handoff_dispatch(&server, decoupled, 8, "character:dave")
                .await
                .unwrap();
            let prompt = scene_handoff_prompt(&server);
            assert_eq!(
                prompt.contains("At the chapter close, follow ending directions"),
                closer,
                "pull={pull}, decoupled={decoupled}, prepared closer={closer}"
            );
            if decoupled {
                assert_eq!(prompt.contains(" (chapter closer)"), closer);
                assert!(prompt.contains(&format!("Planned scenes in chapter: {count}")));
                let label = if closer {
                    "Planned beats for the closing scene"
                } else {
                    "Beats to turn on"
                };
                assert!(prompt.contains(&format!("{label}: {OFFER_TO_HELP}")));
            } else {
                let manifest = scene_handoff_manifest(&prompt);
                assert_eq!(manifest["is_chapter_closer"], closer);
                if pull {
                    assert!(manifest["chapter_scene_orders"].is_null());
                    assert_eq!(manifest["context_revision_token"], "revision:2");
                    assert!(prompt.contains("Use is_chapter_closer for chapter placement"));
                } else {
                    assert!(prompt.contains(OFFER_TO_HELP));
                }
            }
        }
    }
}

#[tokio::test]
async fn prepared_closing_placement_keeps_legacy_fallback_when_unavailable() {
    for (pull, decoupled) in [(false, true), (false, false), (true, false)] {
        for packet in [serde_json::Value::Null, handoff_native_packet(None)] {
            let mut server = scene_handoff_fixture(pull, 8);
            server.prepared_context.as_mut().unwrap()["drafting_packet_v1"] = packet;
            scene_handoff_dispatch(&server, decoupled, 8, "character:dave")
                .await
                .unwrap();
            let prompt = scene_handoff_prompt(&server);
            assert!(prompt.contains("At the chapter close, follow ending directions"));
            if pull {
                assert_eq!(
                    scene_handoff_manifest(&prompt)["chapter_scene_orders"],
                    serde_json::json!([2, 8])
                );
            }
        }
    }
}

const SCOPED_SYNOPSIS: &str = "The masked ball hinges on a debt.";
const SCOPED_SUMMARY: &str = "Inez recognizes who signed the receipt.";
const SCOPED_PURPOSE: &str = "Let the clue cost her a friendship.";
const SCOPED_BEAT: &str = "Inez trades the receipt for silence.";

fn scoped_briefing_plan(target_rating: &str, other_rating: &str) -> serde_json::Value {
    serde_json::json!({
        "synopsis": SCOPED_SYNOPSIS,
        "scenes": [{
            "scene_order": 1, "content_rating": target_rating, "summary": SCOPED_SUMMARY,
            "purpose": SCOPED_PURPOSE, "beat_structure": [SCOPED_BEAT]
        }, {
            "scene_order": 5, "content_rating": other_rating, "summary": "Next scene",
            "purpose": "Pay off the clue"
        }]
    })
}

#[tokio::test]
async fn prepared_turn_scope_does_not_restore_omitted_explicit_plan_in_general_revision() {
    use serde_json::json;
    for (pull, decoupled) in [(false, false), (false, true), (true, false)] {
        let run = Run::new(true, decoupled);
        let mut state = run.state();
        state.chapters[0].synopsis = SCOPED_SYNOPSIS.into();
        state.chapters[0].scenes[0].content_rating = ContentRating::General;
        state.save(&run.state_path).unwrap();

        let mut server = scene_handoff_fixture(pull, 1);
        server.source_rating = "General";
        server.source_text = Some(INCUMBENT);
        server.echo_prepare_request = true;
        server.briefing_plan = Some(scoped_briefing_plan("explicit", "general"));
        let purpose = &mut server.prepared_context.as_mut().unwrap()["scene_purpose"];
        purpose["content_rating"] = json!("general");
        purpose.as_object_mut().unwrap().remove("scene_summary");
        purpose.as_object_mut().unwrap().remove("planned_purpose");
        purpose["expected_beats"] = json!([]);

        run.execute(true, &server.connect().await).await.unwrap();
        let prompt = scene_handoff_prompt(&server);
        assert!(prompt.contains(INCUMBENT));
        for withheld in [SCOPED_SYNOPSIS, SCOPED_SUMMARY, SCOPED_PURPOSE, SCOPED_BEAT] {
            assert!(
                !prompt.contains(withheld),
                "pull={pull}, decoupled={decoupled}: {withheld}"
            );
        }
        assert_eq!(server.calls("prepare_scene")[0]["intent"], "revise");
        assert!(server.calls("research_pack_for_scene")[0]["scene_summary"].is_null());
        if pull {
            let manifest = scene_handoff_manifest(&prompt);
            let request = &manifest["prepare_scene_request"];
            assert_eq!(request["intent"], "revise");
            assert_eq!(request["approved_context"]["max_content_rating"], "general");
            assert!(prompt.contains("Leave absent planning fields unset"));
        }
    }
}

#[tokio::test]
async fn prepared_turn_scope_delivers_explicit_draft_plan_without_earlier_briefing() {
    use serde_json::json;
    for (pull, decoupled) in [(false, false), (false, true), (true, false)] {
        let run = Run::new(false, decoupled);
        let mut state = run.state();
        state.chapters[0].synopsis = "STALE MANIFEST SYNOPSIS".into();
        state.chapters[0].scenes[0].content_rating = ContentRating::Explicit;
        state.save(&run.state_path).unwrap();

        let mut server = scene_handoff_fixture(pull, 1);
        server.briefing_plan = Some(json!({
            "synopsis":"STALE BRIEFING SYNOPSIS",
            "scenes":[{"scene_order":1, "summary":"STALE BRIEFING SUMMARY",
                "purpose":"STALE BRIEFING PURPOSE", "beat_structure":["STALE BRIEFING BEAT"]}]
        }));
        let purpose = &mut server.prepared_context.as_mut().unwrap()["scene_purpose"];
        purpose["chapter_synopsis"] = json!(SCOPED_SYNOPSIS);
        purpose["scene_summary"] = json!(SCOPED_SUMMARY);
        purpose["planned_purpose"] = json!(SCOPED_PURPOSE);
        purpose["expected_beats"] = json!([SCOPED_BEAT]);
        purpose["content_rating"] = json!("explicit");

        run.execute(false, &server.connect().await).await.unwrap();
        let prompt = scene_handoff_prompt(&server);
        assert!(!prompt.contains("STALE"));
        assert!(prompt.contains(SCOPED_SYNOPSIS));
        assert_eq!(
            server.calls("research_pack_for_scene")[0]["scene_summary"],
            SCOPED_SUMMARY
        );
        if pull {
            let manifest = scene_handoff_manifest(&prompt);
            let request = &manifest["prepare_scene_request"];
            assert_eq!(request["intent"], "draft");
            assert_eq!(
                request["approved_context"]["max_content_rating"],
                "explicit"
            );
            assert!(prompt.contains("scene_purpose.expected_beats and planned_purpose"));
        } else {
            for delivered in [SCOPED_SUMMARY, SCOPED_PURPOSE, SCOPED_BEAT] {
                assert!(
                    prompt.contains(delivered),
                    "decoupled={decoupled}: {delivered}"
                );
            }
        }
    }
}

#[tokio::test]
async fn prepared_turn_scope_legacy_routes_keep_only_cleared_planning_text() {
    for decoupled in [false, true] {
        for (target, other) in [
            ("explicit", "general"),
            ("general", "explicit"),
            ("general", "general"),
        ] {
            let run = Run::new(false, decoupled);
            let mut state = run.state();
            state.chapters[0].synopsis = SCOPED_SYNOPSIS.into();
            state.chapters[0].scenes[0].content_rating = ContentRating::General;
            state.save(&run.state_path).unwrap();

            let mut server = legacy_fixture(false);
            server.source_rating = "General";
            server.briefing_plan = Some(scoped_briefing_plan(target, other));
            run.execute(false, &server.connect().await).await.unwrap();
            let prompt = scene_handoff_prompt(&server);
            for marker in [SCOPED_SUMMARY, SCOPED_PURPOSE, SCOPED_BEAT] {
                assert_eq!(
                    prompt.contains(marker),
                    target == "general",
                    "decoupled={decoupled}, target={target}: {marker}"
                );
            }
            assert_eq!(
                prompt.contains(SCOPED_SYNOPSIS),
                target == "general" && other == "general"
            );
            assert_eq!(server.calls("get_scene_context").len(), 1);
            let query = &server.calls("research_pack_for_scene")[0]["scene_summary"];
            if target == "general" {
                assert_eq!(query, SCOPED_SUMMARY);
            } else {
                assert!(query.is_null());
            }
        }
    }
}

#[tokio::test]
async fn prepared_turn_scope_host_routes_reject_wrong_intent() {
    for decoupled in [false, true] {
        let run = Run::new(true, decoupled);
        let server = scene_handoff_fixture(false, 1);
        let error = run
            .execute(true, &server.connect().await)
            .await
            .unwrap_err();
        assert!(error.to_string().contains("requested intent"), "{error:#}");
        assert!(server.calls("test_agent").is_empty());
        assert!(server.calls("save_scene_draft").is_empty());
    }
}

#[tokio::test]
async fn chapter_placement_after_a_retry_supersedes_the_old_briefing_without_a_packet() {
    use serde_json::json;

    let mut stale_routes = Vec::new();
    for (pull, decoupled, route) in [
        (true, false, "routed MCP retry"),
        (false, false, "host JSON"),
        (false, true, "decoupled prose"),
    ] {
        let run = Run::new(true, decoupled);
        let mut state = run.state();
        state.chapters[0].scenes[0].content_rating = ContentRating::General;
        state.save(&run.state_path).unwrap();

        let mut server = scene_handoff_fixture(pull, 1);
        server.source_rating = "General";
        server.source_text = Some(INCUMBENT);
        server.echo_prepare_request = true;
        server.briefing_plan = Some(json!({
            "synopsis": SCOPED_SYNOPSIS,
            "scenes": [{"scene_order": 1, "content_rating": "explicit",
                "summary": SCOPED_SUMMARY, "purpose": SCOPED_PURPOSE,
                "beat_structure": [SCOPED_BEAT]}]
        }));
        if pull {
            let mut old_server = server.clone();
            old_server.current_guard_token = Some("revision:2");
            let old = old_server.prepared_context.as_mut().unwrap();
            old["scene_purpose"]["content_rating"] = json!("general");
            old["drafting_packet_v1"] = handoff_native_packet(Some((1, true)));
            let error = run
                .execute(true, &old_server.connect().await)
                .await
                .unwrap_err();
            assert!(
                error.to_string().contains("retry for fresh context"),
                "{error:#}"
            );
            assert!(old_server.calls("save_scene_draft").is_empty());
            assert!(scene_handoff_prompt(&old_server).contains("At the chapter close"));
        }

        // Same old briefing, but the effective plan has appended a scene. The
        // fresh prep intentionally omits its packet because its POV was not loaded.
        let prepared = server.prepared_context.as_mut().unwrap();
        prepared["context_revision_token"] = json!("revision:2");
        prepared["preparation_id"] = json!("prep:revised");
        prepared["dependency_tokens"]["plan_revision_hash"] = json!("plan:2");
        prepared["drafting_packet_v1"] = json!(null);
        prepared["coverage"]["unavailable_passes"] = json!([
            {"pass": "drafting_packet_v1",
                "reason": "assigned POV character:inez has no character context for this scene"},
            {"pass": "planned_guidance",
                "reason": "Some planned guidance exceeds this scene's content rating."}
        ]);
        let purpose = prepared["scene_purpose"].as_object_mut().unwrap();
        purpose.insert(
            "chapter_placement".into(),
            json!({
                "planned_scene_count": 2, "is_closer": false
            }),
        );
        purpose.remove("scene_summary");
        purpose.remove("planned_purpose");
        purpose.remove("chapter_synopsis");
        purpose.insert("expected_beats".into(), json!([]));
        purpose.insert("content_rating".into(), json!("general"));
        server.current_guard_token = pull.then_some("revision:2");

        let earlier_calls = server.calls("test_agent").len();
        run.execute(true, &server.connect().await).await.unwrap();
        let calls = server.calls("test_agent");
        let prompt = calls[earlier_calls]["test_prompt"].as_str().unwrap();
        for marker in [SCOPED_SUMMARY, SCOPED_PURPOSE, SCOPED_BEAT, SCOPED_SYNOPSIS] {
            assert!(
                !prompt.contains(marker),
                "{route} restored withheld text [{marker}]"
            );
        }
        assert!(prompt.contains(INCUMBENT));
        if pull {
            let manifest = scene_handoff_manifest(prompt);
            assert_eq!(manifest["context_revision_token"], "revision:2");
            assert_eq!(
                manifest["prepare_scene_request"]["approved_context"]["max_content_rating"],
                "general"
            );
        }
        assert_eq!(server.calls("save_scene_draft").len(), 1);
        if prompt.contains("At the chapter close") {
            stale_routes.push(route);
        }
    }
    assert!(
        stale_routes.is_empty(),
        "fresh General revision approved after the plan gained a later scene inherited stale closer in {stale_routes:?}"
    );
}

#[tokio::test]
async fn host_json_keeps_craft_and_leaves_the_standalone_workflow_out() {
    let installed = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../skills/scene-writer/SKILL.md"
    ));
    let historical = "## Step 1: Prepare Context\n\nCall `get_scene_context`.\n\n\
        ## Step 2: Enforce Canon, Voice, and Constraints\n\nRespect every speaker’s voice.\n\n\
        ## Step 3: Plan Beats and Draft Prose\n\nOutline beats with `plan_chapter`.\n\n\
        ## Step 4: Content Rating and Provenance\n\nCall `commit_scene` once.";
    for (skill, evidence) in [
        (installed, "quiet or open endings"),
        (historical, "Respect every speaker’s voice."),
    ] {
        let mut server = scene_handoff_fixture(false, 8);
        server.writer_skill = skill;
        scene_handoff_dispatch(&server, false, 8, "character:dave")
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        assert!(prompt.contains("Return valid JSON only"));
        assert!(prompt.contains(OFFER_TO_HELP));
        let (_, guidance) = prompt.split_once("Scene-writer skill guidance:\n").unwrap();
        assert!(guidance.contains(evidence), "{guidance}");
        for tool in [
            "commit_scene",
            "save_voice_anchor",
            "plan_chapter",
            "annotate_scene_beats",
            "get_scene_context",
            "record_knowledge",
            "check_consistency",
            "prepare_scene",
        ] {
            assert!(!guidance.contains(tool), "host received standalone {tool}");
        }
        assert!(prompt.contains("Leave all saves to the host"));
    }
}

#[tokio::test]
async fn guarded_writer_returns_the_requested_draft_and_skips_standalone_tool_calls() {
    let server = scene_handoff_fixture(true, 8);
    scene_handoff_dispatch(&server, false, 8, "character:dave")
        .await
        .unwrap();
    let prompt = scene_handoff_prompt(&server);
    assert!(prompt.contains("Leave all saves to the host"));
    assert!(prompt.contains("Use only the craft guidance"));
    assert!(prompt.contains("prepare_scene_request exactly"));
    assert!(prompt.contains("research_pack_for_scene"));
}

#[test]
fn standalone_workflow_stays_out_of_windows_markdown_resources() {
    let skill = include_str!(concat!(
        env!("CARGO_MANIFEST_DIR"),
        "/../../skills/scene-writer/SKILL.md"
    ));
    let lf = skill.replace("\r\n", "\n");
    let windows = lf.replace('\n', "\r\n");
    let guidance = hosted_scene_writer_guidance(&windows);
    assert!(guidance.contains("quiet or open endings"));
    assert!(!guidance.contains("commit_scene"));
    assert_eq!(guidance, hosted_scene_writer_guidance(&lf));
}

#[tokio::test]
async fn chapter_placement_promotes_a_quiet_closer_without_the_packet() {
    use serde_json::json;
    for (pull, decoupled) in [(true, false), (false, false), (false, true)] {
        let mut server = scene_handoff_fixture(pull, 8);
        server.briefing_plan = Some(json!({
            "synopsis": "Obsolete briefing.",
            "scenes": [{"scene_order":8,"summary":"Obsolete scene","purpose":"Obsolete purpose"},
                {"scene_order":13,"summary":"Obsolete later scene","purpose":"Obsolete close"}]
        }));
        let prepared = server.prepared_context.as_mut().unwrap();
        prepared["drafting_packet_v1"] = json!(null);
        prepared["scene_purpose"]["chapter_placement"] = json!({
            "planned_scene_count":2,"is_closer":true
        });
        prepared["context_revision_token"] = json!("revision:promoted");
        prepared["coverage"]["unavailable_passes"] = json!([
            {"pass":"drafting_packet_v1","reason":"assigned POV has no character context"}
        ]);
        prepared["scene_purpose"]["pov_character_id"] = json!("character:inez");
        scene_handoff_dispatch(&server, decoupled, 8, "character:inez")
            .await
            .unwrap();
        let prompt = scene_handoff_prompt(&server);
        assert!(prompt.contains("At the chapter close, follow ending directions"));
        assert!(prompt.contains("character:inez"));
        assert!(!prompt.contains("Obsolete"));
        if decoupled {
            assert!(prompt.contains("Planned scenes in chapter: 2"));
            assert!(prompt.contains(&format!(
                "Planned beats for the closing scene: {OFFER_TO_HELP}"
            )));
        } else {
            let manifest = scene_handoff_manifest(&prompt);
            assert_eq!(manifest["is_chapter_closer"], true);
            if pull {
                assert_eq!(manifest["context_revision_token"], "revision:promoted");
                assert!(manifest["chapter_scene_orders"].is_null());
                assert!(prompt.contains("Use is_chapter_closer for chapter placement"));
            } else {
                assert!(prompt.contains(OFFER_TO_HELP));
            }
        }
    }
}

#[tokio::test]
async fn chapter_placement_after_clearing_the_plan_uses_run_order_instead_of_a_stale_briefing() {
    use serde_json::json;
    let mut stale = Vec::new();
    for (pull, decoupled) in [(true, false), (false, false), (false, true)] {
        for order in [2, 8] {
            let mut server = scene_handoff_fixture(pull, order);
            server.briefing_plan = Some(json!({
                "synopsis": "Obsolete briefing.",
                "scenes": [{"scene_order":2,"summary":"Obsolete scene","purpose":"Obsolete close"}]
            }));
            let prepared = server.prepared_context.as_mut().unwrap();
            prepared["drafting_packet_v1"] = json!(null);
            prepared["context_revision_token"] = json!("revision:cleared");
            prepared["dependency_tokens"]["plan_revision_hash"] = json!("plan:cleared");
            prepared["coverage"]["unavailable_passes"] = json!([
                {"pass":"drafting_packet_v1","reason":"assigned POV has no character context"}
            ]);
            let purpose = prepared["scene_purpose"].as_object_mut().unwrap();
            purpose.insert("pov_character_id".into(), json!("character:inez"));
            purpose.insert(
                "chapter_placement".into(),
                json!({"planned_scene_count":0,"is_closer":false}),
            );
            purpose.remove("planned_purpose");
            purpose.remove("scene_summary");
            purpose.insert("expected_beats".into(), json!([]));
            scene_handoff_dispatch(&server, decoupled, order, "character:inez")
                .await
                .unwrap();
            let prompt = scene_handoff_prompt(&server);
            assert!(!prompt.contains("Obsolete"));
            let closes = prompt.contains("At the chapter close, follow ending directions");
            if closes != (order == 8) {
                stale.push((pull, decoupled, order));
            }
            if decoupled {
                assert!(prompt.contains("Planned scenes in chapter: 2"));
            } else if pull {
                let manifest = scene_handoff_manifest(&prompt);
                assert!(
                    !manifest["chapter_scene_orders"].is_array()
                        || manifest["chapter_scene_orders"] == json!([2, 8])
                );
            }
        }
    }
    assert!(
        stale.is_empty(),
        "wrong chapter close for (pull, decoupled, scene): {stale:?}"
    );
}
