[Spindle](../README.md) › [Docs](README.md) › Authoring supervisor

# Authoring supervisor

An authoring run turns a stretch of planned chapters into committed
manuscript. You name a book and a chapter range. The run takes every planned
scene through drafting, an optional verify-and-revise loop, a commit of the
scene's continuity changes into the story bible, optional canon mining, and
beat annotation. It then summarizes each chapter, can propose outline changes
for chapters not yet written, and stops at regular checkpoints for a deeper
review before it goes on.

Each call to `authoring_execute_next` does one bounded step. Run state lives in
SQLite, so a run picks up where it stopped after a restart. By default your AI
client writes the prose and Spindle does the bookkeeping around it. Spindle can
also hand drafting, revision, mining, and review to model routes you configure,
and it never sends a scene's prose to a model that isn't cleared for that
scene's content rating.

| If you want to | Go to |
|---|---|
| Draft a range of chapters from your plans | [Run a stretch of chapters](#run-a-stretch-of-chapters) |
| Clear a checkpoint by hand | [Step 6: Clear the checkpoint](#step-6-clear-the-checkpoint) |
| Let checkpoints approve themselves | [Checkpoint policies](#checkpoint-policies) |
| Pick a run back up, or pause it | [Resume or pause a run](#resume-or-pause-a-run) |
| Unstick a blocked scene | [Recover a blocked run](#recover-a-blocked-run) |
| Hand drafting to a model | [Draft modes and routing](#draft-modes-and-routing) |
| Watch a run as it happens | [Run journal and live events](#run-journal-and-live-events) |

> [!NOTE]
> The output on this page comes from a fresh book workspace with no model
> routes configured. IDs are real. Long output is trimmed with `...`.

## How a run moves

```mermaid
flowchart TB
  plans["Chapter plans"] -->|"authoring_prepare_run"| ready["Readiness report"]
  ready -->|"authoring_start_run"| draft
  subgraph scene["Each scene"]
    direction TB
    draft["Draft the scene"] -->|"authoring_save_scene_draft"| verify["Verify (opt-in)"]
    verify -->|"authoring_execute_next"| revise["Revise (opt-in)"]
    revise -->|"authoring_save_scene_draft"| verify
    verify -->|"authoring_execute_next"| commit["Commit continuity changes"]
    commit -->|"authoring_execute_next"| mine["Mine canon (opt-in)"]
    mine -->|"authoring_execute_next"| beats["Annotate beats"]
  end
  beats -->|"authoring_execute_next"| summary["Summarize the chapter<br/>after its last scene"]
  summary -->|"authoring_execute_next"| replan["Replan later chapters (opt-in)"]
  replan -->|"authoring_execute_next"| checkpoint["Checkpoint<br/>every checkpoint_interval chapters"]
  checkpoint -->|"authoring_review_checkpoint"| draft
```

Between checkpoints the run goes from one chapter's summary straight to the
next chapter's first scene. After the last chapter, any chapters not yet
covered get a final, shorter checkpoint, and the run completes only once that
checkpoint is reviewed. In `agent` mode, `authoring_execute_next` drafts and
revises through the `draft` route instead of handing the scene back to your
client.

## What a run does for the book

| Step | What it does | Needs a model route |
|---|---|---|
| Draft | Writes each planned scene and records its continuity package: character states, canonical facts, relationship updates, beats, knowledge learned, and notes | No in `hybrid` mode, where your client writes. The `draft` route in `agent` mode and for every explicit scene |
| Verify (opt-in) | Runs 16 scene-scoped checks with no model call and sends warnings and errors back for up to two revisions | No. Revisions go to your client, or to the `draft` route in `agent` mode |
| Commit | Applies the scene's character states, canonical facts, and relationship updates to the story bible | No |
| Mine canon (opt-in) | Reads the committed scene and stages canon deltas for you to approve | `mine`, or `review` when no `mine` route exists |
| Annotate beats | Records the scene's realized beats | No |
| Summarize | Builds the chapter summary from the saved scene packages | No |
| Replan (opt-in) | Compares what the chapter actually did with the plans for later chapters and stages plan amendments | `replan`, or `review` when no `replan` route exists |
| Checkpoint | Creates a save point, runs a consistency pass over the range, samples scenes for review, and writes a report | Creating it calls no model. The deep check and sampled reviews use `review`, whether you run them (`manual`) or Spindle does (auto policies) |
| Reader simulation (auto policies) | Reads the checkpoint's chapters in order, with memory, and reports engagement | `reader_sim`, or `review` when no `reader_sim` route exists |

Every step reports what it actually did. A parked verify, a skipped mine or
replan, and a skipped reader pass each show up as their own status in
`authoring_status`, and none of them reads as a clean result.

## How the assistant supervises a run

The run is built for autonomous quality supervision. The assistant driving it
keeps writing and improving prose without asking you to approve each local
craft decision. Checkpoints are hard quality gates, but reviewer findings are
instructions to improve the manuscript, not a request for permission.

After a checkpoint review, the assistant should:

- Revise the scene itself for local craft issues, such as missing sensory
  grounding, repetition, weak line phrasing, a pacing trim, filter words,
  scene-specific UI or prose punch-up, missing LitRPG or system markup the
  book expects, or missing reward and result UI blocks. Then it reruns the
  relevant checks before approving the checkpoint.
- Approve the checkpoint with clear directives when feedback should shape
  later chapters but doesn't require changing finished prose.
- Ask you one focused question when a finding needs a plot, canon,
  content-boundary, relationship-direction, or author-intent decision.

It should not ask "revise or approve?" about findings it can address without
changing author intent. The checkpoint message from `authoring_execute_next`
says the same thing.

## Before you start

### Load the authoring tools

The default `workflow-write` profile doesn't include the authoring tools. Switch
a running session with `use_profile`:

```json
{"profile": "workflow-authoring"}
```

or start the server with `SPINDLE_TOOL_PROFILE=workflow-authoring`. That
profile has 80 tools: the nine `authoring_*` tools plus what a run needs around
them, including `check_consistency`, `run_dual_persona_review`, `prepare_scene`,
`plan_chapter`, `read_episode`, `save_voice_anchor`, the canon delta tools, and
the plan amendment tools. It has `research_pack_for_scene` but not the tools
that add research; use the `research` or `full` profile when a scene waits on
research. See
[Tool profiles](tool-profiles.md).

Every authoring tool takes an optional `project_id`, which defaults to the
session's active project, and the tools that act on a run take an optional
`run_id`, which defaults to the project's latest run.

### Plan every chapter in the range

Chapter plans are the source of truth for what a run drafts. Each chapter in
the range needs a chapter record and a plan on the active branch with at least
one scene. Each planned scene needs:

| Field | Rule |
|---|---|
| `character_ids` | Every ID must name a known character |
| `location_id` | Must name a known location |
| `content_rating` | `General`, `Teen`, `Mature`, or `Explicit` |
| `research_required`, `research_tags`, `explicit_query` | Optional. Hold the scene at `await_research` until matching research exists |

`authoring_prepare_run` still accepts older plans that wrote `location:` and
`rating:` into the scene summary text, but new plans should use the fields.

### Decide what runs on models

A run in the default `hybrid` mode needs no model routes for General, Teen, or
Mature scenes. Everything else that calls a model resolves a route from your
agent config, and every route is checked against each scene's rating:

| Pass | Route | If your config has no such route |
|---|---|---|
| Drafting and revision in `agent` mode, and every explicit scene | `draft` | None; the step fails |
| Decoupled extraction (pass 2) | `extract`, then `mine`, then `draft` | Next route in the ladder |
| Canon mining | `mine` | `review` |
| Replanning | `replan` | `review`, then the pass skips |
| Deep consistency check and sampled reviews | `review` | None |
| Reader simulation | `reader_sim` | `review` |

With no agent config, Spindle's built-in local `draft` and `review` adapters
can pass preflight. Review, mining and replanning can return deterministic
placeholder results. A routed draft still fails with
`missing routing rule for route 'draft'`. Reader simulation skips the
placeholder. Configure a [text-only HTTP reader](spindle-agent-config.md#reader-simulation)
for current model feedback. Check the reported reading coverage before
using a reaction to choose an edit.

See [Agent configuration](spindle-agent-config.md) for route syntax and
[Per-rating routing](spindle-agent-config.md#per-rating-routing-explicit-content-offload)
for how an agent declares the ratings it may receive.

## Run a stretch of chapters

These steps draft chapters 1 and 2 of a book in `hybrid` mode with the verify
loop on and a manual checkpoint after chapter 2.

### Step 1: Check the range is ready

```json
{"book_number": 1, "start_chapter": 1, "end_chapter": 3}
```

`authoring_prepare_run` reports what each chapter is missing:

```json
{
  "book_number": 1,
  "details": [
    {"chapter_number": 1, "missing_items": [], "ready": true},
    {"chapter_number": 2, "missing_items": [], "ready": true},
    {"chapter_number": 3, "missing_items": ["missing chapter", "missing chapter plan"], "ready": false}
  ],
  "end_chapter": 3,
  "missing_requirements": ["Chapter 3: missing chapter", "Chapter 3: missing chapter plan"],
  "project_id": "project:01M9B4PYGA8Y8T7A240GZHV5BW",
  "ready_to_draft": false,
  "start_chapter": 1
}
```

The range ends at `end_chapter`, or after `chapter_count` chapters, or at the
highest chapter in the book when you give neither. A range can span at most
1000 chapters. Besides the plan fields above, prepare checks every rating
planned in the range against the `draft` route, and names the missing API key
environment variable when a configured route's key isn't set. The built-in
local routes pass these checks, so with no agent config prepare can report
ready for an Explicit scene that no real agent can draft. Pass the same
policies you plan to start with, because some add checks:

| Option passed to prepare | Extra check |
|---|---|
| `mining_policy: "propose_all"` | The `mine` or `review` route clears every planned rating |
| `checkpoint_policy: "auto_advisory"` or `"auto_strict"` | The `review` route clears every planned rating |
| `max_revise_attempts` | None. Verify needs no model, and revision reuses the draft route |
| `replan_policy: "propose_all"` | None. Replanning reads summaries and metadata only, never prose |

Narrowing the range to chapters 1 and 2 gives `"ready_to_draft": true`.

### Step 2: Start the run

```json
{"book_number": 1, "start_chapter": 1, "end_chapter": 2, "checkpoint_interval": 2, "max_revise_attempts": 1}
```

```json
{
  "message": "Started authoring run authoring_run:01m9b4pyhb3x55vtpqx8kphw0v for chapters 1-2",
  "run_id": "authoring_run:01m9b4pyhb3x55vtpqx8kphw0v",
  "status": "active"
}
```

`authoring_start_run` repeats the readiness check with the policies you pass
and refuses to start when anything is missing. A refusal comes back as
`"status": "blocked"` with an empty `run_id` and a message:

```json
{"message": "Cannot start authoring run: checkpoint_interval must be at least 1", "run_id": "", "status": "blocked"}
{"message": "Cannot start authoring run: max_revise_attempts must be between 0 and 2, got 3", "run_id": "", "status": "blocked"}
{"message": "Cannot start authoring run: mode must be one of [\"hybrid\", \"agent\"], got \"sideways\"", "run_id": "", "status": "blocked"}
```

A readiness failure reads `Cannot start authoring run due to missing
requirements: [...]`. All run options are listed in [Run options](#run-options).

### Step 3: Ask for the next step

Call `authoring_execute_next`. In `hybrid` mode, a non-explicit draft step
comes back to your client instead of going to a model:

```json
{
  "executed_action": "none",
  "message": "Host draft required for non-explicit scene 1.1. Call prepare_scene (which loads recent_chapter_prose, voice_samples, style_directive, and drafting_packet_v1) first, draft this scene in the active assistant chat using Spindle context, then call authoring_save_scene_draft with project_id=project:01M9B4PYGA8Y8T7A240GZHV5BW, run_id=authoring_run:01m9b4pyhb3x55vtpqx8kphw0v, book_number=1, chapter_number=1, scene_order=1, content_rating=general, full_text, summary, character_states, canonical_facts, relationship_updates, beats, and continuity_notes. This structured continuity package is required; ... Then call authoring_execute_next again. Use mode='agent' only when you explicitly want Spindle to offload non-explicit drafting to the configured draft route.",
  "next_action": "draft book scene 1.1",
  "run_id": "authoring_run:01m9b4pyhb3x55vtpqx8kphw0v",
  "status": "active"
}
```

Every call returns `executed_action` (what it just did, or `none`),
`next_action` (what the following call will do), `message`, and the run
`status`. Before acting, each call reconciles the run against live Spindle
state, so work done outside the run is picked up and mismatches block the run
instead of being overwritten. See [Recover a blocked run](#recover-a-blocked-run).

### Step 4: Write and save the scene

Your client calls `prepare_scene`, writes the scene, and saves it with
`authoring_save_scene_draft`:

```json
{
  "book_number": 1,
  "chapter_number": 1,
  "scene_order": 1,
  "content_rating": "General",
  "authorship": "assistant",
  "full_text": "Mara set the key on Tobin's bench. It was her father's, brass gone green at the bow, ...",
  "summary": "Mara gives Tobin her father's boat key and calls in his promise.",
  "relationship_updates": [
    {
      "character_a_id": "character:01M9B4PYGKRG69SCTXP7WE3H48",
      "character_b_id": "character:01M9B4PYGV93V6EXMX4E6FAJ6G",
      "trust_delta": -1,
      "tension_delta": 2,
      "reason": "Mara calls in her father's debt."
    }
  ],
  "beats": [{"beat_type": "setup", "summary": "The key changes hands."}]
}
```

```json
{
  "run_id": "authoring_run:01m9b4pyhb3x55vtpqx8kphw0v",
  "scene_artifact_path": "scenes/chapter-0001/scene-001.json",
  "scene_id": "scene:01M9B4QDWYH1XCJ3KHF0JJ91HP",
  "status": "saved",
  "structured_update_count": 2,
  "save_output": {"anti_slop": {"hard_count": 0, "soft_count": 0, ...}, "style_warnings": [], ...}
}
```

The save follows these rules:

| Rule | Detail |
|---|---|
| Required fields | `scene_order`, `full_text`, `summary`, `content_rating`, plus the chapter placement (`book_number` and `chapter_number`, or `chapter_id`) |
| Rating | Must equal the planned rating, or the save fails with an error such as `scene 4.1 is planned as general, but draft was saved as mature` |
| Continuity package | At least one entry in `character_states`, `canonical_facts`, `relationship_updates`, `beats`, `continuity_notes`, or `knowledge_learned`. When a scene changes nothing durable, say so in `continuity_notes` |
| Authorship | `assistant` for AI prose, `human` for yours. Omitted means `human` |
| Keep the saved text | `"full_text": "_keep_existing_"` repairs an ordinary continuity package around the scene's current text |
| Explicit scenes | Explicit prose needs a `generation_id` from `continue_generation` on the `draft` route at rating `explicit`. One receipt covers one scene |
| Canonical facts | `scope` is `invariant`, `evolving`, or `conditional`. An evolving fact with no `supersedes_fact_id`, `valid_from`, or `valid_until` replaces the active evolving value with the same subject and key when the scene commits |
| Research links | `research_source_ids`, `research_note_ids`, `research_claim_ids`, and the research context fields tie the scene to the research it used |
| Run state | The save is refused while the run is `completed` or `paused` |
| Handoff ID | Fresh host revisions and replacements require the current `handoff_id` from `authoring_execute_next`. An ordinary first host draft can omit the ID when the tool supplies none. |
| Stale handoff | If the plan or the revision source changes, discard the reply and call `authoring_execute_next` again |

A host re-save removes the old local chapter summary with the manuscript write
and detaches its file from the run. The old file stays available for recovery.
The run rebuilds the summary after the scene commits again. Check
`save_output.pacing_warnings` for displaced character advances. Confirm each
one against the revised text before recording it again. The fiction anti-slop
scan appears in `save_output.anti_slop`. Both soft and hard hits allow the save
to finish.

To record progress, include each author-approved `character_arc_id` as a
separate string in the chapter summary's `arc_advances`. Descriptions and
generated proposals stay advisory. A manual summary replaces this list.
Include every advance you want to retain. Generated summaries identify
the run's branch with `generated_for_branch` and preserve recorded IDs from
the current effective summary. If the active branch changed, switch back to
the run's branch before retrying.

An ordinary first draft can also go through `commit_scene` with the `run_id`
set, using `full_text` or a workspace-relative `prose_path`. A live success
advances the same run state.

### Step 5: Let the run commit, summarize, and checkpoint

Keep calling `authoring_execute_next`. With `max_revise_attempts: 1`, the
calls after the save went:

| `executed_action` | `message` |
|---|---|
| `verify scene for chapter 1 scene 1` | `Verified chapter 1 scene 1 (clean: 0 finding(s) at or above warning)` |
| `commit scene changes for chapter 1 scene 1 (scene:01M9...)` | `Committed scene changes for chapter 1 scene 1` |
| `annotate beats for chapter 1 scene 1 (scene:01M9...)` | `Annotated beats for chapter 1 scene 1` |
| `save summary for chapter 1` | `Saved chapter summary for chapter 1` |
| `none` | `Host draft required for non-explicit scene 2.1. ...` |

Chapter 2 went the same way, then the run created the checkpoint:

```json
{
  "executed_action": "run checkpoint for chapters 1-2",
  "message": "Created checkpoint for chapters 1-2; awaiting deep consistency and sampled dual-persona review (save_point:01M9B4QE534TEC5N86W5P367BJ) before operator checkpoint review. Run check_consistency for project project:01M9B4PYGA8Y8T7A240GZHV5BW over book 1 chapters 1-2 with deep_check=true, then call authoring_record_checkpoint_audit with the returned consistency payload. Run dual-persona review for sampled scenes [scene:01M9B4QDWYH1XCJ3KHF0JJ91HP, scene:01M9B4QE1TXMSP32183V7JRWFE], inspect this checkpoint report, revise any fixable local craft/continuity/system-UI findings before approval, then call authoring_review_checkpoint with operator directives. Do not ask 'revise or approve?' unless the finding requires an operator plot, canon, content-boundary, relationship-direction, or author-intent decision.",
  ...
}
```

Creating a checkpoint does five things:

1. Creates a save point named `checkpoint-b1-ch1-2`, so you can compare or
   restore the manuscript as it stood.
2. Runs a non-deep `check_consistency` over the range with the full check set.
3. Samples up to three scenes for dual-persona review: the first scene of the
   first chapter, the first scene of the middle chapter, and the last scene of
   the last chapter, without duplicates.
4. Gathers the pacing overview, the chapter summaries, and the narrative
   promises into the report.
5. Writes the report to `checkpoints/chapter-0001-0002.<digest>.json` with both
   reviews marked pending.

If checkpoint creation fails, retry `authoring_execute_next` on the same run.
While the snapshot and report inputs match, the run reuses the staged report and
reserved save point ID. The report follows explicit timeline references across
branches and checks the state and contents of linked chapter files. Changes to
these inputs start a new pair.

The run is now `blocked` with `blocked_reason: "await_checkpoint_review"`, and
`authoring_execute_next` won't advance it until the checkpoint is reviewed.

### Step 6: Clear the checkpoint

Under the default `manual` policy you run the two deep reviews and then review
the checkpoint. `authoring_review_checkpoint` checks that both are done:

```text
Error: checkpoint 1-2 cannot be marked reviewed until deep consistency is recorded. Run check_consistency with deep_check=true for this chapter range, then call authoring_record_checkpoint_audit with the returned payload.
```

First run the deep consistency check over the range:

```json
{"scope": {"scope_type": "chapter_range", "start_book_number": 1, "start_chapter_number": 1, "end_book_number": 1, "end_chapter_number": 2}, "deep_check": true}
```

and pass the whole result to `authoring_record_checkpoint_audit` as
`deep_consistency`, with `start_chapter` and `end_chapter`:

```json
{"message": "Recorded deep consistency audit for checkpoint 1-2.", "run_id": "authoring_run:01m9b4pyhb3x55vtpqx8kphw0v", "status": "blocked"}
```

Next, call `run_dual_persona_review` with `rounds: 2` for each sampled scene.
Without those reviews the checkpoint still refuses:

```text
Error: checkpoint 1-2 cannot be marked reviewed until sampled dual-persona reviews are current: scene:01M9B4QDWYH1XCJ3KHF0JJ91HP (missing), scene:01M9B4QE1TXMSP32183V7JRWFE (missing). Run run_dual_persona_review with rounds=2 for each sampled scene in the checkpoint report, then call authoring_review_checkpoint again.
```

Both the deep check and the reviews run as background jobs that you can start
or join. A response with `"status": "in_progress"` and a `job_id` is not a
failure: call again with the same project, scope, and inputs to join the job
or collect its finished result. Only record a `"status": "complete"` payload;
`authoring_record_checkpoint_audit` rejects an in-progress one, and the review
gate wants each sampled review `current` with at least two rounds completed.

Then fix what you can, and review the checkpoint with `directives` for later
chapters. A directive that defers a fixable finding is rejected:

```text
Error: checkpoint 1-2 cannot be marked reviewed because a directive appears to leave fixable findings unresolved: "Tighten the launch scene in a later polish pass.". Apply the prose/canon fixes first, then call authoring_review_checkpoint with resolved directives.
```

The check looks for wording such as acknowledged, fix in polish, polish pass,
not fixed, unfixed, defer, deferred, fix later, later pass, carry forward,
known issue, remaining issue, needs fix, and todo. A directive about later
chapters passes:

```json
{"start_chapter": 1, "end_chapter": 2, "directives": ["Keep Tobin's debt unpaid through chapter 4."]}
```

```json
{"message": "Marked checkpoint 1-2 as reviewed; added 1 new directive(s).", "run_id": "authoring_run:01m9b4pyhb3x55vtpqx8kphw0v", "status": "completed"}
```

This checkpoint was the run's last, so the run completed. In a longer run the
next `authoring_execute_next` drafts the following chapter.

Reviewed directives are stored on the run as `[After Ch 2] Keep Tobin's debt
unpaid through chapter 4.`, without duplicates. Directives you passed to
`authoring_start_run` apply to every chapter. A checkpoint's directives apply
from the next chapter until the following checkpoint adds its own. Spindle adds
the active directives to the prompts it builds for routed drafting.

Approve canon deltas from mining with `list_canon_deltas` and
`decide_canon_deltas` between checkpoints, whatever the checkpoint policy.

### Step 7: Check progress

`authoring_status` returns the whole run. At the checkpoint above it showed:

```json
{
  "blocked_reason": "await_checkpoint_review",
  "chapters": [
    {
      "chapter_number": 1,
      "scenes": [
        {
          "blocked_reason": null,
          "phase": "beats_annotated",
          "revise_attempts": 0,
          "scene_artifact_path": "scenes/chapter-0001/scene-001.json",
          "scene_id": "scene:01M9B4QDWYH1XCJ3KHF0JJ91HP",
          "scene_order": 1,
          "verify_detail": "0 finding(s) at or above warning",
          "verify_status": "clean"
        }
      ],
      "status": "complete",
      "summary_artifact_path": "summaries/chapter-0001.json",
      "summary_saved": true
    },
    ...
  ],
  "checkpoint_reports": [
    {
      "end_chapter": 2,
      "report_artifact_path": "checkpoints/chapter-0001-0002.json",
      "sampled_review_count": 0,
      "sampled_review_status": "pending_dual_persona_review",
      "save_point_id": "save_point:01M9B4QE534TEC5N86W5P367BJ",
      "start_chapter": 1,
      "status": "pending_review"
    }
  ],
  "checkpoint_state": "await_review",
  "completed_chapter_count": 2,
  "end_chapter": 2,
  "next_action": "await checkpoint review for chapters 1-2 (save point save_point:01M9B4QE534TEC5N86W5P367BJ)",
  "project_id": "project:01M9B4PYGA8Y8T7A240GZHV5BW",
  "run_id": "authoring_run:01m9b4pyhb3x55vtpqx8kphw0v",
  "start_chapter": 1,
  "status": "blocked",
  "total_chapter_count": 2
}
```

Every field is listed in [Status fields](#status-fields).

## Resume or pause a run

A run survives restarts. To resume after the session or server stops:

1. Call `authoring_status` to find the run and its `next_action`.
2. If it is `blocked` with `await_checkpoint_review`, finish
   [Step 6](#step-6-clear-the-checkpoint): record any missing deep audit, run
   any missing sampled reviews, fix what you can, and call
   `authoring_review_checkpoint`.
3. Call `authoring_execute_next` to keep going.

The run adopts work that already exists. A chapter whose scenes and summary
already exist, with no work recorded by this run, is marked done; its scenes
skip the run's commit, mining, and beat steps, so mine them by hand if you need
to. A planned scene that exists in Spindle without a run artifact moves to
`draft_saved` on the next call. The commit step then asks for its continuity
package, which you can save around the existing text with
`"full_text": "_keep_existing_"`.

`authoring_cancel_run` pauses the run without deleting anything:

```json
{"message": "Successfully paused authoring run authoring_run:01m9b4trs40dpz3r1e4bsfp6z4", "run_id": "authoring_run:01m9b4trs40dpz3r1e4bsfp6z4", "status": "paused"}
```

A paused run doesn't advance or accept drafts:

```json
{"executed_action": "none", "message": "Authoring run is paused; start or select another run before executing.", "next_action": "paused", ...}
```

No tool un-pauses a run. Start a new run over the remaining chapters; it adopts
chapters that are already finished, as described above.

## Recover a blocked run

A run blocks when it can't take its next step safely. `blocked_reason` in
`authoring_status` says why.

| Block | What to do |
|---|---|
| `await_checkpoint_review` | Clear the checkpoint ([Step 6](#step-6-clear-the-checkpoint)) |
| `await_research` | Add research for the scene, then call `authoring_execute_next` again |
| A reconcile finding such as `branch_mismatch`, `missing_chapter`, `missing_persisted_scene`, or `scene_id_mismatch` | Fix the underlying state (switch back to the run's branch, restore the chapter), or advance a scene by hand with `authoring_resolve_block` |
| A scene-level block, such as a missing continuity package | Save the scene again with `authoring_save_scene_draft` (`"full_text": "_keep_existing_"` keeps its text), or advance it with `authoring_resolve_block` once its artifact is recorded |

The research gate stops a scene that has `research_required` and no research
attached, or `research_tags` that no research matches. Its `next_action` names
the searched tags, query, and location, and suggests `research_add_source`,
`research_add_note`, or `research_add_claim`.

### Advance or redraft a scene by hand

`authoring_resolve_block` takes `chapter_number`, `scene_order`, and a
`target_phase`. A forward move goes exactly one phase:

| Scene phase now | Allowed `target_phase` |
|---|---|
| `pending` | `draft_saved` |
| `draft_saved` | `changes_committed` |
| `changes_committed` | `beats_annotated` |
| any | `redraft` |

A forward move works only on a scene that is blocked itself, or on any scene in
a run blocked by reconcile findings. The scene must have a `scene_id`, and a
scene-level block also needs its recorded artifact on disk. Otherwise the tool
refuses:

```text
Error: scene 3.1 has no scene-level block and the run has no run-level block; authoring_resolve_block only advances a scene that is blocked itself or sits in a run blocked by reconcile findings
```

Use `target_phase: "redraft"` to request a fresh draft, even when the scene
has no block. This resets the scene to pending, clears the previous verify
results and revision attempts, and detaches the old draft and summary files.
The files and earlier review reports remain available for recovery. The run
will review affected chapters again.

For an existing scene, Spindle keeps the scene ID and current prose until
the replacement saves. The previous prose remains in version history.
Call `authoring_execute_next` for the new draft. For a host replacement, the
tool returns a `handoff_id`. Pass it with the fresh prose. Calling the tool
again retrieves the current offer. A new redraft request or a changed draft
plan requires a fresh offer and fresh prose. Discard replies to earlier offers.

If the replacement save was interrupted, call `authoring_execute_next` on
the same run first. It can publish a verified saved replacement without
drafting again. The save consumes the handoff ID, including when publication
is interrupted. Use `_keep_existing_` for ordinary continuity package repairs.
If the manuscript has changed, review the current text before requesting another
redraft.

### Unparseable drafts

When a routed draft comes back as output Spindle can't parse, such as an agent
that narrates around the JSON, `authoring_execute_next` reports the parse error
and discards the bad completion. The next call drafts the scene again instead
of re-reading the same output.

## Tools

| Tool | What it does | Key inputs | Returns |
|---|---|---|---|
| `authoring_prepare_run` | Reports whether a chapter range is ready to draft | `book_number`, `start_chapter`, `end_chapter` or `chapter_count`, optional `mining_policy`, `max_revise_attempts`, `checkpoint_policy`, `replan_policy` | `ready_to_draft`, `missing_requirements`, per-chapter `details` |
| `authoring_start_run` | Starts a run over a chapter range | `book_number`, `start_chapter`, `checkpoint_interval`, `end_chapter` or `chapter_count`, and the [run options](#run-options) | `run_id`, `status`, `message` |
| `authoring_status` | Shows progress, the next action, and checkpoint reports | optional `run_id` | See [Status fields](#status-fields) |
| `authoring_execute_next` | Takes exactly one step | optional `run_id`, `mode` | `executed_action`, `next_action`, `message`, `status`, `handoff_id` when issued |
| `authoring_save_scene_draft` | Saves a host-written scene with its continuity package | placement, `full_text`, `summary`, `content_rating`, the package fields, `authorship`, `generation_id`, research links, current `handoff_id` when offered | `scene_id`, `scene_artifact_path`, `structured_update_count`, `save_output` |
| `authoring_record_checkpoint_audit` | Attaches a finished deep `check_consistency` result to a pending checkpoint | `start_chapter`, `end_chapter`, `deep_consistency` | `run_id`, `status`, `message` |
| `authoring_review_checkpoint` | Marks a checkpoint reviewed and stores its directives | `start_chapter`, `end_chapter`, `directives` | `run_id`, `status`, `message` |
| `authoring_resolve_block` | Advances a blocked scene one phase, or resets it with `redraft` | `chapter_number`, `scene_order`, `target_phase` | `run_id`, `status`, `message` |
| `authoring_cancel_run` | Pauses the run without deleting progress | optional `run_id` | `run_id`, `status`, `message` |

## Run options

| Option | Values | Default | Effect |
|---|---|---|---|
| `checkpoint_interval` | 1 or more | required | Chapters per checkpoint |
| `mode` | `hybrid`, `agent` | `hybrid` | Who drafts non-explicit scenes. Only the `mode` passed to each `authoring_execute_next` call counts; `authoring_start_run` validates it but doesn't store it |
| `draft_mode` | `legacy_json`, `decoupled_prose` | `legacy_json` | How routed drafts are produced. See [Draft modes and routing](#draft-modes-and-routing) |
| `editorial_directives` | list of strings | none | Directives for every chapter of the run |
| `max_revise_attempts` | `0` to `2` | `0` | Adds the verify step and up to this many revisions per scene. See [Verify and revise](#verify-and-revise) |
| `mining_policy` | `disabled`, `propose_all` | `disabled` | Adds a canon mining step after each commit. See [Canon mining](#canon-mining) |
| `checkpoint_policy` | `manual`, `auto_advisory`, `auto_strict` | `manual` | Who clears checkpoints. See [Checkpoint policies](#checkpoint-policies) |
| `replan_policy` | `disabled`, `propose_all` | `disabled` | Adds a replan step after each chapter summary. See [Living outline](#living-outline) |

`mode` also accepts aliases for `agent`, such as `auto`, `offload`,
`internal`, and `agent_draft`. A disabled or `manual` policy is stored as no
policy. Run IDs look like `authoring_run:01m9b4pyhb3x55vtpqx8kphw0v`.

## Status fields

Run `status` is `active`, `blocked`, `completed`, or `paused`.

| Field | Meaning |
|---|---|
| `next_action` | What the next `authoring_execute_next` will do, such as `draft book scene 2.1`, `verify scene for chapter 2 scene 1`, `revise scene for chapter 2 scene 1 (attempt 1)`, `mine canon for chapter 2 scene 1`, `replan future plans after chapter 2`, `run checkpoint for chapters 1-2`, `await_research: ...`, `blocked`, `paused`, or `complete` |
| `blocked_reason` | `await_checkpoint_review`, `await_research`, or the reconcile error |
| `checkpoint_state` | `await_review` while a checkpoint waits, `run_pending` when one is due |
| `completed_chapter_count`, `total_chapter_count` | Progress through the range |
| `chapters[]` | Per chapter: `status`, `summary_saved`, `summary_artifact_path`, `replan_status`, `replan_detail`, and `scenes` |
| `chapters[].scenes[]` | Per scene: `phase`, `scene_id`, `scene_artifact_path`, `blocked_reason`, `verify_status`, `verify_detail`, `revise_attempts`, `mine_status`, `mine_detail` |
| `checkpoint_reports[]` | Per checkpoint: `save_point_id`, `status` (`pending_review` or `reviewed`), `report_artifact_path`, `checkpoint_policy`, `auto_outcome`, `pending_manual_scene_ids`, `sampled_review_status`, `sampled_review_count`, `reader_sim_engagement` |

Scene `phase` is `pending`, `draft_saved`, `changes_committed`, or
`beats_annotated`.

| Status field | Values |
|---|---|
| `verify_status` | `clean`, `findings`, `parked_findings`, `error` |
| `mine_status` | `staged`, `skipped`, `model_output_rejected`, `error` |
| `replan_status` | `staged`, `skipped`, `no_targets`, `no_summary`, `model_output_rejected`, `error` |
| `auto_outcome` | `approved`, `blocked`, `manual` |
| `sampled_review_status` | `pending_dual_persona_review`, `complete`, `pending_manual_review`, `incomplete` |
| `reader_sim_engagement[].engagement` | `high`, `steady`, `dipping`, `unparsed`, `skipped` |
| `reader_sim_engagement[].reading_status` | `read`, `partial`, `unparsed` or `skipped` for this chapter at the checkpoint. Older readings can lack coverage evidence and omit this field. |
| `reader_sim_engagement[].decision` | `continue`, `pause` or `stop` when the reader stated a preference |

## Verify and revise

Set `max_revise_attempts` to `1` or `2` to add a verify step between draft and
commit. With `0` (the default), a saved draft goes straight to commit.

Verify runs 16 scene-scoped checks with no model call: `retcon_reachability`,
`knowledge_timing`, `chronology`, `temporal_coherence`, `quantity_drift`,
`currency_consistency`, `affordability`, `tone_consistency`,
`content_boundary_compliance`, `secret_leak`, `canonical_fact_consistency`,
`canonical_fact_prose_drift`, `world_rule_semantic_drift`, `voice_drift`,
`style_compliance`, and `anti_slop`. A finding at `warning` or `error` sends the
scene to a bounded `revise scene (attempt N)` step:

| Scene rating | Mode on this call | Who revises |
|---|---|---|
| General, Teen or Mature | `hybrid` or omitted | Spindle returns `Host revision required for scene C.S (revision attempt N)` with up to 12 findings. Read the current manuscript as described below. Re-save the revision with `authoring_save_scene_draft` and the current `handoff_id`. This counts the attempt and resets verification. |
| Explicit | Any | Spindle sends the revision to the `draft` route cleared for Explicit scenes. If coverage is missing, configure the route and retry `authoring_execute_next`. |
| General, Teen or Mature | `agent` | Spindle sends the revision to the `draft` route for that rating. |

For a host revision, always ask `authoring_execute_next` for the current offer
after findings. An offer issued before the upgrade may need to be reissued.

1. Call `prepare_scene` with `intent=revise` and the project, branch, scene
   and placement in the offer.
2. Read `bible://{scene_id}` using the complete scene ID, such as
   `bible://scene:example`. Match `draft_source_revision` to the offer. If
   it differs, discard the reply and get a fresh offer. The preparation can
   omit or shorten `existing_prose`.
3. Edit the resource's `full_text` and keep unaffected passages intact.
   Save the complete revision at the same placement and approved rating
   with the current `handoff_id`. An ID belongs to its offer. Never attach
   an old reply to a newer ID.

A continuity-only `_keep_existing_` repair keeps the manuscript. The approved
rating can be stricter than the saved rating. Spindle rejects a downgrade.
After interrupted publication, first call `authoring_execute_next`. If it
requests recovery, resubmit the original metadata and continuity package
with `_keep_existing_`. Spindle checks that the manuscript and package still
match the accepted save. If the manuscript changed or an older pending save
has no matching evidence, review the saved text and deliberately restart
the revision or request a redraft.

A routed revision uses up to 12 lines of findings. Anti-slop findings add a
rewrite-from-beats instruction. The same revision limit applies to both modes.

If an accepted routed revision replaces a competing host handoff, Spindle
retires that handoff when it publishes the revision. A later host handoff for
that scene includes a `handoff_id`. Regenerate the draft against the new
handoff and pass its ID to `authoring_save_scene_draft`. You can ask for the
same current handoff again to retrieve its ID. Saving the manuscript consumes
the ID. The run waits for that save to publish its continuity package before
it can issue another handoff for the scene. If publication is interrupted,
resubmit the verified package with `full_text: "_keep_existing_"` to keep the
saved prose and finish the same revision attempt.

The loop always ends. If a re-verify finds the same findings, the scene is
parked as `parked_findings` with the detail "unchanged after revision" instead
of being revised again. When the attempts run out, the remaining findings are
parked as `N finding(s) parked after K revision(s)`. A parked scene still
commits, and the checkpoint's consistency pass over the range runs the same
checks again, so parked findings surface there. Verify never blocks the run.

## Checkpoint policies

| Policy | What clears the checkpoint |
|---|---|
| `manual` (default) | You: deep `check_consistency`, `authoring_record_checkpoint_audit`, `run_dual_persona_review` with `rounds: 2` for each sampled scene, then `authoring_review_checkpoint` |
| `auto_advisory` | Spindle approves when the deep check has no errors and no warnings. `info` findings are allowed |
| `auto_strict` | Spindle approves only when the deep check has no findings of any severity and no `anti_slop` finding |

Under an auto policy, the call that creates the checkpoint blocks the run as
usual, and the next `authoring_execute_next` runs the automation. It runs the
deep `check_consistency`, records the audit, runs the sampled dual-persona
reviews (2 rounds) on the `review` route, runs
[reader simulation](#reader-simulation), and then decides from the deep check's
severity counts. Reviews and reader simulation are reported but don't change
the verdict.

Both auto policies need the `review` route to clear every rating in the range.
When a configured review agent doesn't, `authoring_start_run` refuses to start
and names the policy, the route, and the uncovered rating. The deep check's
model-backed tiers run on the same `review` route, so this one check covers
them too. With no agent config, the built-in local `review` route passes the
check and the automation runs on that local stand-in.

A one-chapter run with `auto_advisory` and no agent config cleared its
checkpoint like this:

```json
{"executed_action": "auto-checkpoint approved chapters 4-4 under auto_advisory", "message": "Checkpoint 4-4 auto-approved under auto_advisory (0 blocking findings).", "next_action": "complete", "run_id": "authoring_run:01m9b5rqxwe82c5wykx0mh4c1p", "status": "completed"}
```

On approval, the run stores the directive `[After Ch 4] auto-approved under
auto_advisory: 0 blocking findings` (bookkeeping that never reaches a prompt),
sets `auto_outcome` to `approved`, and emits `checkpoint_auto_approved` with
the severity counts, here `{"error":0,"info":6,"warning":0}`. Otherwise
the checkpoint blocks with the full report, emits `checkpoint_blocked`, and
stays `pending_review`, so `authoring_review_checkpoint` still clears it by
hand. Block reasons:

| Reason | Cause |
|---|---|
| `auto_advisory_findings: errors=N warnings=N info=N` (or `auto_strict_findings`) | The deep check found blocking findings |
| `deep_consistency_failed`, `deep_consistency_in_progress` | The deep check failed or is still running |
| `record_audit_failed` | The audit couldn't be recorded |
| `sampled_review_in_progress` | A review is still running after its first round; the checkpoint never treats a partial review as complete |
| `review_dispatch_failed`, `record_sampled_reviews_failed` | A review couldn't be sent or recorded |
| `pending_manual_review` | A sampled scene's rating isn't cleared on the `review` route |

That last case is the explicit manual fallback. If the `review` agent isn't
cleared for a sampled scene's rating, for example after an agent config change
and a restart, the scene is marked pending-manual and is sent nowhere else. The
other reviews and the deep audit still run and are recorded. The checkpoint
blocks with `auto_outcome: "manual"` and lists the scenes in
`pending_manual_scene_ids`, so you can review them by hand.

## Reader simulation

Under an auto policy, the checkpoint also runs a cumulative reader simulation.
The reader sees the public `reader_contract.promise`. Keep that pitch
spoiler-free. Spindle uses the pitch, genre and project type to select
reading questions. Writer style notes and boundaries stay out of this
request. The reader follows the chapters in order with `read_episode`,
carrying notes forward. It can flag, for example, when two chapters ask
the protagonist to make the same choice with the same consequences.

| Detail | Behavior |
|---|---|
| Route | `reader_sim`, falling back to `review` only when no `reader_sim` route exists |
| Rating | The strictest rating among the chapter's scenes and the reader's prior memory, checked at the same chokepoint as every other pass |
| Memory | Stored as reader memory records. Notes are cut to 4000 bytes, keeping the start. Up to 12 open questions of up to 240 bytes each |
| Unread chapters | Earlier chapters the reader never read are flagged as unknown |
| Caching | A chapter whose source hasn't changed reuses its earlier read |
| Rating boundary | Open questions surface as active threads in later scene context. From an explicit chapter into a lower-rated one, only `safe_open_questions`, filtered to non-explicit questions, cross over |
| Run notes | The generation selected by `notes_artifact_path` holds `updated_through_chapter`, the current `notes`, and a `history` entry per chapter (`range`, `engagement`, `concerns_count`) |
| Report | `reader_sim.chapters` includes engagement, concerns, any skip reason and the memory trace. When available, `decision` and `decision_reason` capture the reader's choice and explanation. Find the run notes at `reader_sim.notes_artifact_path`. |

Reader simulation is advisory. A chapter the route can't serve, or
a transport failure, is skipped with a reason naming the route and rating, and
the pass continues. A skip never marks scenes pending-manual. A dipping
engagement or a warning concern is a craft signal for the assistant to weigh
at triage.

A simulated reaction is evidence from a particular model reading. It does
not establish human preference. A current `read_episode` response may include
`outcome.reactions` with a decision (`continue`, `pause` or `stop`), a reason
and observations about curiosity, confusion, setup or payoff. When present,
`evidence` links an observation to the exact passage in a scene. Check the
quote and the surrounding text before choosing an edit. An older response can
lack these fields. An unknown engagement value never counts as `dipping`.

Check `memory.chapter_coverage.gaps` and `memory.unread_prior_chapters`.
`partial` means the model saw available prose with gaps. Short passages can
contribute to a local reaction while remaining below the project's minimum
for a complete scene. Partial notes stay out of the cumulative memory. A
complete response to one chapter can still have gaps earlier in the book.
The [whole-book review](book-review.md) shows this distinction. Reread
affected chapters after a change before relying on the reactions.

## Canon mining

With `mining_policy: "propose_all"`, a `mine canon` step runs between commit
and beat annotation. `mine_scene_canon` reads the committed scene and stages
canon deltas, which you approve with `list_canon_deltas` and
`decide_canon_deltas`. The step uses the `mine` route, and falls back to
`review` only when no `mine` route is configured. A `mine` agent that isn't
cleared for the scene's rating means a skip, not a fallback.

The outcome lands in `mine_status` with a `mine_detail`: `staged`, `skipped`,
`model_output_rejected`, or `error`. Mining never blocks the run, and anything
but `staged` emits `pass_skipped`. Prepare's mining check passes when either
the `mine` or the `review` route clears each planned rating, so a run can
still skip mining for a rating whose `mine` agent isn't cleared.

## Living outline

With `replan_policy: "propose_all"`, a `replan future plans` step runs after
each chapter summary and before that chapter's checkpoint. `replan_chapter`
compares what the chapter actually did (its summary and key events, beat
annotations, and current promise and arc states) with the plan of every later
chapter in the same book that has a plan and no drafted scenes, and stages plan
amendments. The outline follows the story, never the reverse.

The pass reads summaries and metadata only, never scene prose, so no rating
clearance applies. It tries the `replan` route, then `review`, then skips. It
runs at most once per chapter and never blocks. The outcome lands in
`replan_status` with `replan_detail`. A pass that stages amendments emits
`replan_proposed` with the amendment count; any other outcome emits
`pass_skipped`.

Spindle never applies an amendment on its own. Review the queue with
`list_plan_amendments`, filtering by `status` (`staged`, `applied`, `rejected`,
`superseded`) or by `book_number` with `source_chapter`, and read each
`rationale`. Decide a batch with `decide_plan_amendments`:

| Decision field | Meaning |
|---|---|
| `amendment_id` | The amendment to decide |
| `action` | `apply` or `reject` |
| `edit` | Optional corrected payload. Applied and recorded on `apply`; recorded but not applied on `reject` |
| `note` | Optional note, echoed in the result |

`decided_by` defaults to `operator`. Every decision is checked before any
write, and one failure aborts the whole call with zero writes. An amendment
whose target chapter has any scene on the active branch at decision time is
rejected, so drafted chapters are never rewritten by the outline.

An applied amendment goes through the normal plan write path (`plan_chapter`,
or `create_narrative_promise` for a `promise_followup`). Before writing,
Spindle stores the affected plan slice in the amendment's `prior_state` and
increments `plan_revision`, so the outline keeps a history you can roll back
from by hand. Active runs reseed their rows for that chapter so they follow the
amended plan. Each decision returns `applied`, `rejected`, `failed`, or
`not_reached`. A write failure mid-batch stops there: earlier applies stay
applied and the failed amendment stays staged.

## Draft modes and routing

In the default `hybrid` mode, your client writes General, Teen, and Mature
scenes with Spindle context and saves them with `authoring_save_scene_draft`.
The book's voice stays in your conversation, and the save requires the same
continuity package a routed draft produces. Explicit scenes always go through
the `draft` route.

Pass `mode: "agent"` to `authoring_execute_next` to route non-explicit
drafting and revision through the `draft` route too. Use it for automated tests
and batch runs, or when you ask for full offload; it isn't meant for normal
interactive writing.

A routed draft needs an active, non-local agent that declares the scene's
rating. With `draft_mode: "legacy_json"` (the default), the draft route returns
prose and the continuity package together as JSON.

### Decoupled prose drafting

`draft_mode: "decoupled_prose"` separates the writing from the JSON extraction:

1. Pass 1, on the `draft` route, writes plain prose. Its prompt comes from
   `get_chapter_briefing` and `get_scene_context` and includes a
   `## DIRECTOR'S CARD` (scene placement and whether it closes the chapter,
   POV, the POV character's drive, entry emotion, setting, and a mandatory
   transition when the previous scene ended somewhere else), the project style
   and voice contract, `## VOICE ANCHORS & ANTI-SLOP` from the scene's voice
   samples (including anchors saved with `save_voice_anchor` and listed with
   `list_voice_anchors`), and `## AVOID REPEATING (RECENT PROSE MEMORY)`. The
   model returns raw UTF-8 prose. If it stops at its token limit, Spindle
   continues with `continue_generation` for up to 8 rounds and stitches the
   fragments. Empty output that hits `max_tokens` twice is reported as hidden
   reasoning tokens eating the budget.
2. Pass 2 extracts the continuity changes, canonical facts, beats, and summary
   from that prose. It uses the first active non-local agent on the `extract`,
   `mine`, or `draft` route that is cleared for the scene's rating. It gets one
   repair retry that cites the parse error, and the pass-1 prose is kept
   across retries. Active evolving fact keys from the chapter briefing guide
   the extraction.
3. When verify finds problems, revisions get the raw prose and the targeted
   findings rather than a JSON wrapper.

Decoupled mode is skipped when the draft route is a `grok-cli` agent, which
pulls its own context over MCP.

## Explicit offload rules

Every automated pass that carries scene prose goes through one rating-gated
chokepoint: drafting, decoupled pass-2 extraction, revision, canon mining,
dual-persona review, reader simulation, and the model-backed deep tiers of
`check_consistency` (the intra-scene temporal check and the semantic world-rule
check). A scene's prose never goes to an agent that doesn't declare the
scene's rating.

A pass that can't serve a rating skips and says why rather than downgrading:

| Pass | What a rating gap produces |
|---|---|
| Canon mining | `mine_status: "skipped"` naming the rating, and a `pass_skipped` event |
| Sampled checkpoint review | A pending-manual scene; the checkpoint blocks |
| Reader simulation | A skipped chapter entry naming the route and rating |
| Deep `check_consistency` tiers | One `info` finding naming the route and rating |
| Routed drafting | The step fails. Prepare reports a configured draft agent that lacks a planned rating |

Mining, reader simulation, and deep-check skips never block the run. Verify
makes no model call, and the run journal
carries IDs and counts, never prose. The integration test
`explicit_offload_contract_no_explicit_prose_to_uncleared_agent` drives a mixed
General and Explicit run and checks that no request containing explicit prose
or briefs reaches an uncleared agent. See
[Per-rating routing](spindle-agent-config.md#per-rating-routing-explicit-content-offload)
and [Spindle evolution design](spindle-evolution-design.md).

## Genre craft signals

Spindle builds a style directive from the project's genre, project type,
reader contract (promise, style notes, boundaries), style world rules, and
narrator voice. From it, it infers a `StyleIntent` (comedy, fast pacing, hook
endings or declined hooks, progression fantasy, LitRPG, sci-fi, explicit
fiction, webseries, literary) that tunes the prose checks:

| Check | Fires when |
|---|---|
| `fade_to_black_drift` | The reader contract promises explicit content, the scene is rated Explicit, and the prose fades out |
| `litrpg_stat_wall` | Stat tables drown out the scene prose in a LitRPG book |
| `deflating_chapter_ending` | A chapter-closing scene deflates in a book that wants hook endings, or in a webseries that doesn't decline hooks |

The same intent picks the Target Reader genre lenses in
`run_dual_persona_review`.

## Where run state lives

| Table | Holds |
|---|---|
| `authoring_run` | The run: project, branch, chapter range, checkpoint interval, policies, `draft_mode`, editorial directives, status, timestamps |
| `authoring_run_chapter` | Chapter progress, plan, synopsis, POV character, summary artifact |
| `authoring_run_scene` | Scene progress: characters, location, rating, phase, scene ID, verify, revise, and mine tracking, artifact paths |
| `authoring_checkpoint` | Checkpoint ranges, status, auto verdicts, report paths |
| `authoring_run_event` | The append-only run journal |

Each new run stores its files under `.spindle/artifacts/authoring-runs-v1/<run-directory>/`.
Checkpoint save points are under `.spindle/save-points/`. Scene, summary and
report paths in the run are relative to its artifact directory. The filenames
include the generation's digest. Checkpoint reports also link the reader notes
for that generation.

SQLite selects a generation after the complete file is published. Read the
current paths from `authoring_status` after an update or retry. Older generations
remain available for recovery. Backup and restore the artifact directory with
the database.

Each draft package belongs to a particular manuscript write. If a host
save was interrupted, check the saved prose and run status. For a redraft,
follow [replacement recovery](#advance-or-redraft-a-scene-by-hand). For an
ordinary host save, use `_keep_existing_` with the verified continuity package
when Spindle requests it. A continuity retry reuses the outcome already written
for that draft generation.

If Spindle cannot identify a pending legacy save, restore the selected package
from a matching backup and review the current manuscript before retrying.
A receipt for the scene alone cannot establish which draft is safe to publish.

Older runs can reference a shared artifact directory. An unstamped scene file
there can have the right position and still come from another run. If Spindle
reports ambiguous ownership, compare the manuscript and the saved continuity
package. Use `authoring_save_scene_draft` with `_keep_existing_` and the verified
package to rebuild the artifact from the persisted prose, or reconstruct the
checkpoint from the manuscript. The shared files remain available for inspection.

The standalone `spindle-harness` command keeps the same kind of run state in a
state file. See [Harness and console](spindle-harness-usage.md).

## Run journal and live events

Each run appends one journal row per observable transition. The journal is a
timeline; `authoring_status` stays the source of truth. A journal write that
fails is logged at `warn` and never fails the step, so treat the journal as
very likely but not certainly complete.

| Kind | Payload |
|---|---|
| `run_started` | `book_number`, `start_chapter`, `end_chapter`, optional `mining_policy`, `revise_policy` |
| `scene_drafted` | `chapter`, `scene_order`, `scene_id`, `origin` (`host` or `agent`), optional `anti_slop` |
| `scene_verify_completed` | `chapter`, `scene_order`, `scene_id`, `verdict`, `finding_counts`, optional `anti_slop` |
| `scene_revised` | `chapter`, `scene_order`, `scene_id`, `attempt`, `directive_finding_count` |
| `scene_committed`, `beats_annotated` | `chapter`, `scene_order`, `scene_id` |
| `scene_mined` | `chapter`, `scene_order`, `scene_id`, `mine_status`, `staged_count` or `skip_reason` |
| `chapter_summarized` | `chapter`, `summary_artifact_path` |
| `replan_proposed` | `chapter`, `amendment_count` |
| `checkpoint_created` | `start_chapter`, `end_chapter`, `save_point_id`, `sampled_scene_ids` |
| `checkpoint_auto_approved` | `start_chapter`, `end_chapter`, `policy`, `finding_counts` |
| `checkpoint_blocked` | `start_chapter`, `end_chapter`, `reason` |
| `checkpoint_reviewed` | `start_chapter`, `end_chapter`, `directive_count` |
| `pass_skipped` | `pass`, optional `chapter` and `scene_order`, `reason` |
| `run_blocked`, `run_resumed`, `run_paused`, `run_completed` | optional `reason` |
| `deltas_decided` | Reserved; not emitted |

The kinds and payload keys are fixed by
[ADR 0002](adr/0002-authoring-run-event-journal.md), whose section D2 lists
them. Payloads carry IDs, artifact paths, counts, and enums, never prose, fact
text, evidence, or model output (D3.1), so the stream is safe on a shared
screen. The `anti_slop` object holds `hard_count`, `soft_count`, `hard_ids`,
and `soft_ids`; soft IDs such as `solitary_fade` never mean a failed save.
Consumers must ignore kinds and payload keys they don't know (D3.2).

### Stream a run over SSE

Run the server in HTTP mode with `SPINDLE_HTTP_ADDR` set to a loopback address
(any other address needs `SPINDLE_HTTP_ALLOW_NONLOOPBACK=1`). It serves the
journal at `GET /events?topic=run:<authoring_run_id>`, and the `/console`
timeline renders it, including the `anti_slop` summary. In this example,
`$ADDR` is the address you gave `SPINDLE_HTTP_ADDR`:

```bash
curl -N -H 'Last-Event-ID: 11' \
  "http://$ADDR/events?topic=run:authoring_run:01m9b4pyhb3x55vtpqx8kphw0v"
```

```text
id: 12
event: checkpoint_created
data: {"end_chapter":2,"sampled_scene_ids":["scene:01M9B4QDWYH1XCJ3KHF0JJ91HP","scene:01M9B4QE1TXMSP32183V7JRWFE"],"save_point_id":"save_point:01M9B4QE534TEC5N86W5P367BJ","start_chapter":1}

id: 13
event: run_blocked
data: {"reason":"blocked"}

id: 14
event: checkpoint_reviewed
data: {"directive_count":1,"end_chapter":2,"start_chapter":1}

id: 15
event: run_completed
data: {}
```

Each frame's `id` is the event's `seq`, `event` is the kind, and `data` is the
payload. `seq` is dense and starts at 1 for each run, so `Last-Event-ID`
resumes exactly: the server replays rows after that `seq`, then follows new
rows on the snapshot polling cadence. Without a `topic`, `/events` streams the
model-routes snapshot instead. An unknown topic scheme or a malformed run ID
returns `400`. A well-formed run ID with no events is a valid empty stream.

## Anti-slop project config

The agent config (`.spindle/config.toml` or `spindle.toml`) can carry an
`[anti_slop]` table. Empty or missing means the shelf pack defaults. The
overlay applies wherever the fiction scan runs, including the save and the
verify step:

```toml
[anti_slop]
disable = []                     # shelf IDs to skip
soften = []                      # hard shelves to treat as soft
promote_to_hard = []             # soft shelves to treat as hard
experimental_structural = false  # StoryScope-inspired notes, off by default
```

The product rules still hold. The scan covers fiction only. `said_bookism`
stays soft unless `promote_to_hard` lists it. `auto_strict` blocks on any
`anti_slop` finding. A rewrite-from-beats revision runs at most one or two
passes. The save never fails on anti-slop hits, even for a promoted shelf; a
hard hit over its limit fails closed only in the verify step. Chapter-scoped
limits count earlier scenes in the same chapter. Edits you make to AI prose
teach suppressions, so a phrase you kept stops being flagged. Check the scanner
with `python3 evals/anti_slop.py self-test` (schema and drift) and
`python3 evals/anti_slop.py regress`. See [Fiction anti-slop](fiction-anti-slop.md).

## Troubleshooting

<details>
<summary>authoring_execute_next fails with "missing routing rule for route 'draft'"</summary>

The next scene needs a routed draft (it is rated Explicit, or you passed
`mode: "agent"`) and the agent config has no `draft` route. Add one whose agent
declares the scene's rating. Prepare can still report the range as ready with
no agent config at all, so configure routes before the run reaches an explicit
scene.

</details>

<details>
<summary>The save fails with "stale host draft handoff"</summary>

The chapter plan changed after the draft step was handed out, for example
because a plan amendment was applied. Call `authoring_execute_next` again to
get a fresh handoff, then save.

</details>

<details>
<summary>authoring_review_checkpoint keeps refusing</summary>

Read the error. It names what is missing: the deep audit, a sampled review
that isn't `current` with two rounds, or a directive that defers a fixable
finding. Fix the prose instead of writing "fix later", and keep directives
about later chapters.

</details>

<details>
<summary>A mine, review, or reader pass comes back skipped</summary>

The route's agent isn't cleared for that scene's rating, or no route exists.
`mine_detail`, `skipped_reason`, or the `info` finding names the route and
rating. Add the rating to the agent's declared ratings, or route that pass to
an agent that has it, and restart the server.

</details>

<details>
<summary>The run says it is paused</summary>

`authoring_cancel_run` paused it, and nothing resumes a paused run. Start a
new run over the remaining chapters; it adopts chapters that are already
finished.

</details>

## Related pages

- [Concepts](concepts.md): where authoring runs fit in Spindle
- [Agent configuration](spindle-agent-config.md): routes, ratings, and providers
- [Fiction anti-slop](fiction-anti-slop.md): the shelves the scan checks
- [Harness and console](spindle-harness-usage.md): the standalone batch CLI and the console
- [ADR 0002](adr/0002-authoring-run-event-journal.md): the run journal
- [ADR 0003](adr/0003-plan-amendment-classes.md): plan amendment classes
- [Spindle evolution design](spindle-evolution-design.md): the design behind verify, mining, replanning, and reader simulation
