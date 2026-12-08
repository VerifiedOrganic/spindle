[Spindle](../README.md) › [Docs](README.md) › Style profiles

# Style profiles

A style profile is an abstract description of how a body of prose reads,
measured from Markdown files already on your disk: earlier chapters, a draft,
or an export of a serial you have the right to use. Spindle measures sentence
and paragraph length, dialogue, punctuation, and pronoun use in Rust, then asks
the `style_analyze` model route to turn those numbers and capped samples into
guidance on POV, tense, pacing, diction, dialogue, and do/avoid rules. The
saved profile card holds metrics, guidance, and file fingerprints, never the
source text. From there you can apply it to drafting, check prose for drift,
plan and patch revisions, roll any of it back, rebuild it when the sources
change, and teach it from your own edits.

| If you want to | Go to |
|---|---|
| Derive a style from your own Markdown | [Create a profile](#create-a-profile) |
| Put a profile's guidance into drafting and review | [Apply a profile](#apply-a-profile) |
| Undo an apply | [Roll back an apply](#roll-back-an-apply) |
| See how far a scene, chapter, or passage has drifted | [Check for drift](#check-for-drift) |
| Turn drift into edit steps and rewrite examples | [Plan a revision](#plan-a-revision) |
| Let a model revise scenes, with evaluation and rollback | [Patch scenes to the profile](#patch-scenes-to-the-profile) |
| Rebuild a profile after editing its sources | [Refresh a profile](#refresh-a-profile) |
| Feed your edits of AI drafts into the profile | [Learn from your edits](#learn-from-your-edits) |
| Look up a tool, field, or error | [Tools](#tools), [Profile card](#profile-card), [Errors](#errors) |

> [!NOTE]
> Output on this page comes from a fresh book workspace whose corpus is the
> four fixtures in `testdata/style/`, with `style_analyze` bound to an agent
> that could not be reached. That is why guidance is empty and the profile is
> `needs_review`. Metrics, findings, and errors are real. Paths are shortened
> to `~/books/my-book` and long output is trimmed with `...`.

## How a profile moves

```mermaid
flowchart TB
  md["Markdown corpus<br/>inside the workspace"] -->|"create_style_profile_from_markdown"| prof["Style profile"]
  md -->|"check_style_profile_sources"| report["Staleness report"]
  report -->|"refresh_style_profile"| prof
  prof -->|"apply_style_profile"| contract["Style contract<br/>narrator voice, style notes, style rule"]
  contract -->|"rollback_style_profile_application"| prior["Previous style contract"]
  prof -->|"check_style_against_profile"| drift["Drift findings"]
  drift -->|"plan_style_revision"| plan["Revision plan"]
  prof -->|"create_style_revision_patch"| patch["Proposed patch"]
  patch -->|"evaluate_style_revision_patch"| verdict["Evaluation"]
  patch -->|"apply_style_revision_patch"| saved["Revised scenes<br/>and audit row"]
  saved -->|"rollback_style_revision_patch"| restored["Prior scene prose"]
```

A refresh never overwrites a profile. It saves a new, linked version.

## What stays out of scope

You are responsible for how the files reached your disk and whether you may
use them. Spindle reads local Markdown only: it doesn't download URLs, verify
ownership or license, or read EPUB, DOCX, PDF, or HTML (convert those to
Markdown first). A profile describes the narrator and prose style of the whole
project, not one character's voice. It doesn't imitate a named author, reuse
distinctive source phrasing, store the corpus, or detect plagiarism.

> [!TIP]
> For concrete on-voice examples and anti-examples, which a profile never
> holds, pin branch-scoped `VoiceAnchor` entries with `save_voice_anchor` and
> review them with `list_voice_anchors`. Drafting packets put rating-cleared anchors
> ahead of profile guidance. Saves and commits also run `StyleDirective::scan`
> checks such as `fade_to_black_drift`, `litrpg_stat_wall`, and
> `deflating_chapter_ending`.

## Before you start

### Load the style tools

The default `workflow-write` profile has no style tools. All 17 are in the
`style` profile (44 tools) and `full`; `revision` and `workflow-authoring`
carry only `refresh_style_profile`. Switch with `use_profile`
(`{"profile": "style"}`) or start the server with
`SPINDLE_TOOL_PROFILE=style`. See [Tool profiles](tool-profiles.md). Every
style tool takes an optional `project_id` that defaults to the session's
active project.

### Bind the style routes

`style_analyze` builds and refreshes profiles. `style_revise` writes patch
prose and a plan's optional rewrite examples. Every other style tool is
deterministic and calls no model.

> [!IMPORTANT]
> With no agent bound, both routes refuse instead of inventing guidance, even
> for `metrics_only` profiles, whose metrics still go to `style_analyze`:
>
> ```text
> Error: no model configured for route 'style_analyze' - configure an agent in .spindle/config.toml
> ```

Bind both in `.spindle/config.toml`. A model on localhost keeps the corpus on
your machine:

```toml
[[agents]]
id = "style-local"
name = "Local style model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"

[[routing]]
route = "style_analyze"
agent = "style-local"

[[routing]]
route = "style_revise"
agent = "style-local"
```

Run `spindle-mcp configure-agents` to validate the file, then restart the
server. See [Agent configuration](spindle-agent-config.md#style-routes-and-privacy).

### Put the corpus inside the workspace

Spindle reads sources only under the data directory and its parent. In a
project-local workspace that is `.spindle/` and the book folder holding it,
so a `corpus/` folder beside `.spindle/` works. No setting adds roots.
Relative paths resolve against the server's working directory and are stored
as given, so checks and refreshes resolve them the same way.

## Create a profile

Point `create_style_profile_from_markdown` at files, or at a folder:

```json
{
  "profile_name": "Season 1 reference style",
  "source_paths": ["corpus/season-1"],
  "recursive": true,
  "include_globs": ["**/*.md", "**/*.markdown"],
  "apply": true
}
```

| Input | Default | Effect |
|---|---|---|
| `profile_name`, `source_paths` | required | Profile name, and files or folders inside the [allowed roots](#put-the-corpus-inside-the-workspace). A named folder lists its own Markdown files |
| `recursive` | `false` | Also walk subfolders |
| `include_globs`, `exclude_globs` | none | `*` and `?` wildcards matched against the full path or file name. A leading `**/` also matches the bare file name |
| `max_files` | `100` | Files beyond this count, in path order, are dropped |
| `max_bytes_per_file` | `10485760` (10 MiB) | Larger files are skipped |
| `max_total_words` | `200000` | A file that would push the corpus past this is skipped |
| `source_sample_word_budget` | `12000` | Words of source prose sent to `style_analyze` |
| `metrics_only` | `false` | Send statistics only, no prose |
| `apply`, `application_mode` | `false`, `merge` | Apply right after saving, in this [mode](#apply-modes) |
| `force_apply` | `false` | Apply despite a quality classification other than `ready`, and pass `force` to the apply |

Spindle checks every path against the roots, collects `.md` and `.markdown`
files in path order under the [file rules](#path-and-file-safety),
[normalizes and chunks](#markdown-normalization-and-chunking) them, and
computes the [metrics](#corpus-metrics). It sends the metrics and capped
samples to `style_analyze` with a JSON schema, retries once with a repair
prompt if the reply doesn't parse (see [The analysis prompt](#the-analysis-prompt)),
scores [quality](#quality-report), saves the profile, and applies it if asked.

If synthesis returns nothing usable, the call fails and saves nothing. The
exception is `metrics_only`, which saves the profile at `needs_review`, as
here:

```json
{
  "applied": false,
  "profile": {
    "corpus": {
      "analyzed_source_count": 4,
      "chunk_count": 4,
      "skipped_source_count": 0,
      "source_refs": [{"canonical_path": "~/books/my-book/corpus/dialogue-heavy-scene.md", "included": true, "word_count": 75, ...}, ...],
      "total_words": 276,
      "warnings": ["The corpus is thin (under 3,000 words). Style metrics and synthesis may be less reliable."]
    },
    "metrics": {
      "average_sentence_words": 7.096774193548387,
      "dialogue_word_ratio": 0.21363636363636362,
      "top_functional_markers": ["jake", "said", "back", "level", "loop", ...],
      ...
    },
    "model_receipt": null,
    "profile_id": "style_profile:01M9B724WPFADYC2KPVVA9DXQB",
    "quality": {"classification": "thin", "confidence_score": 0.4818930121339905, ...},
    "source_policy": {"allowed_roots": ["~/books/my-book/.spindle", "~/books/my-book"], "source_text_persisted": false, ...},
    "status": "needs_review"
  }
}
```

Two labels describe a profile. `status` is `ready` when synthesis produced
guidance and `needs_review` when it didn't (`failed` exists but nothing sets
it). `quality.classification` is `ready`, `thin` (under 3,000 words), or
`inconsistent` (chunks vary too much), and gates `apply: true` (see
[Apply gates](#apply-gates)). Aim for 3,000 words or more in one consistent
voice.

## Inspect and compare profiles

`list_style_profiles` returns every unarchived profile, newest first.
`get_style_profile` returns one card by `profile_id`, archived or not. Both
are also [resources](#resources).

`compare_style_profiles` takes two unarchived profiles, `profile_id_a` and
`profile_id_b`, and returns `metric_deltas` (B minus A),
`guidance_differences` (whether summary, POV, tense, narrator distance, or
voice changed, and the do and avoid rules added and removed), and
`likely_material_change` with `change_reasons`. A change is material when POV
or tense differ, average sentence length moves by more than 3 words, average
paragraph length by more than 10, or the dialogue word ratio by more than
0.15.

## Apply a profile

`apply_style_profile` writes a profile into the style contract that drafting
already reads. It is an ordinary project mutation, not a hidden side channel:

```json
{"profile_id": "style_profile:01M9B724WPFADYC2KPVVA9DXQB", "mode": "merge"}
```

| What changes | How |
|---|---|
| Narrator voice | Replaced by the profile's `guidance.narrator_voice`, in either mode |
| `ReaderContract.style_notes` | Gains the summary, a `Do: ...` note per do rule, and an `Avoid: ...` note per avoid rule, each tagged `(Style Profile: <profile_id>/<profile name>)` |
| `style` world rule | With a non-empty `prompt_snippet`, the active branch's rule named `<name>` or `Style Profile: <name>` takes the snippet as its description. With no such rule, Spindle creates `Style Profile: <name>` |
| Validator caches | `style_compliance` and `world_rule_semantic_drift` are invalidated |
| Active profile | `active_style_profile_id` points at this profile |
| Audit | A row in `style_profile_application` with the before and after state |

Those surfaces feed `StyleDirective::assemble`, the single source for scene
context, the save gate, the `style_compliance` validator, and dual-persona
review. `save_scene_draft` (which `revise_scene` saves through) and
`commit_scene` scan new prose against it. The active profile's do rules,
snippet, and narrator notes also feed the drafting packet's `voice_samples`,
its avoid rules feed `scene_negatives`, and its rules can adjust anti-slop
shelves (see [Fiction anti-slop](fiction-anti-slop.md#packet-fields)). The
corpus itself never reaches a drafting prompt.

### Apply modes

`mode` is a `StyleProfileApplyMode`:

| Mode | Style notes |
|---|---|
| `merge` | Appends the profile's notes, skipping case-insensitive duplicates |
| `replace_generated_style_notes` | Removes every note tagged `(Style Profile: style_profile:...)`, from any profile, keeps your own notes, then adds the new ones |

### Apply gates

| Gate | Checked by | Blocks when | Override |
|---|---|---|---|
| Quality | `create_style_profile_from_markdown` with `apply`, `refresh_style_profile` with `apply_after_refresh` | `quality.classification` isn't `ready`. Checked before saving, so nothing is saved | `force_apply: true` |
| Status | `apply_style_profile` | `status` isn't `ready` | `force: true` |
| Guidance | `apply_style_profile` | No summary, narrator voice, snippet, or rule | `force: true` |
| Archive | Every tool that uses a profile | `archived_at` is set | None |

Forcing a profile with no guidance, such as a metrics-only profile kept for
drift checks, only makes it active: narrator voice, notes, and world rules
stay as they are. When an apply fails after a create or refresh saved the
profile, the profile stays saved and a refresh's edit candidates stay
consumed.

The output carries the resulting `narrator_voice` and
`reader_contract_style_notes`, the `style_rule_id`, and
`invalidated_validator_findings`. Pass `dry_run: true` to preview an apply with
no writes, no activation, no cache invalidation, and no audit row; the count is
then 0, and `preview` holds the narrator voice before and after, notes added
and removed, `style_rule_action` (`create`, `update`, or `no_op`), and the
caches a live apply would invalidate.

### Roll back an apply

`list_style_profile_applications` lists applies newest first, with
`rollback_status` `not_rolled_back` or `rolled_back`. Pass an `id` as
`application_id` to `rollback_style_profile_application`. It restores the
captured narrator voice and style notes, deletes a world rule the apply
created or restores the old description of one it updated (`style_rule_action`
`deleted`, `restored`, or `no_op`), invalidates the two caches, and marks the
row rolled back. If the profile is still active, Spindle activates the
profile of the most recent other application that isn't rolled back, skipping
archived profiles, or clears the active profile.

> [!WARNING]
> Rollback writes back the captured style notes wholesale, so notes you added
> or edited after that apply are replaced.

Each apply rolls back once. Applies appear in `list_changes` as kind
`style_apply`, and `undo_change` refuses them as `checkpoint_only`.

## Check for drift

`check_style_against_profile` compares one of `scene_id`, `chapter_id`
(scene by scene), or `raw_text` against `profile_id`, or the active profile
when omitted. It never changes prose.

| Check | `category` | Warns when |
|---|---|---|
| Sentence length | `sentence_length` | Average sentence length is under 0.7 or over 1.3 times the profile's |
| Paragraph length | `paragraph_length` | Average paragraph length is under 0.6 or over 1.5 times the profile's |
| Dialogue | `dialogue_ratio` | Both have dialogue and the dialogue word ratios differ by more than 0.2 |
| Style directive | `scanner_heuristic` | `StyleDirective::scan`, built from the profile's POV, summary, rules, snippet, and narrator voice, flags the prose (`warning` or `info`) |

`summary_score` is `strong_drift` with three or more warnings or any error,
`mild_drift` with one or two, and `aligned` with none:

```json
{
  "findings": [
    {
      "category": "sentence_length",
      "evidence_summary": "Draft average sentence length is 4.0 words, but the style profile average is 7.1 words.",
      "metric_delta": -3.096774193548387,
      "metric_name": "average_sentence_words",
      "severity": "warning",
      "suggested_correction": "Combine short, choppy sentences to flow more naturally."
    }
  ],
  "profile_id": "style_profile:01M9B724WPFADYC2KPVVA9DXQB",
  "summary_score": "mild_drift",
  ...
}
```

## Plan a revision

`plan_style_revision` takes the same targets, runs the drift check, and turns
each finding (warnings first) into an ordered step. A step's `instructions`
are the suggested correction, `target_scope` is `raw_text`, `scene`, or
`chapter`, and `confidence` is `high` for metric findings and `medium` for
scanner findings.

| Input | Effect |
|---|---|
| `metrics_only` | Keeps only the three metric categories and skips rewrite examples |
| `max_suggestions` | Caps findings, steps, and rewrite examples |
| `include_rewrite_examples` | Sends up to 4,000 words of the target, with the profile's POV, tense, voice, and rules, to `style_revise` for up to `max_suggestions` (default 3) `original_prose`, `revised_prose`, `explanation` examples. A failed or unparseable reply leaves them out |

Plans never write or store prose, and `mutates_prose` is always `false`. The
passage above, with `metrics_only: true`:

```json
{
  "drift_summary_score": "mild_drift",
  "mutates_prose": false,
  "steps": [
    {"confidence": "high", "finding_category": "sentence_length", "instructions": "Combine short, choppy sentences to flow more naturally.", "order": 1, "target_scope": "raw_text"}
  ],
  "target_summary": "Raw text target (word count: 12)",
  ...
}
```

## Patch scenes to the profile

A patch is model-revised prose you review before it touches the manuscript.
Creating and evaluating a patch changes and stores nothing. Applying saves
the scenes and an audit row, and rolling back restores the prior versions.

### Create the patch

Pass one of `scene_id` or `chapter_id` (every scene in it), and optionally
`profile_id` (default: the active profile) and `instructions`. Each scene's
first 4,000 words go to `style_revise` with the profile's POV, tense, voice,
and rules. Each patch scene returns `original_word_count`,
`revised_word_count`, `before_hash` and `after_hash` (SHA-256 of the current
and revised text), a `unified_diff` with three lines of context, `hunks`
(`old_range`, `new_range`, `lines`), and `revised_text`, and the output carries a `model_receipt`. `run_evaluation:
true` embeds the evaluation below, honoring `run_validator_preflight` and
`minimum_improvement_score`.

### Evaluate it

`evaluate_style_revision_patch` takes `profile_id` and the patch `scenes`. It
refuses an archived profile, an empty or duplicated scene list, a scene from
another project or off the active branch, a `before_hash` that no longer
matches the scene (`text has changed; patch is stale`), and an `after_hash`
that doesn't match `revised_text`.

It drift-checks the current and revised prose and scores each as warnings
plus three times errors. `improvement_score` is current minus revised; status
is `improved` above zero, `neutral` at zero, `regressed` below, and the
aggregate sums the scenes. Risks are listed alongside and never change the
status:

| `risk_type` | Severity | Raised when |
|---|---|---|
| `increased_style_drift` | `warning` | The revised prose scores worse |
| `large_word_count_swing` | `warning` | Word count changes by 30% or more |
| `empty_revised_prose` | `error` | The revised text is empty |
| `near_empty_revised_prose` | `warning` | Fewer than 5 words or 15 characters |
| `content_rating_change` | `warning` | The detected content rating changes |
| `unsafe_explicit_save_constraint` | `error` | Explicit sexual prose, which the apply's save refuses without a `generation_id` |
| `preflight:<check_type>` | `warning`, `error` | With `run_validator_preflight: true`, a scene validator flags the revised text, run in memory |
| `preflight_error` | `error` | The preflight couldn't run |
| `minimum_improvement_score_failed` | `error` | The aggregate is below `minimum_improvement_score` |

### Apply it

`apply_style_revision_patch` takes `profile_id`, the `scenes`, and the
create output's `model_receipt`. With `require_positive_evaluation: true` it
evaluates first (without preflight) and refuses a patch that is `regressed`
(`style revision patch evaluation regressed`) or below
`minimum_improvement_score`; otherwise it skips evaluation and ignores the
minimum. It repeats the evaluation's checks, refuses empty text, saves each
scene through `save_scene_draft` as `assistant` prose with its summary,
rating, tone, and location, invalidates the two style caches, and writes a
`style_patch_audit:` row with the profile ID, scene IDs, both hashes, and the
receipt. It returns `applied_scene_ids` and `audit_id`.

### Roll it back

Find the `audit_id` with `list_style_revision_patch_audits` (newest first).
`rollback_style_revision_patch` refuses an audit already rolled back, a scene
from another project or off the active branch, a scene whose text no longer
matches the audit's `after_hash` (`rollback is stale`), and a scene with no
`scene_version` whose text matches `before_hash`. It writes each matching
version back, which keeps the patched prose in history and marks the scene's
reviews stale, invalidates the caches, and sets the audit's `rollback_status`
to `rolled_back` with `rolled_back_at`. Patches appear in `list_changes` as
kind `style_patch`, and `undo_change` refuses them as `checkpoint_only`.

## Refresh a profile

Refresh when you edit, add, or delete chapters in the same corpus. For a
different reference manuscript, genre, or tone, or a style line that shouldn't
share history or replace the current profile, create a new profile instead.

`check_style_profile_sources` collects files again with the saved paths,
`recursive` flag, globs, and `max_files`, compares canonical paths and SHA-256
hashes with the saved fingerprints in memory, and returns metadata only:

```json
{
  "added_files": [],
  "can_refresh": true,
  "changed_files": [],
  "missing_source_roots": [],
  "profile_id": "style_profile:01M9B724WPFADYC2KPVVA9DXQB",
  "removed_files": [],
  "stale": false,
  "unchanged_count": 4
}
```

`changed_files` covers new hashes and files skipped last time;
`missing_source_roots` names source paths that no longer exist; `can_refresh`
means at least one Markdown file was found. An archived profile needs
`include_archived: true`, and a path outside the roots aborts the check.

`refresh_style_profile` with `dry_run: true` rebuilds a candidate in memory
from the current files and pending [edit candidates](#learn-from-your-edits).
It calls `style_analyze` like a create (`metrics_only: true` sends no prose
but still calls it) and saves, consumes, and applies nothing. The full
candidate is in `new_profile`, and `preview` holds:

| Field | Meaning |
|---|---|
| `old_profile_id`, `candidate_profile_id`, `candidate_name` | The profile and the unsaved candidate |
| `candidate_quality` | Classification, confidence score, word count, warnings |
| `material_change` | The same rule as `compare_style_profiles` |
| `apply_safety` | Notes when the candidate isn't `ready` (an auto-apply would be blocked), confidence is under 0.6, or POV or tense changed |
| `metric_deltas` | Before, after, and delta for `average_sentence_words`, `average_paragraph_words`, `dialogue_word_ratio`, `first_person_pronoun_rate_per_1k_words` |
| `style_edit_candidates` | Edit candidates the refresh would include or withhold |

A dry run refuses `apply_after_refresh` and `dismiss_candidate_ids`, which
mutate. A live refresh dismisses those candidates, rebuilds, saves a new
version, and marks the edit candidates it used `consumed`. With
`apply_after_refresh: true` it then applies the new version in `merge` mode,
making it active whether or not the old one was. The quality gate applies
first. The apply doesn't pass `force`, so a `needs_review` version is saved
but its apply fails. Archived profiles can't be refreshed or previewed.

| Lineage field | Value on a refreshed version |
|---|---|
| `parent_profile_id` | The first profile in the lineage, carried forward |
| `refreshed_from_profile_id` | The profile it was refreshed from |
| `version_number` | Previous plus one. An original has none and counts as 1, so the first refresh is 2 |
| `refreshed_at` | When the refresh ran |

The name carries over. Older versions stay intact, archived or not, and
remain valid for audits and rollbacks.

## Learn from your edits

When you rewrite an AI-drafted scene by hand, the before and after pair shows
how you want the prose to read. With style learning on, Spindle keeps these
pairs as candidates for your next refresh. Nothing reaches a profile until you
run it. Learning is off by default; turn it on with `update_entity` and set it
to `0` to stop:

```json
{"entity_type": "project", "entity_id": "project:01M9B71W2C6DHT7BXC1AHWT5CH", "changes": {"style_learning": 1}}
```

A save captures a candidate when learning is on, the save is yours
(`save_scene_draft` with the default `human` authorship and no
`generation_id`), the prose changed after trimming, neither version exceeds
60,000 characters, and the current version was AI-drafted: an agent draft
saved with a `generation_id` (`draft_origin` `agent:<id>`) or host-AI prose
saved with `authorship: "assistant"` (`assistant:host`). The candidate keeps
both versions on the active branch, and the scene's origin becomes
`operator`. Each scene has at most one pending candidate; a later edit updates
it and keeps the original AI draft. AI saves over AI prose and your edits over
your own prose aren't captured, and a failed capture never fails the save. The
same capture teaches [anti-slop suppressions](fiction-anti-slop.md#learned-suppressions).

| At refresh | What happens |
|---|---|
| Preview | `style_edit_candidates` gives `included_count`, `withheld_count`, `withholding_note`, and per candidate `candidate_id`, `scene_id`, `scene_ref` (`book.chapter.scene`), `content_rating`, `included`, and a prose-free `diff_summary` in the form `agent <n> chars → operator <m> chars (Δ <m minus n>)` |
| Refresh | Your edited prose joins the corpus as a source named `style-edit <scene_id>`. The AI draft is kept for contrast but not fed. Used candidates become `consumed` |
| Dismiss | `dismiss_candidate_ids` marks pending candidates `dismissed`; they are never fed |

An explicit-rated candidate is withheld unless the agent bound to
`style_analyze` lists `explicit` in its `ratings`. It stays pending and the
preview says so, for example `1 explicit candidate withheld: style route not
explicit-cleared`. Style requests carry no rating, so this check at the source
keeps explicit examples from an analyzer that never declared explicit
coverage.

## Archive a profile

`archive_style_profile` sets `archived_at`. It refuses the active profile
(`Cannot archive the active style profile unless force=true is provided`)
unless you pass `force: true`, which also clears the active profile. An
archived profile leaves `list_style_profiles` and the list resource and can't
be applied, compared, drift-checked, planned against, refreshed, or patched.
`get_style_profile` and the detail resource still return it, and its audits
stay.

## Tools

| Tool | What it does | Key inputs | Model route |
|---|---|---|---|
| `create_style_profile_from_markdown` | Builds and saves a profile | `profile_name`, `source_paths`, [options](#create-a-profile) | `style_analyze` |
| `check_style_profile_sources` | Reports whether sources changed | `profile_id`, `include_archived` | None |
| `refresh_style_profile` | Previews or saves a new version | `profile_id`, `dry_run`, `apply_after_refresh`, `force_apply`, `metrics_only`, `dismiss_candidate_ids` | `style_analyze` |
| `list_style_profiles` | Lists unarchived profiles | none | None |
| `get_style_profile` | Returns one card | `profile_id` | None |
| `apply_style_profile` | Writes a profile into the style contract | `profile_id`, `mode`, `force`, `dry_run` | None |
| `list_style_profile_applications` | Lists applies and rollback status | none | None |
| `rollback_style_profile_application` | Reverts one apply | `application_id` | None |
| `check_style_against_profile` | Reports drift | one of `scene_id`, `chapter_id`, `raw_text`; `profile_id` | None |
| `plan_style_revision` | Turns drift into steps | as above, `metrics_only`, `max_suggestions`, `include_rewrite_examples` | `style_revise`, for examples |
| `compare_style_profiles` | Compares two profiles | `profile_id_a`, `profile_id_b` | None |
| `archive_style_profile` | Archives a profile | `profile_id`, `force` | None |
| `create_style_revision_patch` | Proposes revised prose and diffs | one of `scene_id`, `chapter_id`; `profile_id`, `instructions`, `max_suggestions`, `run_evaluation`, `run_validator_preflight`, `minimum_improvement_score` | `style_revise` |
| `evaluate_style_revision_patch` | Scores a patch and lists risks | `profile_id`, `scenes`, `run_validator_preflight`, `minimum_improvement_score` | None |
| `apply_style_revision_patch` | Saves patched scenes with an audit | `profile_id`, `scenes`, `model_receipt`, `require_positive_evaluation`, `minimum_improvement_score` | None |
| `list_style_revision_patch_audits` | Lists patch audits | none | None |
| `rollback_style_revision_patch` | Restores the replaced prose | `audit_id` | None |

All take an optional `project_id`. Full response schemas for the create,
refresh, list, and get tools are at `bible://contracts/tools/v1/<tool>`, also
readable with `get_reference`. Each tool's DTOs live in
`crates/spindle-core/src/style/profile.rs`, for example
`CreateStyleProfileFromMarkdownInput` and `ApplyStyleProfileOutput`.

## Resources

| URI | Returns |
|---|---|
| `bible://projects/{project_id}/style-profiles` | Unarchived profiles without `source_refs`, `model_receipt`, or lineage fields |
| `bible://projects/{project_id}/style-profiles/{profile_id}` | The full card |
| `bible://projects/{project_id}/style-profiles/{profile_id}/sources` | The card's `source_refs`, metadata only |
| `bible://projects/{project_id}/style-profiles/{profile_id}/refresh-preview` | A dry-run refresh `preview`. Reading it calls `style_analyze` |
| `bible://projects/{project_id}/style-profile-applications` | Apply history, newest first |
| `bible://projects/{project_id}/style-revision-patch-audits` | Patch audits, newest first |

## Profile card

| `StyleProfileCard` field | Meaning |
|---|---|
| `profile_id`, `project_id`, `name` | `style_profile:` plus a ULID, the owning project, and the name |
| `status` | `StyleProfileStatus`: `ready`, `needs_review`, or `failed` |
| `created_at`, `updated_at`, `archived_at` | Timestamps |
| `corpus` | `StyleCorpusSummary`: `source_count`, `analyzed_source_count`, `skipped_source_count`, `total_words`, `total_characters`, `chunk_count`, `source_refs`, `warnings` |
| `metrics`, `guidance`, `quality`, `source_policy` | See below |
| `model_receipt` | `StyleProfileModelReceipt`: `model_route`, `model_name`, `latency_ms`, and `input_tokens` and `output_tokens`, which Spindle leaves empty. `null` when the call failed |
| `parent_profile_id`, `refreshed_from_profile_id`, `version_number`, `refreshed_at` | [Lineage](#refresh-a-profile) |

Each `StyleSourceRef` in `source_refs` records `display_name`,
`canonical_path`, `sha256`, `word_count`, `included`, `skip_reason`,
`file_size`, `modified_at`, `glob_policy_metadata` (the `recursive` flag and
globs), and `captured_at`.

### Corpus metrics

`StyleCorpusMetrics` is computed in Rust before the model call and kept even
when the call fails. The numbers are approximate evidence for the guidance,
not verdicts.

| Field | How it's measured |
|---|---|
| `average_sentence_words`, `median_sentence_words`, `p90_sentence_words` | Sentences end at `.`, `?`, or `!` before whitespace, after any closing quotes or brackets |
| `average_paragraph_words`, `median_paragraph_words` | Paragraphs are blocks between blank lines |
| `dialogue_line_ratio`, `dialogue_word_ratio` | Share of paragraphs with a straight or curly double quote, and of words inside quotes |
| `question_mark_rate_per_1k_words`, `exclamation_rate_per_1k_words`, `semicolon_rate_per_1k_words` | Per 1,000 words |
| `em_dash_rate_per_1k_words`, `ellipsis_rate_per_1k_words` | `—` or `--`, and `…` or `...`, per 1,000 words |
| `first_person_pronoun_rate_per_1k_words`, `third_person_pronoun_rate_per_1k_words` | I and we forms, and he, she, it, and they forms, per 1,000 words |
| `top_functional_markers` | The 15 most frequent alphabetic words outside a stopword list |

### Guidance

`StyleProfileGuidance` is parsed leniently; a missing field becomes empty.
`summary`, `pov`, `tense`, and `narrator_distance` are strings.
`narrator_voice` is a `NarratorVoice` (`comedy_density`, `pacing_feel`,
`interiority_ratio`, `emotional_register`, `chapter_ending_style`, `notes`).
`pacing`, `paragraphing`, `sentence_rhythm`, `diction`, `dialogue`,
`exposition`, `interiority`, `humor_or_tension`, and `scene_structure` are
lists of observations, and `do_rules` and `avoid_rules` are lists of rules.
`prompt_snippet` is the compact abstract form used in drafting and review
context and as the `style` world rule's description.

### Quality report

| `StyleProfileQualityReport` field | Meaning |
|---|---|
| `corpus_size_words`, `file_count`, `dialogue_coverage` | Analyzed words, collected files, and the dialogue word ratio |
| `pov_tense_confidence` | 0.5 plus half the normalized difference between first- and third-person pronoun rates; 0.75 with no pronouns |
| `chunk_consistency` | Mean of 1 minus twice the mean absolute deviation of chunk dialogue ratios, and 1 minus the relative mean absolute deviation of chunk sentence length. 1.0 with one chunk |
| `confidence_score` | 0.4 × words over 3,000 (capped at 1) + 0.3 × POV confidence + 0.3 × consistency |
| `classification` | `thin` under 3,000 words, else `inconsistent` below 0.6 consistency, else `ready` |
| `warnings` | Thin corpus, no dialogue, inconsistent chunks, POV confidence under 0.6 |

### Source policy

`StyleProfileSourcePolicy` records how the corpus was gathered, and refreshes
reuse it: `source_paths`, `recursive`, `include_globs`, `exclude_globs`,
`max_files`, `max_bytes_per_file`, `max_total_words`, `metrics_only`,
`source_sample_word_budget`, and `allowed_roots`. `local_user_provided` is
always `true`, `source_text_persisted` always `false`, and
`max_excerpt_words` always `0`.

## SQLite tables

Migrations live in `crates/spindle-adapters/migrations/`. No table holds
source text.

| Table | Holds |
|---|---|
| `style_profile` | One row per version: `id`, `project_id`, `name`, `status`, `card_json`, `metrics_json`, `guidance_json`, `source_policy_json`, `model_receipt_json`, timestamps, `archived_at`, and lineage. Index `idx_style_profile_project` |
| `style_profile_source` | One row per file: `profile_id`, `display_name`, `canonical_path`, `sha256`, `word_count`, `included`, `skip_reason`, `source_order`, `created_at`, `file_size`, `modified_at`, `glob_policy_metadata`. Index `idx_style_profile_source_profile`. `captured_at` lives in the card JSON |
| `style_profile_application` | One row per apply: mode, narrator voice and style notes before and after, notes added and removed, the style rule's ID, action, and previous description, invalidation count, rollback fields |
| `style_revision_patch_audit` | One row per patch apply: `profile_id`, `target_ids_json`, `before_hashes_json`, `after_hashes_json`, `model_receipt_json`, `rolled_back_at`, `rollback_status` |
| `style_edit_candidate` | One row per captured edit: branch, scene, placement, `agent_draft`, `operator_edit`, `content_rating`, `status` (`pending`, `consumed`, `dismissed`) |
| `project` | `active_style_profile_id` and `style_learning` columns |

## Routes and privacy

`style_analyze` (the `STYLE_ANALYZE_ROUTE` constant) receives the metrics and
up to `source_sample_word_budget` words of chunk text, each headed with its
file name, or the metrics alone with `metrics_only: true`. `style_revise`
receives the [plan](#plan-a-revision) or [patch](#create-the-patch) text. On an
external provider that prose crosses the network; bind both routes to a model
on localhost to keep it local.

> [!CAUTION]
> Style routes aren't rating-gated, because their requests carry no content
> rating. A patch of an explicit scene goes to whatever agent `style_revise`
> names. Bind it to an agent you trust with every rating in the book, or don't
> patch explicit scenes.

Profiles keep metrics, guidance, and source fingerprints, never source text.
Audits keep settings, hashes, and receipts, never prompts or model output.
Drift findings, plans, rewrite examples, and unapplied patches are never
stored. Style-edit candidates keep both versions of the edited scene, which
already lives in the database (see [SQLite tables](#sqlite-tables)). Resources
expose metadata only, apart from guidance in the detail resource. Reading the
`refresh-preview` resource runs a dry-run refresh, which sends corpus samples
to `style_analyze`.

## Path and file safety

1. Every source path is canonicalized, resolving symlinks, before it is
   checked or read.
2. It must sit under the data directory or its parent, or the call fails with
   `Path is outside allowed roots`. Folder walks skip entries that resolve
   outside.
3. A missing path is skipped (`check_style_profile_sources` lists it in
   `missing_source_roots`). With none left, the call fails with
   `no analyzable Markdown files found`.
4. Only `.md` and `.markdown` files, in any letter case, are collected.
   Folder walks skip names starting with `.`; a hidden file you name is read.
5. Files are sorted by canonical path and cut to `max_files`.
6. A file is skipped with a `skip_reason` when it isn't a regular file (`not
   a regular file`), exceeds `max_bytes_per_file` (`file size exceeds
   limit`), isn't UTF-8 (`not valid UTF-8`), would exceed `max_total_words`
   (`exceeds max_total_words limit`), or can't be read (`failed to read
   metadata`, `failed to read content`). Skips don't fail the call while one
   file is analyzable.

Spindle doesn't try to work out where the text came from. The contract is
user-provided local Markdown.

## Markdown normalization and chunking

The normalizer in `crates/spindle-adapters/src/sqlite/style_helper.rs` keeps
punctuation and paragraph boundaries, since those are what it measures. It
strips a UTF-8 BOM, leading YAML frontmatter between `---` lines, HTML
comments, and fenced code blocks; turns ATX headings (one to six `#` and a
space) into heading labels; treats `***`, `---`, `___`, `_ _ _`, and `* * *`
lines as scene breaks; and collapses runs of blank lines to two.

Chunking needs no chapter or scene structure. A chunk closes at a heading or
scene break once it holds 1,200 words, or before a paragraph that would take
it past 2,500; paragraphs are never split. Chunks under 150 words are dropped
unless the corpus is under 1,000 words. Chunks keep their text, word count,
heading label, and file name in memory only. Metrics count every paragraph;
chunks only shape the samples and the consistency score.

## The analysis prompt

The prompt says the corpus is user-provided local Markdown, asks for abstract
prose guidance rather than author imitation or cloning, and forbids copying
or quoting long passages. It lists the metrics, adds the capped chunks or a
metrics-only notice, and includes the JSON Schema of `StyleProfileGuidance`,
asking for one object with every field. Spindle strips code fences from the
reply and parses it. If that fails, one repair prompt on the same route sends
the error and the previous reply. Empty or unparseable guidance means
`needs_review`: a create then fails unless metrics-only, and a refresh saves
the version anyway.

Public fields and prompts say "style profile", "style card", "derived from
user-provided local Markdown", "abstract prose guidance", and "do/avoid
rules", never "clone", "copy", "write exactly like", or "author imitation".

## Errors

Errors specific to one step are described with it. The common ones:

| Message | Cause |
|---|---|
| `no model configured for route 'style_analyze' - configure an agent in .spindle/config.toml` | No agent bound. Patches name `style_revise` |
| `Path is outside allowed roots: <path>` | A source path is outside the data directory and its parent |
| `no analyzable Markdown files found` | No path exists, or no Markdown file survived the filters |
| `create_style_profile_from_markdown failed: the style_analyze route returned no usable guidance ...` | Synthesis came back empty or unparseable. Check the agent, retry, or use `metrics_only` |
| `Style profile quality is too low to auto-apply (classification: Thin). Use force_apply=true to override.` | `apply` or `apply_after_refresh` on a corpus that isn't `ready` |
| `style profile is not ready to apply: NeedsReview (pass force=true to apply deliberately)` | Applying a `needs_review` profile |
| `style profile has no application guidance to apply: <id> ...` | Applying a profile with no guidance |
| `style profile is archived and cannot be used: <id>` | Using an archived profile |
| `No profile_id specified and no active style profile is set for this project` | Drift check, plan, or patch with no profile |
| `provide only one of chapter_id, scene_id, or raw_text` | More than one target |

## Observability

The create and refresh output shows how many files were analyzed or skipped
and why (`corpus.analyzed_source_count`, `corpus.skipped_source_count`,
`source_refs[].skip_reason`), how much prose went in (`total_words`,
`total_characters`, `chunk_count`), which route and model answered
(`model_receipt`), whether source text was stored
(`source_policy.source_text_persisted`, always `false`), and what to watch
(`corpus.warnings`, `quality.warnings`). It doesn't record whether the repair
prompt ran.

## Tests

| Where | Covers |
|---|---|
| `crates/spindle-adapters/src/sqlite/style_helper.rs` | Normalization, chunking, metrics, root checks, globs |
| `crates/spindle-core/src/style/profile.rs` | The guidance schema and lenient parsing |
| `crates/spindle-adapters/tests/style_profiles.rs` | Create, apply, rollback, quality, drift, compare, archive, plans, patches, refresh, forced activation, empty guidance, the unconfigured route |
| `crates/spindle-adapters/tests/style_dry_run.rs` | Dry runs change nothing, patch creation is non-mutating, undo is checkpoint-only |
| `crates/spindle-adapters/src/sqlite/service/drafting/tests.rs`, `crates/spindle-mcp/src/sqlite_integration_tests.rs` | Style-learning capture |
| `crates/spindle-mcp/src/tools/style/tests.rs`, `crates/spindle-mcp/src/resources.rs` | Tool registration and style resources |

The fixtures in `testdata/style/` are original and purpose-built:
`fast-serial-chapter-1.md`, `dialogue-heavy-scene.md`,
`frontmatter-and-code.md`, and `thin-corpus.md`. Service tests bind both style
routes to a `provider = "local"` stub agent that returns fixed mock guidance.

## Related pages

- [Agent configuration](spindle-agent-config.md#style-routes-and-privacy): binding the style routes
- [Fiction anti-slop](fiction-anti-slop.md): how profile guidance shapes drafting packets and shelves
- [Tool profiles](tool-profiles.md): the `style` profile
- [Concepts](concepts.md#ratings-and-model-routes): ratings and model routes
- [Architecture](spindle-architecture.md): where the style service sits
