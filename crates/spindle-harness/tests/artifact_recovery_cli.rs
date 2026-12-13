use std::fs;
use std::path::{Path, PathBuf};
use std::process::{Command, Output};

use serde_json::{Value, json};
use spindle_harness::artifacts::{ArtifactStore, new_artifact_run_id, write_json_atomic};
use spindle_harness::state::{CheckpointRecord, CheckpointStatus, HarnessSeed, HarnessState};

struct Workspace(PathBuf);

impl Workspace {
    fn new() -> Self {
        let root = std::env::temp_dir().join(new_artifact_run_id().replace(':', "-"));
        fs::create_dir(&root).unwrap();
        Self(root)
    }
}

impl Drop for Workspace {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn new_state(book: i32, branch: &str) -> HarnessState {
    let seed: HarnessSeed = serde_json::from_value(json!({
        "project_id": "project:local", "book_number": book,
        "range": {"start_chapter": 1, "end_chapter": 1}, "checkpoint_interval": 1,
        "editorial_directives": [], "chapters": []
    }))
    .unwrap();
    HarnessState::from_seed(seed, branch.to_owned())
}

fn record(savepoint: &str, relative: String) -> CheckpointRecord {
    CheckpointRecord {
        start_chapter: 1,
        end_chapter: 1,
        save_point_id: savepoint.to_owned(),
        status: CheckpointStatus::PendingReview,
        report_artifact_path: Some(relative),
        auto_outcome: None,
        pending_manual_scene_ids: Vec::new(),
    }
}

fn report(state: &HarnessState, savepoint: &str, marker: &str) -> Value {
    json!({
        "version": 1, "start_chapter": 1, "end_chapter": 1,
        "save_point": {"save_point_id": savepoint, "branch_id": state.active_branch_id},
        "consistency": {"marker": marker}, "pacing_overview": null,
        "chapter_summaries": null, "narrative_promises": null
    })
}

fn publish_report(
    state: &mut HarnessState,
    path: &Path,
    savepoint: &str,
    marker: &str,
) -> (String, PathBuf) {
    let store = ArtifactStore::for_state(path, state);
    let slot = ArtifactStore::checkpoint_relative_path(1, 1);
    store
        .save_json(&slot, &report(state, savepoint, marker))
        .unwrap();
    let relative = store.published_path(&slot).unwrap();
    state
        .checkpoint_history
        .push(record(savepoint, relative.clone()));
    state.save(path).unwrap();
    (relative.clone(), store.root().join(relative))
}

fn cli_review(path: &Path) -> Output {
    Command::new(env!("CARGO_BIN_EXE_spindle-harness"))
        .args(["review-checkpoint", "--state"])
        .arg(path)
        .args([
            "--start-chapter",
            "1",
            "--end-chapter",
            "1",
            "--directive",
            "operator accepted",
        ])
        .output()
        .unwrap()
}

#[test]
fn standalone_cli_validates_checkpoint_owner_and_keeps_independent_state() {
    let workspace = Workspace::new();
    let first_path = workspace.0.join("first.json");
    let second_path = workspace.0.join("second.json");
    let mut first = new_state(1, "branch:main");
    let mut second = new_state(2, "branch:alternate");
    assert_ne!(first.artifacts_dir, second.artifacts_dir);
    let (first_relative, first_report) =
        publish_report(&mut first, &first_path, "save:shared", "first report");
    let (second_relative, second_report) =
        publish_report(&mut second, &second_path, "save:shared", "second report");
    let old = fs::read(&first_report).unwrap();
    let other = fs::read(&second_report).unwrap();
    let copied_path = ArtifactStore::for_state(&first_path, &first)
        .root()
        .join(&second_relative);
    fs::copy(&second_report, copied_path).unwrap();
    first.checkpoint_history[0].report_artifact_path = Some(second_relative);
    first.save(&first_path).unwrap();

    let refused = cli_review(&first_path);
    assert!(!refused.status.success(), "foreign checkpoint was approved");
    assert!(String::from_utf8_lossy(&refused.stderr).contains("artifact identity does not match"));
    assert_eq!(
        HarnessState::load(&first_path).unwrap().checkpoint_history[0].status,
        CheckpointStatus::PendingReview
    );
    assert_eq!(fs::read(&first_report).unwrap(), old);
    assert_eq!(fs::read(&second_report).unwrap(), other);

    first.checkpoint_history[0].report_artifact_path = Some(first_relative);
    first.save(&first_path).unwrap();
    for path in [&first_path, &second_path] {
        let approved = cli_review(path);
        assert!(
            approved.status.success(),
            "{}",
            String::from_utf8_lossy(&approved.stderr)
        );
        let reopened = HarnessState::load(path).unwrap();
        assert_eq!(
            reopened.checkpoint_history[0].status,
            CheckpointStatus::Reviewed
        );
        assert!(
            reopened
                .editorial_directives
                .iter()
                .any(|directive| directive.contains("operator accepted"))
        );
    }
}

#[test]
fn standalone_cli_reads_legacy_state_relative_checkpoint_with_matching_save_point() {
    let workspace = Workspace::new();
    let state_path = workspace.0.join("run-state.json");
    let mut state = new_state(1, "branch:legacy");
    state.artifact_run_id = None;
    state.artifacts_dir = "historical/recovery".to_owned();
    let relative = ArtifactStore::checkpoint_relative_path(1, 1);
    let legacy = workspace.0.join(&state.artifacts_dir).join(&relative);
    state
        .checkpoint_history
        .push(record("save:legacy", relative));
    write_json_atomic(&state_path, &state).unwrap();
    write_json_atomic(&legacy, &report(&state, "save:legacy", "older run")).unwrap();
    let raw = fs::read(&legacy).unwrap();

    let approved = cli_review(&state_path);
    assert!(
        approved.status.success(),
        "{}",
        String::from_utf8_lossy(&approved.stderr)
    );
    assert_eq!(
        HarnessState::load(&state_path).unwrap().checkpoint_history[0].status,
        CheckpointStatus::Reviewed
    );
    assert_eq!(fs::read(legacy).unwrap(), raw);
}

#[test]
fn standalone_pending_draft_does_not_reuse_an_unselected_legacy_file() {
    let workspace = Workspace::new();
    let path = workspace.0.join("legacy-state.json");
    let mut state = new_state(1, "branch:legacy");
    state.artifact_run_id = None;
    state.artifacts_dir = "historical/recovery".to_owned();
    write_json_atomic(&path, &state).unwrap();
    let store = ArtifactStore::for_state(&path, &state);
    let slot = ArtifactStore::scene_relative_path(1, 1);
    let ambiguous = store.root().join(&slot);
    let legacy = json!({"chapter_number": 1, "scene_order": 1, "prose": "Original, unverified legacy prose"});
    write_json_atomic(&ambiguous, &legacy).unwrap();
    assert_eq!(store.load_optional_json::<Value>(&slot).unwrap(), None);
    let fresh =
        json!({"chapter_number": 1, "scene_order": 1, "prose": "A deliberately fresh start"});
    store.save_json(&slot, &fresh).unwrap();
    let selected = store.published_path(&slot).unwrap();
    assert_ne!(store.root().join(&selected), ambiguous);
    assert_eq!(
        store.load_json::<Value>(&selected).unwrap()["prose"],
        fresh["prose"]
    );
    assert_eq!(
        serde_json::from_slice::<Value>(&fs::read(ambiguous).unwrap()).unwrap(),
        legacy
    );
    state.save(&path).unwrap();
    let relocated = workspace.0.join("relocated-state.json");
    fs::rename(&path, &relocated).unwrap();
    let moved = HarnessState::load(&relocated).unwrap();
    let reopened = ArtifactStore::for_state(&relocated, &moved);
    assert!(reopened.load_reader_notes(&selected).is_err());
    assert_eq!(
        reopened.load_json::<Value>(&selected).unwrap()["prose"],
        fresh["prose"]
    );
}

#[test]
fn standalone_can_manually_acknowledge_an_ambiguous_old_package() {
    let workspace = Workspace::new();
    let path = workspace.0.join("legacy-state.json");
    let slot = ArtifactStore::scene_relative_path(1, 1);
    let old = workspace.0.join("artifacts").join(&slot);
    write_json_atomic(&path, &json!({
        "project_id": "project:legacy", "active_branch_id": "branch:legacy", "book_number": 1,
        "artifacts_dir": "artifacts", "range": {"start_chapter": 1, "end_chapter": 1},
        "checkpoint_interval": 1, "last_checkpoint_end_chapter": 0,
        "chapters": [{"chapter_number": 1, "synopsis": "Opening", "planned": true, "status": "in_progress",
            "scenes": [{"scene_order": 1, "location_id": "location:hall", "content_rating": "general",
                "phase": "draft_saved", "scene_id": "scene:first", "scene_artifact_path": slot,
                "blocked_reason": "partial commit, manually acknowledged"}]}]
    })).unwrap();
    write_json_atomic(
        &old,
        &json!({"chapter_number": 1, "scene_order": 1,
        "package": {"full_text": "An ambiguous draft."}, "commit_output": {"partial": true}}),
    )
    .unwrap();
    let before = fs::read(&old).unwrap();
    let approval = Command::new(env!("CARGO_BIN_EXE_spindle-harness"))
        .args(["resolve-scene-block", "--state"])
        .arg(&path)
        .args([
            "--chapter-number",
            "1",
            "--scene-order",
            "1",
            "--target-phase",
            "changes-committed",
        ])
        .output()
        .unwrap();
    assert!(
        approval.status.success(),
        "{}",
        String::from_utf8_lossy(&approval.stderr)
    );
    let state = HarnessState::load(&path).unwrap();
    let scene = &state.chapters[0].scenes[0];
    assert_eq!(
        scene.phase,
        spindle_harness::state::ScenePhase::ChangesCommitted
    );
    assert_eq!(scene.scene_id.as_deref(), Some("scene:first"));
    assert!(scene.scene_artifact_path.is_none());
    assert!(scene.blocked_reason.is_none());
    assert_eq!(fs::read(old).unwrap(), before);
    let status = Command::new(env!("CARGO_BIN_EXE_spindle-harness"))
        .args(["status", "--state"])
        .arg(&path)
        .output()
        .unwrap();
    assert!(status.status.success());
    assert!(String::from_utf8_lossy(&status.stdout).contains("changes_committed"));
}

#[test]
fn same_run_stale_state_cannot_overwrite_a_newer_checkpoint() {
    let workspace = Workspace::new();
    let path = workspace.0.join("state.json");
    let mut initial = new_state(1, "branch:main");
    publish_report(&mut initial, &path, "save:current", "intact checkpoint");
    let mut stale = HarnessState::load(&path).unwrap();
    assert!(cli_review(&path).status.success());
    let latest = fs::read(&path).unwrap();
    stale.editorial_directives.push("older process".to_string());
    let rejected = stale.save(&path);
    assert!(
        rejected.is_err(),
        "a stale process overwrote the approved checkpoint"
    );
    assert_eq!(fs::read(&path).unwrap(), latest);
    assert_eq!(
        HarnessState::load(&path).unwrap().checkpoint_history[0].status,
        CheckpointStatus::Reviewed
    );
}

#[cfg(unix)]
#[test]
fn standalone_checkpoint_advances_under_a_search_only_ancestor() {
    use std::os::unix::fs::PermissionsExt;

    for mode in [0o755, 0o111] {
        let workspace = Workspace::new();
        let ancestor = workspace.0.join("established");
        let state_directory = ancestor.join("workspace");
        let state_path = state_directory.join("state.json");
        fs::create_dir_all(&state_directory).unwrap();
        let mut state = new_state(1, "branch:main");
        let (_, report_path) = publish_report(&mut state, &state_path, "save:one", "full report");
        let report_bytes = fs::read(&report_path).unwrap();

        fs::set_permissions(&ancestor, fs::Permissions::from_mode(mode)).unwrap();
        let approved = cli_review(&state_path);
        let reopened = HarnessState::load(&state_path);
        let retained = fs::read(&report_path);
        fs::set_permissions(&ancestor, fs::Permissions::from_mode(0o755)).unwrap();

        assert_eq!(
            reopened.unwrap().checkpoint_history[0].status,
            CheckpointStatus::Reviewed
        );
        assert_eq!(retained.unwrap(), report_bytes);
        assert!(
            approved.status.success(),
            "checkpoint advanced but CLI failed through ancestor mode {mode:o}: {}",
            String::from_utf8_lossy(&approved.stderr)
        );
    }
}
