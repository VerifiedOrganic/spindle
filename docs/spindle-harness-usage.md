[Spindle](../README.md) › [Docs](README.md) › Harness and console

# Harness and console

`spindle-harness` drives a batch of chapters from the command line. You
describe the batch in a seed file: the chapter range, each scene's cast,
location, and rating, and standing editorial directives. The harness turns the
seed into a state file you own and moves the batch one continuity-safe step at
a time: draft a scene, commit its continuity changes, annotate its beats,
summarize the chapter, and stop at regular checkpoints for review. Before every
step it reconciles the state file with what Spindle actually holds, and it
refuses to act when they disagree.

The [authoring supervisor](authoring-supervisor.md) runs the same step engine
inside `spindle-mcp` through the `authoring_*` tools (`authoring_prepare_run`,
`authoring_start_run`, `authoring_execute_next`, `authoring_status`), with run
state in SQLite. Use the supervisor for live drafting. Use the CLI to check a
batch plan against your book, inspect and verify a batch, review checkpoints
offline, unstick blocked scenes, and step the bookkeeping for scenes written
elsewhere. The
second half of this page covers running `spindle-mcp` over HTTP, the address
file Spindle uses to call itself back, and the `/console` operator page.

| If you want to | Go to |
|---|---|
| Know which steps the CLI can run | [What the CLI can run](#what-the-cli-can-run) |
| Check a batch plan against your book | [Step 2](#step-2-write-a-seed-file) and [Step 3](#step-3-initialize-the-batch) |
| See where a batch stands | [Step 4: Check status](#step-4-check-status) |
| Advance a batch one step at a time | [Step 5: Step through the batch](#step-5-step-through-the-batch) |
| Clear a checkpoint | [Step 6: Review the checkpoint](#step-6-review-the-checkpoint) |
| Reconcile the state file after edits elsewhere | [Step 7: Verify the state file](#step-7-verify-the-state-file) |
| Unstick a blocked scene | [Step 8: Resolve a blocked scene](#step-8-resolve-a-blocked-scene) |
| Look up a command or flag | [Command reference](#command-reference) |
| Run Spindle over HTTP | [HTTP mode and the address file](#http-mode-and-the-address-file) |
| Watch runs and decide queued changes in a browser | [The operator console](#the-operator-console) |

> [!NOTE]
> The output on this page comes from a fresh book workspace with two planned
> chapters and no model routes configured. The scene drafts and chapter
> summaries went in through `save_scene_draft` and `save_summary`, standing in
> for a writer, so the harness drafted nothing; every other step ran through
> the CLI. IDs are real, paths are shortened to neutral ones under `~`, and long
> output is trimmed with `...`.

## What the CLI can run

> [!IMPORTANT]
> The standalone CLI stops before a direct generation call. The harness sends drafting,
> revision, routed extraction, and chapter summaries through `test_agent`, and
> `spindle-mcp` refuses `test_agent` from every external client, whatever the
> profile, because it is one of the `OPERATOR_ONLY_TOOLS`. For live drafting,
> including `draft_mode = "decoupled_prose"` and explicit offload to Venice,
> start a supervisor run over the range (`authoring_start_run`, then
> `authoring_execute_next`). It keeps its own state in SQLite and runs the same
> step engine against its own loopback listener with a server-issued internal
> token, the only way past the `test_agent` refusal. A child server started
> over stdio refuses it too. See
> [Tool profiles](tool-profiles.md#operator-commands-stay-out).

The same restriction applies when you resume a partial response. The client
checks `test_agent`, `continue_generation` and `revise_generation` before
sending the prompt. It preserves the saved fragments on refusal. A completed
package can still be used. Mine and Replan are server operations that can run
their own rated model calls when the selected profile exposes those tools.

A standalone draft attempt shows the recovery command in the error message.

```text
$ spindle-harness resume --state batch-3.state.json --execute-one --writeback \
  --server-url http://127.0.0.1:8787/mcp
...
Next action: draft book scene 3.1
Error: draft generation failed on initial call

Caused by:
    this step needs a model call, which the standalone spindle-harness CLI cannot make: spindle-mcp serves the operator-only test_agent tool only to its own authoring supervisor. Draft, revise, and summarize through a supervisor run (authoring_start_run, then authoring_execute_next); see the "What the CLI can run" section of docs/spindle-harness-usage.md
```

By then the step has recorded the scene's artifact path and written the
prompt to the artifact, as any draft attempt does.

| Step | Tools it calls | From the CLI |
|---|---|---|
| Draft, revise, decoupled extraction | `test_agent`, `continue_generation` | Fails |
| Chapter summary | `test_agent` on the `draft` route, `continue_generation` for partial output, then `save_summary` | Fails, unless the `draft` route isn't cleared for the chapter's rating; then the harness builds the summary from the scene packages with no model |
| Verify | `check_consistency` | Runs |
| Commit | `commit_scene_changes` | Runs |
| Mine | `mine_scene_canon` | Runs when the server's profile has it |
| Annotate beats | `annotate_scene_beats` | Runs |
| Replan | `replan_chapter` | Runs when the server's profile has it |
| Checkpoint | `check_consistency`, `create_save_point` | Runs when the server's profile has `create_save_point` |

The default `workflow-write` profile lacks `create_save_point`,
`mine_scene_canon`, and `replan_chapter`. `full` is the only profile with all
of the step tools (`revision` has `create_save_point` but not mining or
replanning), so point the harness at a server started with
`SPINDLE_TOOL_PROFILE=full`.

## Before you start

You need:

1. `spindle-harness`. Release archives include it next to `spindle-mcp`. From
   a checkout, build it with `cargo build --release -p spindle-harness`, or run
   `cargo run -p spindle-harness --` wherever this page says `spindle-harness`.
2. A project with the characters and locations the batch uses, and a chapter
   record for every chapter in the range. Chapter plans are optional, but when
   a chapter has one, the seed must agree with it (see
   [Seed fields](#seed-fields)).
3. A Spindle server for the harness to talk to (see
   [Connect to Spindle](#connect-to-spindle)).

### Connect to Spindle

The commands that read Spindle (`init`, `verify`, and `resume`) take these
transport flags:

| Flag | Effect |
|---|---|
| `--server-url URL` | Connects to a running `spindle-mcp` HTTP endpoint, such as `http://127.0.0.1:8787/mcp` |
| none | Starts a child `spindle-mcp` over stdio by running `cargo run -q -p spindle-mcp` against the source checkout the harness was built from |
| `--server-data-dir PATH` | Sets `SPINDLE_DATA_DIR` for the child |
| `--server-config PATH` | Sets `SPINDLE_CONFIG` for the child |

The checkout path is compiled into the binary, so the child mode needs that
checkout and a Rust toolchain on the same machine. A harness from a release
archive should use `--server-url`. The child inherits your environment,
including `SPINDLE_TOOL_PROFILE`, and resolves its data directory from the
directory you run the harness in: a `.spindle/` workspace there or in a parent,
or else `~/.local/share/spindle` on Linux and
`~/Library/Application Support/spindle` on macOS.

For HTTP, start the server in your book workspace:

```bash
cd ~/books/the-ledger
SPINDLE_TOOL_PROFILE=full SPINDLE_HTTP_ADDR=127.0.0.1:8787 spindle-mcp
```

The examples below use that server. The harness writes connection logs to
stderr; set `RUST_LOG=warn` to quiet them.

## How a batch is tracked

The seed file is your input: the chapter range, a manifest for each scene, and
standing editorial directives. `init` reads it once and writes the state file.

The state file is a JSON file you own. It holds what the Spindle database
doesn't: which scenes the batch covers, the phase each scene is in, checkpoint
history, editorial directives, and artifact paths.

Artifacts are JSON files the harness writes in a directory beside the state
file: the full model prompt, every completion fragment, the parsed scene
package, the output of each tool call, chapter summaries, and checkpoint
reports. They survive crashes, so a step resumes without generating again. The
base is `artifacts/` inside a book workspace (a `.spindle/` in the current
directory or a parent) and `spindle-harness-artifacts/` elsewhere. New runs keep
immutable JSON generations under `authoring-runs-v1/<run-directory>/` inside
that base. Use `status --verbose` to find the state file's current generation
paths. Keep the state and artifact directory together when backing up a run.

Each scene moves through four phases:

```text
pending → draft_saved → changes_committed → beats_annotated
```

When every scene in a chapter reaches `beats_annotated`, the harness saves the
chapter summary and marks the chapter complete. After every
`checkpoint_interval` completed chapters it runs a checkpoint and pauses for
your review. A range that ends between intervals gets a final, shorter
checkpoint.

## Step 1: Find your entity IDs

A seed names the project, characters, and locations by ID:

```text
project:01M9B6TZ581MXQZCD4CVJQV3C7
character:01M9B6V63YSFXV3TYJK95J1787
location:01M9B6VQPN3SJ9BHNT4ABG7B19
```

The tools that create them return their IDs. In a client session with Spindle
connected, `list_projects` and `search_bible` find them, and so do resources
such as `bible://projects/{project_id}/characters` and
`bible://projects/{project_id}/locations`.

## Step 2: Write a seed file

The seed lists exactly which chapters and scenes the batch covers. Every scene
needs `character_ids`, `location_id`, and `content_rating`, because the harness
uses them to route drafts and build scene context. MCP-native runs store the
same fields on `plan_chapter` scene entries instead.

Save this as `~/harness/batch-1.seed.json`:

```json
{
  "project_id": "project:01M9B6TZ581MXQZCD4CVJQV3C7",
  "book_number": 1,
  "range": {"start_chapter": 1, "end_chapter": 2},
  "checkpoint_interval": 2,
  "editorial_directives": [
    "Keep content rating at teen",
    "Marcus should sound clipped and formal in dialogue"
  ],
  "chapters": [
    {
      "chapter_number": 1,
      "synopsis": "Marcus confronts Elena about the ledger discrepancies.",
      "pov_character_id": "character:01M9B6V63YSFXV3TYJK95J1787",
      "scenes": [
        {"scene_order": 1, "character_ids": ["character:01M9B6V63YSFXV3TYJK95J1787", "character:01M9B6V6805K15F218Q5PFZTB2"], "location_id": "location:01M9B6VQPN3SJ9BHNT4ABG7B19", "content_rating": "teen", "tone": "tense"},
        {"scene_order": 2, "character_ids": ["character:01M9B6V63YSFXV3TYJK95J1787"], "location_id": "location:01M9B6VQV127QSVVWJE51JN6EA", "content_rating": "teen", "tone": "grim"}
      ]
    },
    {
      "chapter_number": 2,
      "synopsis": "Elena tests whether Marcus will keep her secret.",
      "pov_character_id": "character:01M9B6V6805K15F218Q5PFZTB2",
      "scenes": [
        {"scene_order": 1, "character_ids": ["character:01M9B6V6805K15F218Q5PFZTB2", "character:01M9B6V63YSFXV3TYJK95J1787"], "location_id": "location:01M9B6VQZAN7BGPEPWN814F1GQ", "content_rating": "teen", "tone": "suspicious"}
      ]
    }
  ]
}
```

[`spindle-harness-seed.example.json`](spindle-harness-seed.example.json) is a
template that also sets every policy field to its off value.

### Seed fields

| Field | Required | Description |
|---|---|---|
| `project_id` | Yes | Spindle project ID |
| `book_number` | Yes | Which book in the project |
| `range.start_chapter` | Yes | First chapter to write |
| `range.end_chapter` | Yes | Last chapter to write |
| `checkpoint_interval` | Yes | Run a checkpoint every N completed chapters. At least 1 |
| `editorial_directives` | No | Standing instructions added to every scene prompt |
| `draft_mode` | No | `legacy_json` (default) or `decoupled_prose` (two-pass director-card drafting) |
| `mining_policy` | No | `disabled` (default) or `propose_all`, which adds a canon-mining step after each commit |
| `max_revise_attempts` | No | In-run verify and revise budget: `0` (default, off), `1`, or `2` |
| `checkpoint_policy` | No | `manual` (default), `auto_advisory`, or `auto_strict`. The CLI stores it but always waits for a manual review; auto policies run only under the supervisor (see [Checkpoint policies](authoring-supervisor.md#checkpoint-policies)) |
| `replan_policy` | No | `disabled` (default) or `propose_all`, which adds a living-outline replan step after each chapter summary |
| `editorial` | No | Opt-in `EditorialRunConfig` for `critique_v1` controller runs (see [Editorial controller runs](#editorial-controller-runs)) |
| `editorial_controller_path` | No | Path to the editorial controller artifact the server prepares for a hybrid `critique_v1` run |
| `chapters[].chapter_number` | Yes | Chapters must cover the range exactly, with no gaps |
| `chapters[].synopsis` | Yes | Must match the persisted `plan_chapter` synopsis if one exists |
| `chapters[].pov_character_id` | No | POV character for the chapter. Must match the persisted plan's POV if one exists |
| `chapters[].scenes[].scene_order` | Yes | Contiguous from 1, and the same orders as the persisted plan |
| `chapters[].scenes[].character_ids` | Yes | Everyone in the scene. Must list the same IDs in the same order as the persisted plan's scene |
| `chapters[].scenes[].location_id` | Yes | Where the scene takes place |
| `chapters[].scenes[].content_rating` | Yes | `general`, `teen`, `mature`, or `explicit` |
| `chapters[].scenes[].tone` | No | Target tone, such as `tense`, `grim`, or `hopeful` |
| `chapters[].scenes[].source_path` | No | Reference to a source manuscript file |
| `chapters[].scenes[].research_required` | No | Whether pre-draft research is required (`bool`) |
| `chapters[].scenes[].research_tags` | No | Topic tags checked against the project research library |
| `chapters[].scenes[].explicit_query` | No | Opt-in query hint for adult or explicit factual research |

When a chapter has a persisted plan, the plan's `research_required`,
`research_tags`, and `explicit_query` replace the seed's values for its scenes.

## Step 3: Initialize the batch

`init` reads the seed, connects to Spindle, validates the batch against live
data, and writes the state file only if the batch is continuity-safe:

```bash
spindle-harness init \
  --state ~/harness/batch-1.state.json \
  --seed ~/harness/batch-1.seed.json \
  --server-url http://127.0.0.1:8787/mcp
```

```text
No findings.
Initialized harness state at ~/harness/batch-1.state.json
Active branch: bible_branch:01M9B6TZ58N90CRDW0KS28F2FH
Next action: draft book scene 1.1
```

When the seed disagrees with the book, `init` lists findings and writes
nothing. This seed changed chapter 1's synopsis and emptied a cast list:

```text
[error] missing_scene_characters: chapter 2 scene 1 has no character_ids
[error] chapter_plan_synopsis_mismatch: chapter 1 synopsis differs from persisted chapter plan
[error] chapter_plan_character_mismatch: chapter 2 scene 1 character_ids differ between harness manifest and persisted chapter plan
Error: refusing to write harness state because initialization is not continuity-safe
```

Fix the seed and run `init` again. Other errors include `missing_chapter`,
`chapter_range_gap`, `scene_order_gap`, `missing_scene_location`, and
`chapter_plan_pov_mismatch`. A chapter with no persisted plan only gets the
warning `missing_chapter_plan`, and the seed becomes its only plan. Scenes and
summaries that already exist are adopted, as in
[Step 7](#step-7-verify-the-state-file).

## Step 4: Check status

`status` reads only the state file, so it works offline. The rest of the
commands run from `~/harness`:

```bash
spindle-harness status --state batch-1.state.json
```

```text
Project: project:01M9B6TZ581MXQZCD4CVJQV3C7
Active branch: bible_branch:01M9B6TZ58N90CRDW0KS28F2FH
Range: book 1 chapters 1-2
Checkpoint interval: 2
Completed chapters: 0
Last checkpoint end: 0
Editorial directives: 2
Checkpoint history: 0
Chapter 1 [pending] summary_saved=false scenes=[1:pending, 2:pending]
Chapter 2 [pending] summary_saved=false scenes=[1:pending]
```

Add `--verbose` for the artifacts root, the directives, each scene's ID and
artifact path, block reasons, draft diagnostics (pacing, agency, tone, and
rating warnings), and checkpoint records. At this batch's checkpoint it showed:

```text
...
Checkpoint history: 1
Artifacts root: spindle-harness-artifacts
Directives:
  - Keep content rating at teen
  - Marcus should sound clipped and formal in dialogue
Chapter 1 [complete] summary_saved=true scenes=[1:beats_annotated, 2:beats_annotated]
  summary_artifact: spindle-harness-artifacts/authoring-runs-v1/<run-directory>/summaries/chapter-0001.<digest>.json
  Scene 1 [beats_annotated] scene_id=scene:01M9B6X13T3CRMQFZNZF8GVH9Q artifact=-
  Scene 2 [beats_annotated] scene_id=scene:01M9B6X18WX1NFC7573Y7CQK82 artifact=-
Chapter 2 [complete] summary_saved=true scenes=[1:beats_annotated]
  summary_artifact: spindle-harness-artifacts/authoring-runs-v1/<run-directory>/summaries/chapter-0002.<digest>.json
  Scene 1 [beats_annotated] scene_id=scene:01M9B6Y2TEHC9ECNNPGAKHMPB1 artifact=-
Checkpoints:
  1-2 [pending_review] save_point=save_point:01M9B6Y6JR0BRAD53819BYFY2D report=spindle-harness-artifacts/authoring-runs-v1/<run-directory>/checkpoints/chapter-0001-0002.<digest>.json
```

Scenes written outside the harness have no artifact (`artifact=-`).

## Step 5: Step through the batch

`resume --execute-one` takes exactly one continuity-safe step:

```bash
spindle-harness resume --state batch-1.state.json --writeback --execute-one \
  --server-url http://127.0.0.1:8787/mcp
```

Each call reconciles the state with Spindle, prints findings and the next
action, takes the step, reconciles again, and saves the state. `--writeback`
also saves the first reconciliation's corrections before the step. Two calls
on chapter 1 scene 2, which a writer saved outside the harness, went:

```text
No findings.
Updated harness state at batch-1.state.json
Next action: commit scene changes for chapter 1 scene 2 (scene:01M9B6X18WX1NFC7573Y7CQK82)
Committed scene changes for chapter 1 scene 2
No findings.
Next action: annotate beats for chapter 1 scene 2 (scene:01M9B6X18WX1NFC7573Y7CQK82)
Updated harness state at batch-1.state.json
```

```text
No findings.
Updated harness state at batch-1.state.json
Next action: annotate beats for chapter 1 scene 2 (scene:01M9B6X18WX1NFC7573Y7CQK82)
Annotated beats for chapter 1 scene 2
No findings.
Next action: save summary for chapter 1
Updated harness state at batch-1.state.json
```

Scene 1.2 has no artifact, so both steps sent an empty package: the commit
applied no continuity changes and no beats were recorded. A scene the harness
drafts carries its package in its artifact, and the draft step reports
`Saved draft for chapter 1 scene 1 as` and the new scene ID in the same place.

### What each step does

The harness picks the next step from the state:

| Step | Printed `Next action` | When | What it does |
|---|---|---|---|
| `AwaitResearch` | `await_research: chapter N scene M needs research. ...` | A pending scene has `research_required` and no research, or `research_tags` that no research matches | Stops and names the searched tags, query, and location |
| `DraftScene` | `draft book scene N.M` | A scene is `pending` | Assembles context and the director card, drafts prose (`legacy_json` or two-pass `decoupled_prose`), and saves the draft |
| `VerifyScene` | `verify scene for chapter N scene M` | `max_revise_attempts` is above 0 and the saved draft is unverified | Runs the deterministic `SCENE_VERIFY_CHECKS`, with no model call |
| `ReviseScene` | `revise scene for chapter N scene M (attempt K)` | Verify found warnings or errors and budget remains | Sends the findings back to the drafter, up to `max_revise_attempts` times |
| `CommitSceneChanges` | `commit scene changes for chapter N scene M (ID)` | A scene is `draft_saved` | Applies character states, canonical facts (superseding evolving ones), and relationship updates |
| `MineScene` | `mine canon for chapter N scene M` | `mining_policy` is `propose_all` and the committed scene isn't mined yet | Mines the committed prose into staged canon deltas |
| `AnnotateSceneBeats` | `annotate beats for chapter N scene M (ID)` | A scene is `changes_committed` | Saves the scene's structural beats from its artifact |
| `SaveChapterSummary` | `save summary for chapter N` | Every scene in the chapter is `beats_annotated` | Generates and saves the chapter summary |
| `ReplanChapter` | `replan future plans after chapter N` | `replan_policy` is `propose_all` and a summarized chapter isn't replanned yet | Compares the chapter with plans for later chapters and stages amendments |
| `RunCheckpoint` | `run checkpoint for chapters A-B` | `checkpoint_interval` chapters completed since the last checkpoint, or the range ran out | Runs a consistency check, samples scenes, and creates a save point (see [Step 6](#step-6-review-the-checkpoint)) |
| `AwaitCheckpointReview` | `await checkpoint review for chapters A-B (save point ID)` | A checkpoint is pending review | Stops until you review it |
| `Complete` | `complete` | Every chapter is summarized and checkpointed | Nothing |

When reconciliation finds an error, the next action is `blocked` and the
command exits 1 without acting.

### Preview the next step

Without `--execute-one`, `resume` reconciles and reports, and changes nothing
unless you add `--writeback`:

```bash
spindle-harness resume --state batch-1.state.json --server-url http://127.0.0.1:8787/mcp
```

```text
No findings.
Next action: draft book scene 1.1
Execution is not implemented yet; this is a continuity-safe dry run.
```

The last line is the harness's fixed dry-run message. A dry run exits 1 when
the next action is `blocked` or `await_research`.

### Run steps in a loop

`--execute-one` exits with a code a shell loop can follow. From the CLI, the
loop also stops with exit code 1 at the first draft or summary step (see
[What the CLI can run](#what-the-cli-can-run)):

| Exit code | Meaning |
|---|---|
| `0` | A step ran |
| `1` | A checkpoint awaits review, research is missing, reconciliation found an error, or the step failed |
| `2` | The range is complete (`NextAction::Complete`). The harness prints `Harness range is complete.` |

```bash
while spindle-harness resume --state batch-1.state.json --writeback --execute-one \
    --server-url http://127.0.0.1:8787/mcp; do
  echo "--- step done ---"
done
echo "--- paused: checkpoint, block, error, or complete ---"
```

For this batch of two chapters and three scenes, the engine takes the steps in
this order: twelve calls do work and the thirteenth stops at the review. In
this run the three draft calls and two summary calls were replaced by
`save_scene_draft` and `save_summary` over MCP.

```text
draft book scene 1.1              → save_scene_draft
commit scene changes 1.1          → commit_scene_changes
annotate beats 1.1                → annotate_scene_beats
draft book scene 1.2              → save_scene_draft
commit scene changes 1.2          → commit_scene_changes
annotate beats 1.2                → annotate_scene_beats
save summary for chapter 1        → save_summary
draft book scene 2.1              → save_scene_draft
commit scene changes 2.1          → commit_scene_changes
annotate beats 2.1                → annotate_scene_beats
save summary for chapter 2        → save_summary
run checkpoint for chapters 1-2   → check_consistency + sampled scene IDs + create_save_point
await checkpoint review           (exit code 1)
```

## Step 6: Review the checkpoint

A checkpoint step:

1. Runs a non-deep `check_consistency` over the range.
2. Samples scenes for dual-persona review.
3. Reads the pacing overview, chapter summaries, and narrative promises.
4. Creates a save point named `checkpoint-b1-ch1-2`, so you can compare or
   restore the manuscript as it stood.
5. Writes the report to `checkpoints/chapter-0001-0002.<digest>.json` under the
   run's artifacts directory, with the deep check and the reviews marked pending.

If saving the report or state fails, resume from the same state file. The server
returns the staged report with its save point and reuses the pair while the
snapshot and report inputs match. These inputs include referenced timeline events
and the observed state and contents of linked chapter files. Changes start a new
pair. Checkpoint creation requires a server that returns the bound report.
Upgrade `spindle-mcp` if the harness reports that the server lacks this support.
Direct `create_save_point` calls without checkpoint identity still create a save
point on each call.

In this run the chapter 2 summary had been saved outside the harness, so the
call adopted it first:

```text
[info] summary_promoted: chapter 2 already has a persisted summary; marked summary_saved
Updated harness state at batch-1.state.json
Next action: run checkpoint for chapters 1-2
Created checkpoint for chapters 1-2; awaiting deep consistency and sampled dual-persona review (save_point:01M9B6Y6JR0BRAD53819BYFY2D) before operator checkpoint review. Run check_consistency for project project:01M9B6TZ581MXQZCD4CVJQV3C7 over book 1 chapters 1-2 with deep_check=true, then call authoring_record_checkpoint_audit with the returned consistency payload. Run dual-persona review for sampled scenes [scene:01M9B6X13T3CRMQFZNZF8GVH9Q, scene:01M9B6Y2TEHC9ECNNPGAKHMPB1], inspect this checkpoint report, ...
No findings.
Next action: await checkpoint review for chapters 1-2 (save point save_point:01M9B6Y6JR0BRAD53819BYFY2D)
Updated harness state at batch-1.state.json
```

The next call stops:

```text
...
Error: checkpoint 1-2 is awaiting human review (save point save_point:01M9B6Y6JR0BRAD53819BYFY2D)
```

### Read the report

Set `report_path` to the path shown by `status --verbose`.

```bash
python3 -m json.tool "$report_path"
```

| Field | Holds |
|---|---|
| `save_point` | The save point, for rollback |
| `consistency` | The full output of the non-deep `check_consistency` |
| `deep_consistency`, `deep_consistency_status`, `deep_consistency_instruction` | The deep audit (`null` and `pending_deep_consistency` until recorded) and how to run it |
| `sampled_scene_ids` | The scenes picked for dual-persona review |
| `sampled_reviews`, `sampled_review_status`, `sampled_review_instruction` | Persisted `run_dual_persona_review` results (empty and `pending_dual_persona_review` until filled) and how to run them |
| `pacing_overview` | Current pacing state |
| `chapter_summaries` | The project's chapter summaries |
| `narrative_promises` | Promise tracking status |
| `reader_sim` | Reader simulation, present only when supervisor auto-checkpoint automation ran it |

The CLI never fills `deep_consistency` or `sampled_reviews`. Under the
supervisor, `authoring_record_checkpoint_audit` records the deep audit, and
auto-checkpoint automation or `authoring_review_checkpoint` records the
reviews.

### Run the deep checks, then mark it reviewed

Before you mark the checkpoint reviewed, run `check_consistency` with
`deep_check: true` over the range and `run_dual_persona_review` with
`rounds: 2` for each `sampled_scene_ids` entry. Both run as detached
start-or-join background jobs: a response with `status: "in_progress"` means
call again with the same inputs to join the job or collect the finished result.
Fix local findings before approval. In a supervisor run, save host-written
revisions with `authoring_save_scene_draft`, so the revised prose carries
character states, canonical facts, relationship updates, beats, and continuity
notes into the commit step. The supervisor's
[Step 6](authoring-supervisor.md#step-6-clear-the-checkpoint) shows these
calls.

`review-checkpoint` doesn't check that you ran them. It marks the checkpoint
reviewed and adds optional directives for later chapters:

```bash
spindle-harness review-checkpoint --state batch-1.state.json \
  --start-chapter 1 --end-chapter 2 \
  --directive "Keep Marcus's doubt unspoken through chapter 4" \
  --directive "Keep Marcus's doubt unspoken through chapter 4" \
  --directive "Give Elena more edge from chapter 3"
```

```text
Marked checkpoint 1-2 as reviewed; added 2 new directive(s).
```

The repeated directive went in once. Directives are stored as
`[After Ch 2] Keep Marcus's doubt unspoken through chapter 4`. The seed's
directives apply to every chapter, and a checkpoint's directives apply from the
next chapter until a later checkpoint adds its own. A checkpoint can be
reviewed only once:

```text
Error: checkpoint 1-2 is already marked reviewed
```

After the review, `resume` continues with the next chapter. This batch had
none left, so the next call exited with code 2:

```text
No findings.
Updated harness state at batch-1.state.json
Next action: complete
Harness range is complete.
```

## Step 7: Verify the state file

If you suspect the state file has drifted from Spindle, for example after you
edited scenes in a client session, run `verify`. It reads the real scenes,
summaries, and branch state and reports mismatches. After a writer saved two
scenes outside the harness:

```bash
spindle-harness verify --state batch-1.state.json --server-url http://127.0.0.1:8787/mcp
```

```text
[info] scene_id_captured: captured scene_id scene:01M9B6X13T3CRMQFZNZF8GVH9Q for chapter 1 scene 1
[info] phase_promoted_to_draft_saved: chapter 1 scene 1 exists in Spindle; promoted phase to draft_saved
[info] scene_id_captured: captured scene_id scene:01M9B6X18WX1NFC7573Y7CQK82 for chapter 1 scene 2
[info] phase_promoted_to_draft_saved: chapter 1 scene 2 exists in Spindle; promoted phase to draft_saved
Next action: commit scene changes for chapter 1 scene 1 (scene:01M9B6X13T3CRMQFZNZF8GVH9Q)
```

Add `--writeback` to save those corrections; the output then ends with
`Updated harness state at batch-1.state.json`. `verify` exits 1 on errors and
refuses to write back while any remain. A chapter that already has prose and a
summary from outside the batch is adopted (`adopted_preexisting_chapter`), and
its scenes skip the batch's commit, mining, and beat steps. With an `editorial`
config, `verify` also checks the editorial controller file.

## Step 8: Resolve a blocked scene

If `commit_scene_changes` reports per-item errors (some items applied, some
failed), the harness marks the scene blocked and stops. The reason reads
`commit_scene_changes applied partial results: <errors>. inspect <artifact path> before continuing`,
and `status --verbose` shows it on a `blocked:` line under the scene. Until you
resolve it, every `resume` reports `scene_manual_review_required` and exits 1.

For a legacy scene-level block, the operator can still acknowledge the next
phase with `resolve-scene-block`. The CLI detaches an unstamped scene file after
that acknowledgement and preserves it for inspection. Subsequent steps use the
saved scene and skip the detached continuity package.

Open the scene artifact at the path shown by `status --verbose` and read its
`commit_output` field to see which items failed and why. After you fix the
problem, or decide to skip the failed items, advance the scene one phase:

```bash
spindle-harness resolve-scene-block --state batch-1.state.json \
  --chapter-number 1 --scene-order 1 --target-phase changes-committed
```

It prints `Advanced scene 1.1 to changes_committed after operator review. Previous block:`
followed by the old reason, and the next `resume --execute-one` continues with
the beat step. A move goes exactly one phase forward:

| Phase now | `--target-phase` |
|---|---|
| `pending` | `draft-saved` |
| `draft_saved` | `changes-committed` |
| `changes_committed` | `beats-annotated` |

`resolve-scene-block` works offline. It acts only on a scene with a
`blocked_reason`, and only when the scene has a `scene_id` and its recorded artifact
exists. It can't send a scene back to drafting; for supervisor runs,
`authoring_resolve_block` with `redraft` does that.

## Step 9: Start a new batch

When a batch is done, write a seed for the next chapter range and initialize a
new state file:

```bash
spindle-harness init \
  --state ~/harness/batch-2.state.json \
  --seed ~/harness/batch-2.seed.json \
  --server-url http://127.0.0.1:8787/mcp
```

Each batch is independent. You can keep several state files for different
projects or chapter ranges.

## Command reference

| Command | Connects to Spindle | Flags | What it does |
|---|---|---|---|
| `init` | Yes | `--state`, `--seed`, transport flags | Validates the seed against live data and writes the state file. Refuses on continuity errors |
| `status` | No | `--state`, `--verbose` | Prints progress. `--verbose` adds artifact paths, directives, block reasons, diagnostics, and checkpoint details |
| `verify` | Yes | `--state`, `--writeback`, transport flags | Reconciles the state with Spindle. `--writeback` saves corrections and refuses on errors |
| `resume` | Yes | `--state`, `--writeback`, `--execute-one`, `--host-submission PATH`, transport flags | Reports the next step as a dry run, or takes it with `--execute-one` |
| `review-checkpoint` | No | `--state`, `--start-chapter N`, `--end-chapter M`, `--directive TEXT` (repeatable) | Marks a pending checkpoint reviewed and adds directives, ignoring duplicates |
| `resolve-scene-block` | No | `--state`, `--chapter-number N`, `--scene-order M`, `--target-phase {draft-saved,changes-committed,beats-annotated}` | Advances a blocked scene one phase |

The transport flags are in [Connect to Spindle](#connect-to-spindle).

### Editorial controller runs

A seed whose `editorial` config sets `editorial_policy` to `critique_v1` makes
`init` print `Editorial settings persisted (opt-in critique_v1 controller).`
and switches `resume --execute-one` to the editorial controller at
`editorial_controller_path`. The server-side prepare step must create that
artifact first. Each call reports the controller's next action with the calls,
tokens, and time it reserves. `--host-submission PATH` hands the controller a
host draft as JSON (`{task_id, packet_hash, text, usage?, truncated?}`), and
the harness reports where it kept the exact prose. The CLI holds no model
routes, so it refuses model passes, and it refuses revision submissions, which
need server-side checks and judging. `status` adds the editorial status.

## Files a batch writes

```text
~/harness/
├── batch-1.seed.json                 # Your input; keep it for reference
├── batch-1.state.json                # Harness state; edit by hand only to recover
└── spindle-harness-artifacts/
    └── authoring-runs-v1/<run-directory>/
        ├── scenes/chapter-0001/scene-001.<digest>.json
        ├── summaries/chapter-0001.<digest>.json
        └── checkpoints/chapter-0001-0002.<digest>.json
```

## HTTP mode and the address file

Set `SPINDLE_HTTP_ADDR` and `spindle-mcp` serves HTTP instead of stdio. It
refuses a non-loopback address with
`refusing to bind non-loopback address ... (set SPINDLE_HTTP_ALLOW_NONLOOPBACK=1 to override)`.
One listener serves:

| Path | Serves |
|---|---|
| `/mcp` | The Streamable HTTP MCP transport, with the startup profile |
| `/health` | Server status |
| `/model-routes` | The current model-route snapshot |
| `/events` | Server-sent events: the model-route snapshot, or a run journal with `?topic=run:<run_id>` (see [Stream a run over SSE](authoring-supervisor.md#stream-a-run-over-sse)) |
| `/console`, `/console/api/*` | The [operator console](#the-operator-console) and its read endpoints |

```bash
curl -s http://127.0.0.1:8787/health
```

```json
{"console":"/console","mcp_endpoint":"/mcp","mode":"mcp-http","read_only_endpoints":["/health","/model-routes","/events"],"status":"ok"}
```

Every route checks browser origins. A request with an `Origin` that isn't this
exact loopback address, or marked `cross-site`, gets `403` with
`Browser requests must come from this local Spindle address`. CLI MCP clients
send no `Origin` and pass.

### Primacy and the address file

Spindle's run-phase actions (mining, checkpoint execution, scene verify)
dispatch back to the server's own MCP surface over HTTP. The executor finds it
by reading `runtime/spindle.addr` in the data directory
(`.spindle/runtime/spindle.addr` in a book workspace), which names the
primary's internal listener, and connects to `http://<addr>/mcp`. The primary
holds the cross-process file lock beside it (`.spindle/runtime/spindle.lock`).

```mermaid
flowchart LR
  client["MCP client or spindle-harness"] -->|"POST /mcp, startup profile"| public["Public listener<br/>SPINDLE_HTTP_ADDR"]
  browser["Browser"] -->|"GET /console"| public
  run["authoring_execute_next"] -->|"reads spindle.addr, POST /mcp with internal token"| internal["Internal listener<br/>127.0.0.1, any free port"]
  secondary["stdio secondary"] -->|"POST /mcp?profile=..."| internal
  public -->|"same service"| db[("Spindle service and SQLite")]
  internal -->|"same service"| db
```

Primacy is claimed in two ways:

- At startup, the first stdio process to take the lock becomes primary, starts
  the internal listener, and claims the address file. The listener is an accept
  loop that serves each session to completion and keeps accepting, so a closed
  session never tears it down. Other stdio processes on the same data directory
  proxy to the primary's internal listener.
- At dispatch time, a process that needs to dispatch when no live primary owns
  the address file (it started before the workspace existed, or came up as a
  secondary) claims primacy on the spot: it binds a listener, writes the file
  atomically, and proceeds. Whoever creates the file first is primary; a loser
  defers to the live winner. A file naming a dead listener is reclaimed.

HTTP mode claims primacy too. A server started with `SPINDLE_HTTP_ADDR` takes
the lock, starts a separate loopback internal listener, and points the address
file at it, so the startup log names both listeners. The public listener stays
the model-facing surface with the startup profile. The address file serves the
server's own run-phase dispatch and stdio secondaries, which forward their own
generated profile with `?profile=`. On the internal listener, a request with a
valid server-issued internal token gets the full registry, and tokenless
requests get the startup profile or the secondary's declared profile. The
harness CLI never reads the address file; it connects with `--server-url`.

The owner removes the address file on shutdown, including early-return error
paths. `spindle-mcp` installs no signal handler, so a server stopped with a
signal leaves the file behind, and the next server finds the listener dead and
reclaims it. A second HTTP server on a workspace whose primary is alive refuses
to start:

```text
Error: cannot start HTTP server on 127.0.0.1:0: primary lock for workspace ~/books/the-ledger/.spindle is already held by another process (active primary listener at 127.0.0.1:52319)
```

## The operator console

In HTTP mode the same listener serves an operator console at `/console`. It is
one embedded HTML page (`console.html`) with inline CSS and JavaScript, no build
step, and no requests beyond the local server. Its design is in
[DESIGN.md](../DESIGN.md). Start the server with the `full` profile and open
the page (from a checkout, `cargo build --release -p spindle-mcp` puts the
binary at `target/release/spindle-mcp`):

```bash
cd ~/books/the-ledger
SPINDLE_TOOL_PROFILE=full SPINDLE_HTTP_ADDR=127.0.0.1:8787 spindle-mcp
# then browse to:
open http://127.0.0.1:8787/console
```

Each pane has its own project picker:

| Pane | Shows | Actions | Reads through |
|---|---|---|---|
| Series | The contiguous episode release cursor, released, ready, and drafted-but-unreleased counts, each episode's readiness, and model usage | Preview a release (`prepare_episode_release`), record an immutable local release (`release_episode`), read a released version, run a reader review (`read_episode`) | `get_series_status`, `get_model_usage` over `/mcp` |
| Editorial | The reader-concern queue from `get_editorial_queue`, filtered by status | Accept, defer, resolve, dismiss, or reopen a concern with `decide_editorial_item`, after reading the chapter (`compile_manuscript`) | `/mcp` |
| Threads | Narrative promises, plot lines, and character arcs, with their status | None | Resources over `/mcp` |
| Runs | The project's latest authoring run: a chapter, scene, and phase grid with mine, verify, revise, and checkpoint status, plus a live timeline streamed from `/events?topic=run:<id>`, including `anti_slop` ID and count badges on saved drafts | None | `/console/api/status` |
| Manuscript | The compiled book (`compile_manuscript`) with scene and word counts, undrafted scenes flagged | None | `/console/api/manuscript` |
| Canon queue | Staged canon deltas with evidence quotes and the proposed change | Add to canon or reject, with `decide_canon_deltas` | `/console/api/canon_deltas` |
| Plan queue | Staged living-outline plan amendments with rationale | Apply or reject, with `decide_plan_amendments` | `/console/api/plan_amendments` |

The `GET /console/api/*` endpoints are strictly read-only. Every action, and
the Series, Editorial, and Threads reads, go through the Streamable HTTP
`POST /mcp` transport with the same session, tool validation, project locks,
and rating boundaries as any MCP client. Its tool calls are subject to the
server's startup profile: `full` is the only profile with every tool the
console calls, and under the default `workflow-write` the Series and Editorial
panes and the queue decisions fail with `unknown tool`. The Runs pane shows
supervisor runs from SQLite, not harness state files.

> [!CAUTION]
> The console has no login. It relies on the loopback bind, and the Manuscript
> and queue panes show your prose. Setting `SPINDLE_HTTP_ALLOW_NONLOOPBACK=1`
> exposes the console, every action it offers, and the manuscript to anyone who
> can reach that address.

## Troubleshooting

<details>
<summary>A step fails with "missing routing rule for route 'draft'"</summary>

Your agent config has no `draft` route. With no agent config at all, only the
built-in local routes exist and this is what you see:

```text
...
Next action: draft book scene 1.1
Error: missing routing rule for route 'draft'
```

Add a model agent to your agent config (`.spindle/config.toml` or
`spindle.toml`) and route `draft` to it; see
[Agent configuration](spindle-agent-config.md). The chapter summary step uses
the same route. If a `draft` rule points at a local route, the error reads
`draft route resolves to local adapter ...; configure a real model before running the harness`.
Even with a real route, drafting from the CLI then stops at the model call, as
described in [What the CLI can run](#what-the-cli-can-run).

</details>

<details>
<summary>init or verify reports branch_mismatch</summary>

The state file records the active branch. If you switch branches in Spindle
between runs, verification blocks. Switch back, or create a new state file for
the new branch.

</details>

<details>
<summary>init reports chapter_plan_synopsis_mismatch</summary>

The seed's synopsis doesn't match the chapter plan stored in Spindle. Update
the seed to match, or run `plan_chapter` again with the synopsis you want.
`chapter_plan_pov_mismatch` and `chapter_plan_character_mismatch` work the same
way for the POV and a scene's cast.

</details>

<details>
<summary>A step fails with "failed to read artifact"</summary>

The state records an artifact path for the scene, but the file isn't there.
The artifact directory may have been deleted, or a draft attempt failed after
recording the path and the scene was later saved another way:

```text
...
Next action: commit scene changes for chapter 1 scene 1 (scene:01M9B6X13T3CRMQFZNZF8GVH9Q)
Error: failed to read artifact spindle-harness-artifacts/scenes/chapter-0001/scene-001.json

Caused by:
    No such file or directory (os error 2)
```

The commit and beat steps replay the original prompt and generated package from
that file, and `resolve-scene-block` refuses a scene whose recorded artifact
is missing. Edit the state file by hand. Either set the scene's
`scene_artifact_path` to `null`, which lets commit and beats run with an empty
package, so no continuity changes or beats are recorded for that scene; or
stop the server, delete the scene from Spindle with
`spindle-mcp operator-delete-scene --project <project_id> --scene-id <scene_id>`
(it needs the workspace lock), and set the scene's `phase` to `pending` and its
`scene_id` to `null`. The scene then needs a fresh draft, which the CLI can't
run (see [What the CLI can run](#what-the-cli-can-run)).

</details>

<details>
<summary>Scene generation produces invalid JSON, or empty decoupled prose</summary>

In `draft_mode = "legacy_json"`, model output must be valid JSON matching the
`GeneratedScenePackage` schema. If a reasoning model wraps the JSON in prose or
stops before finishing it, check the artifact's `last_parse_error`. The
harness discards the bad completion, so the next call drafts again. Switch to
`draft_mode = "decoupled_prose"`, which separates raw UTF-8 prose (pass 1) from
structured extraction (pass 2) and retries a failed extraction once with a JSON
repair prompt, and follow the `max_tokens` and `disable_thinking` advice in
[Agent configuration](spindle-agent-config.md#venice-thinking-models-and-output-budgets).

</details>

<details>
<summary>The console's Series or Editorial pane says "unknown tool"</summary>

The server's startup profile doesn't include the tools the console calls.
Restart it with `SPINDLE_TOOL_PROFILE=full`. The Runs, Manuscript, and Threads
panes and the queue lists work under the default profile too.

</details>

## Related pages

- [Authoring supervisor](authoring-supervisor.md): the MCP-native run driver
  that executes this engine in-process
- [Concepts](concepts.md#authoring-runs): where runs fit in Spindle
- [Agent configuration](spindle-agent-config.md): routes, ratings, and providers
- [Tool profiles](tool-profiles.md): what each startup profile exposes
- [DESIGN.md](../DESIGN.md): the console's design
