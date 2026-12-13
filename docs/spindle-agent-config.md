[Spindle](../README.md) › [Docs](README.md) › Agent configuration

# Agent configuration

Spindle makes its own model calls for drafting, review, reader simulation,
canon mining, extraction, planning, research, import, style work, and search.
Each kind of call is a route. This page shows how to bind routes to agents in
`.spindle/config.toml`, how the rating gate keeps explicit prose on agents you
cleared for it, and how to check what Spindle loaded.

Without a config file, every route uses Spindle's built-in local defaults and
your AI client writes the prose.

| If you want to | Read |
|---|---|
| Send one route to your own model | [A first config](#a-first-config) |
| See every route and what calls it | [Route names](#route-names) |
| Draft and review explicit scenes on a cleared model | [Per-rating routing](#per-rating-routing-explicit-content-offload), then [Explicit offload via Venice AI](#explicit-offload-via-venice-ai) |
| Use the Grok CLI as an agentic drafter | [Grok CLI provider](#grok-cli-provider-provider--grok-cli) |
| Import a manuscript that has explicit scenes | [Import routes and content](#import-routes-and-content) |
| Check a config before restarting | [Check and inspect a config](#check-and-inspect-a-config) |
| Look up an environment variable | [Environment variables](#environment-variables) |

## How a request picks an agent

```mermaid
flowchart LR
  req["Model request<br/>route and scene rating"] --> rated{"Rule for this<br/>route and rating?"}
  rated -->|"yes"| agent["Agent"]
  rated -->|"no"| default{"Default rule<br/>for the route?"}
  default -->|"yes"| agent
  default -->|"no"| none["Error: no route"]
  agent --> gate{"Agent's ratings<br/>include the rating?"}
  gate -->|"yes"| send["Request sent"]
  gate -->|"no"| refuse["Refused, fail closed"]
```

Prose-bearing routes carry the scene's content rating to the router, and the
router refuses any agent that does not declare that rating. Routes that carry
no prose resolve the same way without a rating.

## Config file locations

Spindle reads the first config it finds:

1. The path in `SPINDLE_CONFIG`, if set.
2. The nearest project-local `.spindle/config.toml`, found by walking up from
   the current working directory.
3. `./spindle.toml` in the current working directory.
4. `~/.spindle/config.toml`.

When none exists, Spindle starts with its built-in local routes.

> [!IMPORTANT]
> Spindle reads the config once at startup. After editing it, run
> `spindle-mcp configure-agents` to validate the file, then restart
> `spindle-mcp`.

## A first config

The smallest useful config replaces the `draft` route:

```toml
[[agents]]
id = "draft-http"
name = "Draft model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"

[[routing]]
route = "draft"
agent = "draft-http"
```

An agent is a provider, an endpoint, and a model. A `[[routing]]` rule binds a
route to an agent. Add an `api_key_env` field naming an environment variable
when the endpoint needs a key; Spindle reads the key from that variable at
startup and never from the config file.

## Config shape

Top-level settings are `route_import_to_explicit` (boolean, default `false`),
`[[agents]]`, `[[routing]]`, and the optional `[health_check]`, `[deep_check]`,
and `[anti_slop]` tables.

```toml
route_import_to_explicit = false

[health_check]
enabled = false      # default: false
timeout_ms = 1500    # default: 1500 ms

[deep_check]
timeout_ms = 300000  # default: 300000 ms (5 min)

[[agents]]
id = "local-http"
name = "Local HTTP model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "example-local-model"
api_key_env = "OPENAI_API_KEY"
max_context = 32000
ratings = ["general", "teen", "mature", "explicit"]
quality_tier = "primary"
capabilities = ["system_prompt"]
notes = "Example local or proxy OpenAI-compatible endpoint"

[[routing]]
route = "draft"
agent = "local-http"
purpose = "scene drafting and alternative synthesis"
system_prompt = "You are a fiction drafting agent."
temperature = 0.8
max_tokens = 8192

[[routing]]
route = "review"
agent = "local-http"

[[routing]]
route = "embedding"
agent = "local-http"

[[routing]]
route = "import_extract"
agent = "local-http"

[[routing]]
route = "import_synthesize"
agent = "local-http"

[[routing]]
route = "import_validate"
agent = "local-http"

[[routing]]
route = "research"
agent = "local-http"

[[routing]]
route = "style_analyze"
agent = "local-http"

# Optional. Empty / omitted = fiction pack defaults.
# said_bookism stays soft unless listed under promote_to_hard.
# experimental_structural is off unless explicitly true.
[anti_slop]
disable = []
soften = []
promote_to_hard = []
experimental_structural = false
```

> [!IMPORTANT]
> The only valid content ratings (`KNOWN_RATINGS`) are `general`, `teen`,
> `mature`, and `explicit`, in ASCII lowercase. Never use `"safe"`. An unknown rating raises
> a load-time lint warning and fails clearance for `general` and `teen` scenes.

### Agent fields

| Field | Meaning |
|---|---|
| `id` | Unique name that routing rules point at. Required |
| `name` | Display name |
| `provider` | `openai-compatible`, `grok-cli`, or `cli`. The provider names `anthropic` and `openrouter` get their own auth headers |
| `endpoint` | Base URL for HTTP agents; the binary name or path for `grok-cli` and `cli`. Required |
| `model` | Model name sent to the provider. Required |
| `api_key_env` | Environment variable holding the API key. Leave it unset for local servers without auth |
| `max_context` | The model's context window in tokens |
| `ratings` | Content ratings this agent is cleared for |
| `quality_tier`, `capabilities`, `notes` | Descriptive metadata. `capabilities = ["system_prompt"]` does not change requests; `[[routing]].system_prompt` sets the system message |
| `reasoning_effort` | Default reasoning effort for HTTP agents. See [Reasoning effort](#reasoning-effort) |
| `extra_body` | Provider-specific request fields for HTTP agents. See [Provider-specific request fields](#provider-specific-request-fields-extra_body) |
| `[agents.tokenizer]` | A verified local tokenizer. See [Verified token counting](#verified-token-counting-for-internal-packet-drafts) |
| `effort`, `max_turns`, `agent_profile`, `working_directory`, `allow_tools`, `deny_tools`, `extra_args` | Grok CLI settings, allowed only on `provider = "grok-cli"`. See [TOML shape](#toml-shape) |

### Routing fields

| Field | Meaning |
|---|---|
| `route` | The route name. See [Route names](#route-names) |
| `agent` | An `[[agents]].id` |
| `rating` | Optional. Makes this rule apply only to requests with that rating. See [Per-rating routing](#per-rating-routing-explicit-content-offload) |
| `purpose` | Short description. Spindle derives the system message from it when `system_prompt` is unset |
| `system_prompt` | The system message for this route |
| `reasoning_effort`, `extra_body` | Per-route overrides of the agent's values |
| `fallback` | Optional backup agent ID |
| `max_tokens` | Maximum output tokens |
| `temperature` | Sampling temperature, `0.0` to `2.0` |
| `top_p`, `seed`, `stop` | Standard sampling controls. `stop` is a string array |

### Anti-slop overlay

`[anti_slop]` tunes the fiction shelf pack for one project; it is not a
separate scanner.

| Key | Effect |
|---|---|
| `disable` | Skip these shelves |
| `soften` | Keep these hard shelves advisory |
| `promote_to_hard` | Make a soft shelf hard. This is the only way `said_bookism` or another soft shelf becomes hard |
| `experimental_structural` | When `true`, emit StoryScope notes. They are never a failing gate |

Soft findings stay advisory on save, chapter-scoped quotas roll across scenes,
and learned suppressions apply when present. See
[Authoring supervisor](authoring-supervisor.md) and
[Fiction anti-slop](fiction-anti-slop.md).

## Route names

Spindle has seventeen routes. Nine have built-in local defaults (`draft`,
`review`, `research`, `embedding`, `import_extract`, `import_synthesize`,
`import_validate`, `style_analyze`, `style_revise`); the rest exist only when
you configure them or fall back as listed.

The built-in defaults are local placeholders, not models. `embedding` uses the
local `token-hash-v1` hash. `review` returns empty results for deep checks
and canon mining, and placeholder text for reviews. `draft` and the import
routes return placeholder text, so bind a real agent before you route
drafting or import through them. `research`, `style_analyze`, and `style_revise` refuse with
`no model configured for route '<route>' - configure an agent in .spindle/config.toml`
rather than invent research or a style profile.

| Route | Used for | Rating-gated | Falls back to |
|---|---|---|---|
| `draft` | Scene drafting, continuations, and the prose pass of `draft_mode = "decoupled_prose"` | Yes | |
| `extract` | Independent shadow canon extraction and the structured pass of decoupled drafting | Yes | |
| `mine` | Mining committed scenes into canon deltas | Yes | `review` |
| `line_edit` | Targeted scene line edits | Yes | |
| `reader_sim` | Cumulative reader simulation and `read_episode` | Yes | `review` |
| `review` | Dual-persona reviews and model-backed deep consistency passes | Yes | |
| `continuity_semantic` | The experimental semantic continuity judge | Yes | `review` |
| `import_extract`, `import_synthesize` | Manuscript import | No, see [Import routes and content](#import-routes-and-content) | |
| `import_validate` | Import validation | No | |
| `research` | Research queries | Explicit queries need an explicit rule, see [Research routing](#research-routing) | |
| `embedding` | Search index and query vectors | No | The local `token-hash-v1` embedding |
| `style_analyze`, `style_revise` | Style profile analysis and revision | No | |
| `replan` | Plan amendments after drift | No | `review` |
| `plan`, `outline` | Planning levels | No | `review`, when the planning call allows it |

The seven gated routes are Spindle's prose-bearing routes
(`PROSE_BEARING_ROUTES` in the code), and the two import routes are
`IMPORT_ROUTES`. For
`draft_mode = "decoupled_prose"`, the structured pass uses the first active,
non-local, rating-cleared route in the order `extract`, `mine`, `draft`.

The `embedding` route stays local by default. Bound to an HTTP agent, it calls
the agent's OpenAI-compatible `POST /embeddings` endpoint with the configured
model and normalizes the vector for cosine scoring.

### Reader simulation

Use a rating-cleared HTTP agent for `reader_sim`. A local inference server
with a compatible chat completions endpoint works too. If there is no
`reader_sim` route, Spindle tries `review` under the same rules. A selected
but ineligible reader route skips the read.

Treat `reader_contract.promise` as public-facing copy. The reader receives
that pitch, selected reading questions, the available chapter text and
reading context such as prior notes and gaps. Its questions can reflect
genre and project type. Keep spoilers out of the pitch and any custom
reader prompt. Spindle keeps the author's `style_notes` and `boundaries`
out of the reader request.

The reader receives text in a single request. Built-in placeholder agents,
CLI and Grok CLI sessions cannot provide this reading. Leave `extra_body`
empty or restrict it to supported sampling and response format settings
such as numeric `top_k` and `response_format = { type = "json_object" }`.
Tools and custom provider extensions can cause a skipped read. You can keep
an agentic reviewer and configure a separate HTTP reader. Inspect the
[book review](book-review.md) coverage before using its reactions.

## Providers

### OpenAI-compatible HTTP

HTTP agents receive OpenAI-compatible `POST /chat/completions` requests with:

- the configured model name;
- the rule's `system_prompt` as the system message, or a short system message
  derived from the route `purpose`;
- the user prompt Spindle's services build.

Authentication depends on the provider name. `anthropic` sends `x-api-key` and
`anthropic-version: 2023-06-01`, `openrouter` adds `X-Title: Spindle`, and
every other provider uses bearer auth when `api_key_env` resolves. A local
endpoint with no `api_key_env` gets no auth headers.

For requests rated `explicit`, Spindle appends a floor to the system message.
On `draft`, the explicit drafting directive tells the cleared model to keep the
requested adult sexual material on the page without fading to black or
euphemism, and to preserve consent, adult age, continuity, voice, and tone. On
the other six prose-bearing routes (`mine`, `extract`, `line_edit`,
`reader_sim`, `review`, `continuity_semantic`), it appends
`EXPLICIT_ANALYSIS_SYSTEM_APPENDIX`, which keeps analysis clinical and
faithful to the text without spurious refusals.

### Command-line programs (`provider = "cli"`)

For a `cli` agent, `endpoint` is the executable name or path. Spindle passes
the route and the prompt as two arguments. When the prompt is longer than the
operating system's single-argument limit (128 KiB `MAX_ARG_STRLEN` on Linux),
Spindle writes it to a temporary file and runs
`<endpoint> <route> --prompt-file <path>` instead, as it does for the Grok CLI.

Each agent's `endpoint` wins over `SPINDLE_MODEL_CLI_COMMAND`, which remains a
fallback for CLI routes without an endpoint, so agents with different ratings
can run different programs.

### Grok CLI provider (`provider = "grok-cli"`)

The `grok-cli` provider runs a route, typically the explicit `draft` rule,
through the installed `grok` CLI in single-turn headless mode. Grok runs as a
child process with its own agentic loop and its own MCP session connected to
Spindle, so it pulls the canon it needs on demand (`search_bible`,
`get_scene_context`, `get_character_snapshot`, `get_entity`,
`get_chapter_briefing`, ...) instead of receiving a pre-packed prompt.

#### Prerequisites

1. The `grok` CLI is installed and on the `PATH` of the `spindle-mcp` process,
   or addressable by absolute path. A standard install puts it at
   `~/.grok/bin/grok`.
2. Grok can reach Spindle's MCP server. Grok loads MCP servers from
   `~/.claude.json`, `~/.grok/config.toml`, and project-scoped
   `.grok/config.toml` or `.mcp.json` files found by walking up from its
   working directory. The simplest one-time setup is a `spindle` entry in
   `~/.claude.json`:

   ```jsonc
   {
     "mcpServers": {
       "spindle": { "command": "/absolute/path/to/spindle-mcp" }
     }
   }
   ```

3. Recommended: run `spindle-mcp init-grok-skills` to install
   `bible://skills/scene-writer` and the core specialist workflows as adapters
   in `~/.grok/skills/`. Grok's autoloader picks them up when a prompt looks
   like Spindle work.

#### TOML shape

```toml
[[agents]]
id = "grok-local"
name = "Local Grok CLI"
provider = "grok-cli"
# `endpoint` is the grok binary name or absolute path, not an HTTP URL.
endpoint = "grok"
# `model` is forwarded to grok via --model; leave it as your preferred grok
# variant. The string is opaque to spindle.
model = "example-grok-model"
ratings = ["general", "teen", "mature", "explicit"]
# Grok-specific knobs (all optional; defaults shown in brackets):
effort = "high"                           # → --effort  [unset]
max_turns = 250                           # → --max-turns  [200]
agent_profile = "spindle-scene-writer"    # → --agent  [unset]
working_directory = "/path/to/project"    # → --cwd  [spindle-mcp's cwd]
allow_tools = ["mcp__spindle__search_bible"]   # additive --allow rules
deny_tools  = ["mcp__spindle__delete_scene"]   # additive --deny rules
extra_args  = ["--check"]                 # escape hatch, appended verbatim

[[routing]]
route = "draft"
agent = "grok-local"
rating = "explicit"
```

#### What Spindle sends Grok

For each request, Spindle runs:

```text
grok \
  --prompt-file <tempfile>            # the rendered prompt (verbatim)
  --output-format json                # parseable envelope
  --always-approve                    # required for non-interactive runs
  --max-turns <N>                     # default 200, overridable per-agent
  --system-prompt-override <...>      # composed system prompt (see below)
  --model <model>                     # forwarded from agent.model
  [--agent <agent_profile>]
  [--effort <effort>]
  [--cwd <working_directory>]
  [--allow <rule>] ... (repeated)
  [--deny  <rule>] ... (repeated)
  [extra_args...]
```

Grok's system prompt is built in layers:

1. The route's `system_prompt`.
2. The explicit drafting directive, for `route = "draft"` with
   `rating = "explicit"`, the same one HTTP agents get.
3. Instructions for the selected workflow. Standalone drafting includes
   a Spindle Context block with the available project, book, chapter and
   scene IDs. Grok can look up additional canon for that draft.

For a supervised scene that pulls its own context, the manifest provides the
project and branch. The writer must use the exact `prepare_scene_request`
with `approved_context`. If that check fails, the writer must return the
specified error and leave the draft unsaved. When the manifest requests
research, `research_pack_for_scene` is limited to that scene after approval.
The host handles saves. The writer returns a JSON scene package.

When the host supplies the material for a JSON draft, continuity extraction
or chapter summary, the instructions limit Grok to that material without
additional tool calls. These instructions guide the model. They do not
change the tools configured for the CLI.

#### The `set_active_project` bootstrap

The Grok process runs in its own MCP session and does not inherit the caller's
`active_project_id`. Calling `set_active_project` first is what points its later
Spindle calls at the right bible.

`continue_generation` accepts optional `project_id`, `book_id`, `chapter_id`,
and `scene_id` on `ContinueGenerationInput`. When they are omitted, the MCP layer fills `project_id` from
the calling session's active project, as the read tools do. Pass the IDs
explicitly to draft for a project that isn't active. If no project ID can be
resolved, Grok's first bible call fails with the standard "this MCP session
has no active project" message.

#### Long scenes and `max_turns`

The default `--max-turns` is 200. Grok uses about six messages even for a
trivial reply, and an explicit scene that pulls canon and spans several output
continuations can use 50 to 150. If drafts stop at the turn limit, Grok exits
non-zero with `Internal error: "max_turns exceeded: …"` in its JSON envelope,
Spindle reports that error as is, and you can raise `max_turns` on the agent.

#### Continuations

Grok's headless `-p` mode cannot resume an earlier assistant message, so
Spindle embeds the partial output in the prompt with an instruction to continue
where it left off. The same `--max-turns`, system prompt, and MCP wiring apply.
A supervised JSON continuation supplies only the missing portion of the
object so the host can join it to the saved prefix.

#### Output envelope

With `--output-format json`, Grok writes one JSON object to stdout:

```json
{
  "text": "<final assistant message>",
  "stopReason": "EndTurn",
  "sessionId": "...",
  "requestId": "...",
  "thought": "<chain-of-thought, may be very long>"
}
```

Spindle uses `.text` as the output, treats any `.stopReason` other than
`"EndTurn"` as truncated, and ignores `.thought`. On failure Grok prints
`{"type":"error","message":"…"}` and exits non-zero; Spindle reports the
`message` as is. Grok's tracing logs stream to the `spindle-mcp` process's
stderr in real time, so long agentic loops show progress.

#### Security and tool scoping

Use `allow_tools` and `deny_tools` to limit which MCP tools Grok may call. For
explicit drafting, a sensible default allows the bible-reading tools and denies
every write tool. Spindle saves Grok's final prose through its own receipt
pipeline (`continue_generation`, then server-side output verification, then
`save_scene_draft` with the receipt's `generation_id`), and the system prompt
tells Grok not to call write tools.

## Per-rating routing (explicit content offload)

A `[[routing]]` rule can carry a `rating`. A route may have several rules with
distinct ratings plus at most one default rule without a `rating`. A typical
setup keeps every route on your main model and adds explicit overrides on an
agent cleared for explicit content:

```toml
[[agents]]
id = "default-draft"
name = "Default drafting model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "example-general-model"

[[agents]]
id = "uncensored"
name = "Explicit-capable model"
provider = "openai-compatible"
endpoint = "http://localhost:11435/v1"
model = "example-uncensored-model"
ratings = ["general", "teen", "mature", "explicit"]

[[routing]]
route = "draft"
agent = "default-draft"

[[routing]]
route = "draft"
agent = "uncensored"
rating = "explicit"

[[routing]]
route = "review"
agent = "default-draft"

[[routing]]
route = "review"
agent = "uncensored"
rating = "explicit"
system_prompt = "You are reviewing explicit adult manuscript prose for a fictional book project. Give critique only; do not continue the scene."
```

At request time Spindle resolves the agent in this order:

1. A rule for the request's route and rating, if the request has a rating and
   such a rule exists.
2. Otherwise the route's default rule.
3. Otherwise the request fails.

Every prose-bearing path sends its content rating to the router and checks
that the resolved agent declares it, failing closed when it doesn't:

| Path | Route |
|---|---|
| `complete_generation` and scene drafting receipts | `draft` |
| `complete_continuation` (`continue_generation`, with `rating: "explicit"` for explicit scenes) | `draft` |
| `revise_generation` and decoupled revise passes, keeping the source receipt's rating | `draft` |
| Decoupled structured extraction, and independent extraction | `extract`, `mine`, or `draft`; `extract` |
| `mine_scene_canon` | `mine`, then `review` |
| Line edits | `line_edit` |
| Reader simulation and `read_episode` | `reader_sim`, then `review` |
| `run_dual_persona_review` and the deep tiers of `check_consistency(deep_check: true)` | `review` |
| `prepare_semantic_continuity` and the semantic continuity judge | `continuity_semantic` |
| `research_query`, with a strict explicit override | `research` |

The loader validates rating rules:

- An unknown rating value raises a lint warning and fails clearance.
- Two different agents on the same route and rating are rejected. A repeated
  identical route, rating, and agent raises a non-fatal lint warning.
- Two default rules for the same route are rejected.

The `bible://config/routing` resource shows the loaded rules, including each
rule's `rating` and `system_prompt` when set.

## Mixed-rating chapters

Rating belongs to the scene, not the chapter, book, or run. A chapter planned
as general, general, explicit sends its first two scenes to the default agent
and only the third to the explicit-capable one. Nothing collapses the three
ratings into one chapter-level value.

The rating travels from `plan_chapter`'s per-scene `content_rating`, through
the stored chapter plan and the authoring run's per-scene state, to the router
at dispatch time for each scene. That holds for drafting, continuations, and
review: `run_dual_persona_review` and the checkpoint deep tiers pass the saved
scene's own `content_rating`. A mixed chapter needs one default rule and one
`rating = "explicit"` override, as in the example above, and nothing
per-chapter.

### Preflight over the planned rating set

`authoring_prepare_run` and `authoring_start_run` collect the distinct ratings
across every planned scene in the chapter range and check route coverage once
per rating.

- One explicit scene in an otherwise general chapter needs an
  explicit-capable `draft` route. Without one, the run blocks and the
  `missing_requirements` entry names `explicit`.
- The general scenes do not need to be servable by the explicit agent, and
  covered ratings are not reported as gaps.

The same per-rating check runs for the `mine` route under
`mining_policy: "propose_all"` and for the `review` route under the automatic
checkpoint policies.

### Context does not cross the rating boundary

A writer drafting a General scene can follow a more intense scene without
receiving its closing prose. Both `get_scene_context` and `prepare_scene`
compare the saved rating of each prior scene with the target rating.
A higher-rated scene contributes only a labeled recap to the previous
scene tail and recent prose window. For example, a Mature scene followed
by a Teen scene gives the writer the stored summary in
`previous_scene_tail.excerpt` and an explanation in `elided_reason`.

Keep summaries suitable for use as lower-rated recaps. Spindle passes them
through as written. If there is no recap, it omits that higher-rated excerpt.
A scene with unknown source rating contributes no excerpt. When the target
rating is unknown, only General prose can pass through. An equal or higher
target rating allows the original prose. The drafting packet uses only cleared
prose for its memory of earlier writing.

Revising or continuing a saved scene uses its own rating. A more permissive
plan for the same slot cannot supply its purpose, beats, or summary to a
lower-rated revision. A chapter synopsis is shared across the plan, so every
declared scene rating in it must fit. Check `coverage.unavailable_passes`
for omitted guidance and keep intentional gaps intact.

### When a routed writer fetches its own context

The authoring harness prepares a scene before it dispatches the writer. A
writer with MCP access receives a manifest containing `prepare_scene_request`.
Use that exact request, including `approved_context`. It carries the preparation
ID, context revision token and highest approved content rating. Keep the cast,
location, budget and research query unchanged. Preparing another view of the
same scene requires a new approval.

If the guard is unavailable, refuses the request, or returns a different
view, return `{"error":"approved scene context is unavailable"}`. Stop there.
The next authoring attempt requests fresh context. An ordinary interruption
with an unchanged approval can still resume its existing prompt. A standalone
author working directly with `prepare_scene` can omit `approved_context`.

## Explicit draft origin enforcement

`continue_generation` records a short-lived server-side generation receipt for
the completed output (`prior_output + output`), with the resolved route,
rating, agent ID, and an output hash. When `save_scene_draft` receives
explicit sexual prose (`content_rating: "explicit"` plus explicit sexual
language), it rejects the save unless the caller passes that receipt's
`generation_id`. The receipt must come from:

- `route: "draft"`,
- `rating: "explicit"`,
- an agent whose `ratings` include `"explicit"`.

The receipt is provenance only. The caller's `full_text` is what Spindle
saves; the receipt proves a cleared explicit draft generation authorized the
save and supplies the `agent:{id}` stamp. Spindle does not swap in the
receipt's output, because receipts carry agent narration and truncated turn
fragments alongside the prose, and treating them as the source of truth
destroyed real drafts.

One receipt authorizes one scene. The first explicit save that presents a
receipt binds it to that scene's book, chapter, and scene order. Saving the
same scene again with the same `generation_id` works, so retries are safe.
Presenting it for a different scene fails:

```
generation_id "model_generation:7:a1b2c3d4e5f6" already authorized a different
scene (book 1, chapter 1, scene 3); each explicit save needs its own receipt
```

This matters most in [mixed-rating chapters](#mixed-rating-chapters). Without
it, one trip through the explicit agent could authorize explicit saves for
every neighbouring scene, each stamped `agent:{id}` as if that agent wrote it.

The gate is enforced on the server: explicit sexual scene text must come
through the explicit `draft` route and be saved with the returned
`generation_id`. For small fixes to any generated draft, whatever its rating,
use `revise_generation`. It sends the server-held generation text and your
edit instructions back through the same `draft` route the source receipt used,
keeping its rating routing, and returns a new receipt to save with. That
avoids a full `continue_generation` re-roll.

Saved scenes record `draft_origin` as `client` or `agent:{agent_id}`, so you
can tell client-written prose from server-side route output. When an explicit
`draft` route is configured, `get_scene_context` adds a hard constraint
reminding the caller to use `continue_generation` with `route: "draft"` and
`rating: "explicit"`.

## Explicit offload via Venice AI

This config keeps explicit prose off your non-explicit backends while every
other request stays on your main model. Declare a Venice agent cleared for all
four ratings and bind all seven prose-bearing routes (`draft`, `mine`,
`extract`, `line_edit`, `reader_sim`, `review`, `continuity_semantic`) to it
for `rating = "explicit"`. The model names are placeholders; use current
Venice model IDs.

```toml
[[agents]]
id = "venice-explicit"
name = "Venice Explicit Prose"
provider = "openai-compatible"
endpoint = "https://api.venice.ai/api/v1"
model = "example-venice-prose-model"
api_key_env = "VENICE_API_KEY"
max_context = 32768
ratings = ["general", "teen", "mature", "explicit"]
quality_tier = "primary"
capabilities = ["system_prompt"]
extra_body = { venice_parameters = { include_venice_system_prompt = false } }

[[routing]]
route = "draft"
agent = "venice-explicit"
rating = "explicit"
max_tokens = 8192
purpose = "explicit scene drafting"

[[routing]]
route = "extract"
agent = "venice-explicit"
rating = "explicit"
max_tokens = 4096
extra_body = { venice_parameters = { include_venice_system_prompt = false, disable_thinking = true } }
purpose = "explicit structured extraction"

[[routing]]
route = "mine"
agent = "venice-explicit"
rating = "explicit"
max_tokens = 4096
extra_body = { venice_parameters = { include_venice_system_prompt = false, disable_thinking = true } }
purpose = "explicit canon mining"

[[routing]]
route = "review"
agent = "venice-explicit"
rating = "explicit"
max_tokens = 4096
extra_body = { venice_parameters = { include_venice_system_prompt = false, disable_thinking = true } }
purpose = "explicit scene review"

[[routing]]
route = "reader_sim"
agent = "venice-explicit"
rating = "explicit"
max_tokens = 4096
purpose = "explicit reader simulation"

[[routing]]
route = "line_edit"
agent = "venice-explicit"
rating = "explicit"
max_tokens = 8192
purpose = "explicit line editing"

[[routing]]
route = "continuity_semantic"
agent = "venice-explicit"
rating = "explicit"
max_tokens = 4096
extra_body = { venice_parameters = { include_venice_system_prompt = false, disable_thinking = true } }
purpose = "explicit semantic continuity evaluation"
```

Rating clearance is enforced when the route resolves. Explicit voice anchors
(`VoiceAnchor`), recent chapter prose (`recent_chapter_prose`), and offloaded
generation receipts never reach non-explicit or unrated targets, and explicit
neighbour prose becomes a summary whenever `target_rating` is not explicit.

### Decoupled prose drafting (`draft_mode = "decoupled_prose"`)

Starting an authoring run with `draft_mode = "decoupled_prose"` splits
offloaded drafting into two passes:

| Pass | Route | What it does |
|---|---|---|
| 1. Prose | `draft` | Renders a `## DIRECTOR'S CARD` and voice and momentum prompt, generates raw UTF-8 scene prose with no JSON wrapper, and binds a `generation_id` receipt on a route cleared for the scene's rating |
| 2. Structure | The first of `extract`, `mine`, `draft` whose agent is active, non-local, and cleared for the rating | Extracts structured continuity changes, keeping the pass 1 prose across retries. Skips uncleared agents and fails closed when none clears |

### Venice thinking models and output budgets

Venice reasoning models count hidden reasoning tokens against `max_tokens`.
With too small a budget, a draft can hit the cap before writing visible prose,
or a structured call can stop mid-JSON.

- Set `max_tokens = 8192` or higher on prose routes (`draft`, `line_edit`).
- On structured JSON routes (`extract`, `mine`, `review`, `reader_sim`,
  `plan`, `style_analyze`, `continuity_semantic`), set `max_tokens = 4096` and
  turn off hidden thinking:
  `extra_body = { venice_parameters = { include_venice_system_prompt = false, disable_thinking = true } }`.

## Import routes and content

The import routes (`import_extract`, `import_synthesize`) carry your full
manuscript, but they are not rating-gated. Ratings come from analysis that runs
during and after import, so at import time there is nothing to gate on. Import
is also something you do directly to your own manuscript: you choose the text
and the agents that read it.

> [!CAUTION]
> If your manuscript has explicit content, bind `import_extract` and
> `import_synthesize` to agents you trust with all of it, such as the
> explicit-cleared agents you draft with. An import agent that isn't cleared
> for explicit content still sees the whole manuscript.

If you offload explicit work to a separate agent and want import to follow it
without wiring each import route, set the top-level flag:

```toml
route_import_to_explicit = true
```

With the flag on, `import_extract` and `import_synthesize` resolve to your
explicit-cleared agent (the one serving `draft` at the `explicit` rating, or an
`import_*` rule with `rating = "explicit"` if you defined one) instead of their
default agent. That keeps unrated manuscript prose away from a default agent
whose provider safety classifier would refuse it, Qwen for example. The flag is
opt-in, so an import agent you chose on purpose is never overridden without
it. If no explicit-cleared agent exists, import uses its default agent.

`spindle-mcp configure-agents` prints an advisory when an import route's agent
does not declare `explicit` while another agent does, a sign that you work
with explicit content but your import agent isn't cleared for it. It is
advisory, not an error, and the flag suppresses it.

## Research routing

`route = "research"` is the route for agent-assisted factual research. Research
agents return structured source, note, and claim JSON and must not draft story
prose. Use a default research rule for setting, technical, historical, and
social research, and add an explicit override for adult factual research so
those queries don't reach the general research model.

```toml
[[agents]]
id = "general-research"
name = "General research model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "research-model"
api_key_env = "RESEARCH_API_KEY"

[[agents]]
id = "explicit-research"
name = "Explicit/adult factual research model"
provider = "grok-cli"
endpoint = "grok"
model = "example-grok-model"
ratings = ["general", "teen", "mature", "explicit"]
agent_profile = "spindle-researcher"

[[routing]]
route = "research"
agent = "general-research"

[[routing]]
route = "research"
agent = "explicit-research"
rating = "explicit"
```

`research_query` with `rating = "explicit"` requires the explicit override.
That is stricter than general routing: explicit research never falls through
to the default research rule.

## Style routes and privacy

`style_analyze` and `style_revise` process your drafting corpus and target
prose, which may be private or copyrighted.

- Create a style profile with `metrics_only: true` to strip every raw prose
  chunk from the synthesis prompt. The prompt then carries only deterministic
  statistics (average sentence length, dialogue ratio, punctuation rates) and
  structure metadata.
- Routed to an external provider, `style_analyze` sends corpus chunks, up to
  `source_sample_word_budget` words, over the network.
- To keep the corpus offline, route `style_analyze` to a model on localhost
  (llama.cpp or Ollama, for example). The built-in default sends nothing
  anywhere, but it also refuses to analyze, so style tools need a bound
  agent.

## Independent extraction route

The optional `extract` route extracts canonical facts from accepted scene prose
independently of what the drafter declared, and runs the structured pass of
decoupled drafting. In shadow extraction mode it gets the exact accepted prose
and bounded preceding ratified context in a fresh call, without switching canon
over or writing unratified claims.

Bind it to an HTTP agent whose ratings cover the scene:

```toml
[[routing]]
route = "extract"
agent = "analysis-agent"
max_tokens = 4096
```

Shadow extraction refuses agentic and CLI backends, runs within a bounded HTTP
response timeout, and records incomplete coverage or timeouts without losing
accepted prose receipts. The Rust `IndependentCanonExtractor` takes a local
cache directory and uses frozen task IDs and request hashes, so its reports are
immutable and safe across restarts.

## Tuning requests

### Reasoning effort

HTTP agents may set `reasoning_effort` to `none`, `low`, `medium`, `high`, or
`max`. Spindle sends it as the `reasoning_effort` field of the
`/chat/completions` body. An agent-level value applies to every route that
agent serves, and a `[[routing]]` rule can override it, so one agent can draft
at `high` while deep consistency checks run at `low`. With neither set, Spindle
omits the field and the provider default applies.

```toml
[[agents]]
id = "shared-http"
name = "Shared HTTP model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"
reasoning_effort = "high"

[[routing]]
route = "draft"
agent = "shared-http"

[[routing]]
route = "review"
agent = "shared-http"
reasoning_effort = "low"
```

Each `model_call` record stores the effective `reasoning_effort`, and
`bible://config/routing` shows it, so you can see what a call used.
`reasoning_effort` is HTTP-only. The Grok CLI uses its own `effort`
(`--effort`) setting, and `reasoning_effort` on a non-HTTP agent is rejected at
load time.

### Provider-specific request fields (`extra_body`)

`extra_body` adds provider-specific fields to the OpenAI-compatible request
body. Set it on an agent for every route the agent serves, or on a
`[[routing]]` rule for one route. Route values merge over agent values key by
key, and nested tables and arrays are sent as JSON.

```toml
[[agents]]
id = "local-http"
name = "Local HTTP model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "mistral"
extra_body = { top_k = 40, chat_template_kwargs = { enable_thinking = false } }

[[routing]]
route = "research"
agent = "local-http"

[routing.extra_body]
service_tier = "priority"
```

Spindle builds `model`, `messages`, `max_tokens`, `stream`, and
`reasoning_effort` itself, and the loader rejects an `extra_body` that sets
one. `extra_body` is HTTP-only. Its values are never written to logs or
model-call telemetry, and validation errors name only the offending field.

### Deep-check timeout

Model-backed consistency passes (`deep_check = true`) make one call per scene
or candidate. `[deep_check].timeout_ms` limits each call's wall-clock time and
defaults to `300000` (five minutes). A call that runs out of time, or reaches
`max_tokens` before a parseable verdict, is reported as `INCONCLUSIVE` in
`check_consistency`'s `audit_coverage` (`inconclusive_ids` plus an
`inconclusive_reason`), and the audit continues with the remaining units.
Truncated and timed-out calls are recorded in `model_call` with
`outcome = "truncated"` or `"timed_out"`, and provider-reported reasoning tokens
stay in the call's usage block.

```toml
[deep_check]
timeout_ms = 300000
```

### Health checks

With `[health_check].enabled = true`, Spindle keeps agent reachability fresh
with a background heartbeat after startup. `SPINDLE_HEALTH_CHECK_INTERVAL_MS`
sets the interval (default 10 minutes; `0` turns it off). Each heartbeat logs a
summary of checked and unhealthy agents, and logs when an agent's status
changes.

## Verified token counting for internal packet drafts

Packet drafting is opt-in and internal; ordinary authoring is the default.
Configured HTTP routes can count tokens with a local Hugging Face
`tokenizer.json` through the pinned Rust `tokenizers` engine (`=0.22.2`). The
encoder counts every assembly step offline, including the full system and user
framing, with no character estimate. Tokenizer assets with padding or
truncation enabled, and checksum mismatches, are rejected. CLI adapters without
a verified counter return `budget_unknown`.

This profile was calibrated against Ollama Cloud `gemma4:31b` with zero-token
tolerance: four synthetic probes returned 26, 33, 30, and 790 prompt tokens,
exactly matching local counts. Download only the tokenizer asset from the
immutable
[Gemma revision](https://huggingface.co/google/gemma-4-31b-it/tree/842da3794eaa0b77d5f08bae87a17459d91ff475),
verify the SHA below, and put this table after that agent's ordinary fields and
before the next agent or routing table. Use the same model ID, deployment, and
`max_context` for calibration and drafting. The framing is the published
text-only, non-thinking template; calibrate any other template or model
separately.

```toml
[agents.tokenizer]
tokenizer_json = "tokenizers/gemma4.json"
tokenizer_sha256 = "cc8d3a0ce36466ccc1278bf987df5f71db1719b9ca6b4118264f45cb627bfe0f"
model_revision = "842da3794eaa0b77d5f08bae87a17459d91ff475"
calibration_file = "tokenizers/gemma4-calibration.json"
cache_dir = "tokenizers/count-cache"
probe_mode = "cloud_one_token"
tolerance_tokens = 0
verify_each_prompt = true
[agents.tokenizer.framing]
prefix = "<bos><|turn>system\n"
between = "<turn|>\n<|turn>user\n"
suffix = "<turn|>\n<|turn>model\n<|channel>thought\n<channel|>"
trim_system = true
trim_user = true
```

Relative paths resolve against the config file. You provide the assets;
Spindle never downloads model files. After configuring the cleared `draft`
route, calibrate explicitly with `OLLAMA_API_KEY` set in the environment. The
usage database is required:

```sh
cargo build -p spindle-adapters --bin spindle-tokenizer
target/debug/spindle-tokenizer calibrate spindle.toml usage.db draft general
target/debug/spindle-tokenizer count spindle.toml draft general messages.json
```

`messages.json` contains `{"system":"…","user":"…"}`. `count` needs no key and
no network.

### Calibration certificates

Certificates bind the engine, checksum, revision, framing, tolerance, and
provider deployment. Calibration fails closed if any required sample differs,
with no estimate fallback. Explicit tolerances up to 16 tokens are supported,
and the tolerance is added to offline counts as a conservative budget margin.
Use zero unless measurements justify another bound.

### Provider probes

Probes use Ollama's native `/api/chat` with `stream=false`, `truncate=false`,
and the configured context window. Cloud probes use `num_predict=1`; only
`prompt_eval_count` supplies the count, and the generated token is discarded.
Local `probe_mode="local_zero_output"` uses `num_predict=0`, and only when the
response shows a positive `prompt_eval_count`, `eval_count=0`, and empty
generated text. Missing counts, model mismatches, and excess generation fail
closed. Probes consume provider capacity and may cost money.

Each probe gets a durable pending row before dispatch, updated in place when it
completes, so an interruption leaves the unknown usage visible without double
counting. Probes are recorded in the `model_call` ledger with
`prompt_template_id=token_count.ollama_probe`, the route, the exact model, and
the reported input and output usage.

### Count cache

Counts are cached by exact model ID and message-byte hash, scoped to the
endpoint, revision, probe mode, and context window. Concurrent identical probes
share one call, and the disk cache survives restarts. The cache stores counts
and call IDs, never prompt or generated text. Interrupted or uncertain probes
keep a recovery marker; check the provider and usage state before recovering
one explicitly rather than paying for another attempt. Keep cache and probe
files out of Git.

By default, Spindle verifies the final assembled prompt once before a draft
dispatch; assembly itself makes no provider calls. Keep verification on for
mutable provider model aliases, since a changed deployment needs a new revision
and cache scope and a fresh calibration. Turning it off opts into
certificate-only offline counting for a pinned deployment.

### Prose transport

Configured packet prose uses the same native `/api/chat` deployment as its
probe, with identical `options.num_ctx`, `truncate=false`, and `shift=false`.
It does not use `/v1/chat/completions`, which can't set the context window per
request, so a deployment with a smaller default still gets the admitted window,
and an unsupported or rejected override fails closed. The prose response's
prompt count must match the calibrated encoder before the draft is returned,
and native length stops count as truncated and are never accepted.

A configured profile takes precedence over an injected counter, which keeps
this transport binding. Routes without a profile keep the caller-verified
counter contract, including responsibility for checking the deployment window.
Public completions keep their usual transport. See
[Ollama request options](https://github.com/ollama/ollama/blob/main/api/types.go)
and
[OpenAI compatibility limits](https://github.com/ollama/ollama/blob/main/docs/api/openai-compatibility.mdx).

## Check and inspect a config

### Operator commands

`configure-agents`, `test-agent`, and `init-grok-skills` are command-line
operator commands. They are in `OPERATOR_ONLY_TOOLS`, so model-facing stdio
and HTTP transports hide and refuse them.

```bash
# Validate .spindle/config.toml / spindle.toml and report advisories
spindle-mcp configure-agents --json

# Send one smoke prompt through an agent or route (uses the server's routing/rating gate)
spindle-mcp test-agent --agent local-http --route draft --rating general \
  --prompt "Confirm you are reachable in one sentence."

# Install Grok TUI skill adapters into ~/.grok/skills/
spindle-mcp init-grok-skills
```

### From an MCP client

`list_agents` returns the configured agents, route assignments, and API key
status (`active`, `missing_api_key`, and so on) without secrets. Three
resources show the same state:

| Resource | Shows |
|---|---|
| `bible://config/agents` | Agent metadata, never resolved API keys |
| `bible://config/routing` | Routing rules with `rating`, `system_prompt`, and the effective `reasoning_effort` |
| `bible://system/model-routes` | Resolved routes |

Each routing rule and resolved route also carries two fields a caller uses to
choose a prompt strategy:

| Field | Meaning |
|---|---|
| `adapter_kind` | The resolved adapter: `http`, `grok`, `cli`, or `local` |
| `caller_should_send_brief` | `true` when the adapter runs a child process with its own MCP access to Spindle (today, `adapter_kind == "grok"`). The caller then sends a short brief, because the agent pulls bible context itself. `false` for stateless adapters, where the caller packs everything into the prompt. The `scene-writer` skill checks this before building a `continue_generation` prompt |

### At startup

`spindle-mcp` resolves the config path, loads the file if it exists, validates
agent IDs, ratings, and route assignments, resolves API keys from
`api_key_env`, and fills the in-memory `ModelRouter`.

If loading fails, `spindle-mcp` logs a `tracing::error!` diagnostic, falls back
to the local routes, and reports `config_error` on the HTTP `/health` and
`/events` endpoints. Without a config file, Spindle uses its built-in local
routes.

## Validation rules

The loader enforces:

- Every agent has a unique `id`, an `endpoint`, and a `model`.
- Different agents on the same route need distinct ratings. A repeated
  identical route, rating, and agent raises a non-fatal lint warning.
- Every routing rule names a known `agent`, and every `fallback` names a known
  agent.
- `effort` is one of `low`, `medium`, `high`, `xhigh`, or `max`, the values
  the Grok CLI accepts.
- `reasoning_effort` is one of `none`, `low`, `medium`, `high`, or `max`, and
  appears only on HTTP agents and their rules.
- `extra_body` appears only on HTTP agents and their rules, and does not set
  `model`, `messages`, `max_tokens`, `stream`, or `reasoning_effort`.
- `deep_check.timeout_ms` and `max_turns` are at least `1` when set.
- Grok-only fields (`effort`, `max_turns`, `agent_profile`,
  `working_directory`, `allow_tools`, `deny_tools`, `extra_args`) appear only
  on `provider = "grok-cli"` agents. On any other provider they fail at load
  time instead of being ignored at request time.

## Environment variables

| Variable | Purpose |
|---|---|
| `SPINDLE_TOOL_PROFILE` | Startup profile name (`workflow-write` when unset; see `spindle-mcp profiles`) |
| `SPINDLE_DATA_DIR` | Workspace data directory (same as `--data-dir`) |
| `SPINDLE_CONFIG` | Config file path (same as `--config`) |
| `SPINDLE_HTTP_ADDR` | HTTP listener for `/mcp`, `/console`, `/events`, `/health`, and `/model-routes` |
| `SPINDLE_HTTP_ALLOW_NONLOOPBACK` | Set to `1` to allow a non-loopback `SPINDLE_HTTP_ADDR` |
| `SPINDLE_HEALTH_CHECK_INTERVAL_MS` | Agent heartbeat interval in ms (default `600000`; `0` turns it off) |
| `SPINDLE_MODEL_CLI_COMMAND` | Fallback program for `provider = "cli"` agents without an `endpoint` |
| `SPINDLE_SLOW_TOOL_MS` | Slow tool call logging threshold in ms (default `1000`) |
| `SPINDLE_PERF_LOG` | Set to `1` to log the elapsed time of every MCP tool call |

Each agent's `api_key_env` names one more variable, holding that agent's key.

## Where the code lives

- `spindle-core` owns the public DTOs for config tools and resources.
- `spindle-adapters` owns TOML loading, validation, and the runtime router.
- `spindle-mcp` owns the config tools, config resources, and startup loading.

The resolved config file plus the API key environment variables are the whole
source of truth. A new adapter that runs a child process with its own MCP
access back to Spindle should report `caller_should_send_brief = true`, so
existing callers switch to the brief shape with no other change.
