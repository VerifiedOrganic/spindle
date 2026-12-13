[Spindle](../README.md) › [Docs](README.md) › Writing with Codex

# Writing with Codex

Codex writes and revises the prose with whichever model you pick in the Codex
app or CLI, and Spindle supplies the story bible, scene context, continuity
checks, and saved drafts. This path needs no OpenAI API key in Spindle.
Spindle's own model routes are separate from your Codex session.

| You'll | Section |
|---|---|
| Point Codex at a new or existing book | [Connect a book](#connect-a-book) |
| Install the `$spindle` skill | [Install the skill](#install-the-skill) |
| Register the MCP server | [Add Spindle to Codex](#add-spindle-to-codex) |
| Start writing | [First session](#first-session) |
| Get better prose out of the loop | [Get the best writing from the workflow](#get-the-best-writing-from-the-workflow) |

You need `spindle-mcp` installed (see [Getting started](getting-started.md))
and Codex.

## Connect a book

For a book you already write with Spindle in another client, use the same book
folder and the same data and config paths. Switching clients needs no import
and no new project. If the other client set `SPINDLE_DATA_DIR` or
`SPINDLE_CONFIG`, give Codex those exact values. Otherwise, use the same
working directory so Spindle resolves the same `.spindle/` workspace or
platform-wide store.

> [!WARNING]
> Don't run `spindle-mcp init` in a folder whose book lives in the
> platform-wide store. It creates a new `.spindle/` there, and Spindle then
> opens that new, empty workspace instead.

For a new book, create the workspace first:

```sh
mkdir my-book
cd my-book
git init
/absolute/path/to/spindle-mcp init
```

`init` creates the workspace and installs the skill in one step.

## Install the skill

Both `spindle-mcp init` and `spindle-mcp init-codex` install a single
`spindle` entry skill in `~/.agents/skills/spindle/`, available in every book
folder. From any folder:

```sh
/absolute/path/to/spindle-mcp init-codex
```

The entry skill loads the other 13 workflow skills (14 embedded skills in all,
including `new-book`) from the running server when it needs them: scene
writing, authoring runs, revision, canon review, research, and the rest. One
discovery entry keeps Spindle's footprint in Codex's skill list small.

`init-codex` only installs the skill. It doesn't create a database or change
model or client settings. You can run it again safely: it refuses to replace a
skill whose content differs, so your edits survive, and you should save any
custom edits before replacing the file by hand. `init-codex-skills` is an
alias.

To install for one book instead of globally, pass
`init-codex --target-dir "/path/to/my-book"`, which writes the same entry under
that folder's `.agents/skills/`. Installing both scopes for one book puts two
entries in the skill picker.

If Codex warns that skill descriptions were shortened, its discovery list is
over its context budget. Selected skills still load their full instructions,
so Spindle's workflows aren't cut. Call `$spindle` explicitly, and turn off
unused skills or plugins if the warning stays. Don't install separate local
copies of the workflow skills. See OpenAI's
[skill discovery guidance](https://learn.chatgpt.com/docs/build-skills).

## Add Spindle to Codex

Add this to the book's `.codex/config.toml`, merged with any settings already
there, and replace the example paths with absolute ones. Codex loads project
configuration only for trusted projects, so open and trust the book folder in
Codex.

```toml
# Optional: set your preferred Codex model and reasoning effort
model_reasoning_effort = "high"

[mcp_servers.spindle]
command = "/absolute/path/to/spindle-mcp"
cwd = "/absolute/path/to/my-book"
startup_timeout_sec = 30
tool_timeout_sec = 180

[mcp_servers.spindle.env]
SPINDLE_TOOL_PROFILE = "workflow-write"
# If your previous client set these, use the SAME paths:
# SPINDLE_DATA_DIR = "/absolute/path/to/existing/spindle-data"
# SPINDLE_CONFIG = "/absolute/path/to/existing/config.toml"
```

`workflow-write` is the default when `SPINDLE_TOOL_PROFILE` is unset. It covers
voice anchors (`save_voice_anchor`, `list_voice_anchors`), character snapshots,
knowledge updates, scene clocks, and the writer's saved position. For supervised
multi-chapter runs and serial releases, use `workflow-authoring` or `full`. For a
[whole-book review](book-review.md), use `prepare_book_review` on `release` or
`full`.

For imports, planning, or mixed sessions, use `use_profile` to switch profiles.
The argument `{"profile":"workflow-import"}` enables the import tools, and
`{"profile":"full"}` enables every model-facing tool. When Codex connects as a
secondary, its upstream catalog must include every tool in the requested
profile. If Codex returns `profile_not_available`, set `SPINDLE_TOOL_PROFILE`
under `[mcp_servers.spindle.env]` for this Codex server and restart its
connection so it requests that profile from the primary. Unsetting the
variable starts `workflow-write`. See
[Tool profiles](tool-profiles.md#profiles-across-processes).

### Register with `codex mcp add` instead

`codex mcp add` registers the server in your user configuration. Bind the data
path when it should always open one book, and don't also keep the
project-scoped entry above:

```sh
codex mcp add spindle \
  --env SPINDLE_TOOL_PROFILE=workflow-write \
  --env SPINDLE_DATA_DIR=/absolute/path/to/existing/spindle-data \
  -- /absolute/path/to/spindle-mcp
```

Add `--env SPINDLE_CONFIG=...` too if your setup uses it.

## First session

Open the book folder in the Codex app, pick your writing model, and start a
new thread after any MCP configuration change. From the CLI:

```sh
cd /absolute/path/to/my-book
codex -c model_reasoning_effort=high
```

`/mcp` in the CLI shows the connection. If the skill hasn't appeared, restart
Codex. Then start with:

```text
$spindle Resume my existing book. Read the writer state and the last saved scene,
then draft the next planned scene in the established voice. Save it, check
continuity, fix local prose issues, and update the story state. Ask only about
unresolved creative decisions.
```

Spindle should list your projects and recover the expected branch and cursor.
If the book looks empty, check the MCP working directory and data overrides
before creating anything.

## Get the best writing from the workflow

### Give it a voice to match

Give the book a concrete reader contract and a few accepted passages saved
with `save_voice_anchor` (`list_voice_anchors` shows the active ones). Keep
the targets specific: narrative distance, humor, interiority, rhythm,
dialogue, and what the reader should feel. The writing skill uses
`prepare_scene` or `get_scene_context` to assemble curated voice samples, up to
8,000 characters of rating-gated recent chapter prose, and a bounded context
packet, instead of loading the whole manuscript every turn.

### Ask for a whole scene

Ask for a complete scene at a useful length with a clear purpose, for example:
"About 1,200 words, close third, past tense; she agrees to the bargain but
hides the missing key. Keep the restrained humor and end on the cost of her
choice." The craft guidance allows purposeful summary and quiet beats, keeps
soft anti-slop findings advisory, and doesn't force every paragraph through a
stock bodily reaction.

### Save scenes the reliable way

For single scenes, write long prose to a workspace-relative file and pass
`prose_path` to `commit_scene`, which saves the draft, state changes, beats,
and an optional chapter summary in one atomic step. The two-step
`save_scene_draft` then `commit_scene_changes` path still works.

For multi-chapter runs, use the `authoring-supervisor` skill in its default
`hybrid` mode. When a step asks the host to draft, Codex writes the scene and
saves it with `authoring_save_scene_draft`, including its continuity package.
Prose written or revised by an AI is always marked `authorship: "assistant"`.

### Know which model does what

> [!IMPORTANT]
> Choosing a model in Codex does not change `continue_generation`, Spindle's
> reviews, reader simulation, or canon mining. Those use the agents in
> `.spindle/config.toml` or `spindle.toml`, and the rating and receipt gates
> still apply. See [Agent configuration](spindle-agent-config.md).

Check which routes are available before asking for those passes: an empty
result from a local default route is not an independent model review. Ordinary
host drafting can rely on the deterministic consistency checks plus Codex's own
editorial pass.

`check_consistency` with `deep_check: true` and `run_dual_persona_review` run
as background jobs that return `status: "in_progress"`, so long reviews don't
hit `tool_timeout_sec = 180`. Repeat the same call to collect the result.
Authoring runs keep their checkpoint requirements and report coverage they
couldn't get.

### Measure, don't assume

`high` reasoning is a starting point, not a measured guarantee of better
prose. Judge results against your own accepted scenes. The
[serial-fiction comparison kit](../evals/README.md) compares context and
workflow conditions without claiming unmeasured wins. Host model usage has to
come from Codex, because Spindle can't see it.

Setup follows the
[Codex MCP documentation](https://developers.openai.com/codex/mcp) and the
[skill discovery documentation](https://developers.openai.com/codex/skills).
