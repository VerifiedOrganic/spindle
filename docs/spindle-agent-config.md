# Spindle agent configuration

This document describes the shipped model-agent configuration system. It covers
how Spindle resolves `.spindle/config.toml` / `spindle.toml`, how configured
agents map onto Spindle's model routes and rating gates, CLI operator
commands (`configure-agents`, `test-agent`, `init-grok-skills`), and read-only
MCP inspection (`list_agents` and `bible://config/*` resources).

<!-- prettier-ignore -->
> [!IMPORTANT]
> This implementation configures the route-based model runtime. It does not use
> legacy handoff concepts such as `create_handoff`, `dispatch_handoff`,
> `submit_handoff_result`, `merge_handoff`, or `compute_content_boundaries`.

## What this system does

Spindle uses logical model routes (`draft`, `extract`, `mine`, `review`,
`reader_sim`, `line_edit`, `replan`, `plan`, `outline`, `research`,
`embedding`, `import_*`, `style_*`, `continuity_semantic`) to separate model
capabilities and content-rating boundaries cleanly without changing service
logic.

The configuration system lets you:

- define named agents (`[[agents]]`) and routes (`[[routing]]`) in `.spindle/config.toml` or `spindle.toml`
- validate configs and test agents from the operator CLI (`spindle-mcp configure-agents`, `spindle-mcp test-agent`)
- inspect sanitized agent and route state via `list_agents` and `bible://config/*` MCP resources
- route explicit content strictly through fail-closed rating gates (for example Venice AI)

When no config file exists, Spindle keeps the existing built-in local route
defaults.

For `provider = "cli"`, `endpoint` is the executable name or path for that
specific agent. Completion passes the route and prompt as two arguments.
When the prompt exceeds the OS single-argument limit (Linux `MAX_ARG_STRLEN`
is 128 KiB), Spindle writes it to a tempfile and invokes
`<endpoint> <route> --prompt-file <path>` instead — the same overflow path
as grok-cli. Configured endpoints take precedence over
`SPINDLE_MODEL_CLI_COMMAND`; that environment variable remains a fallback
for legacy CLI routes without an endpoint. Different rated agents therefore
dispatch different executables.

## Config file locations

Spindle resolves agent config in this order:

1. `SPINDLE_CONFIG`, if set
2. the nearest project-local `.spindle/config.toml` found by walking up from
   the current working directory
3. `./spindle.toml` in the current working directory
4. `~/.spindle/config.toml`

If none of those files exist, Spindle starts with the default built-in routes.

## Config shape

Top-level settings support `route_import_to_explicit` (boolean, default
`false`), `[[agents]]`, `[[routing]]`, optional `[health_check]` and
`[deep_check]` tables, and an optional `[anti_slop]` overlay.

> **Valid content ratings:** `KNOWN_RATINGS` is strictly `["general", "teen", "mature", "explicit"]` (ASCII lowercase). Never use `"safe"` — unknown ratings trigger a load-time lint warning and fail clearance for `general` and `teen` scenes.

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

### Additional `[[routing]]` sampling & fallback fields

In addition to `route`, `agent`, `rating`, `purpose`, `system_prompt`,
`reasoning_effort`, and `extra_body`, any `[[routing]]` entry accepts:

- `fallback` — optional backup agent ID (`[[agents]].id`)
- `max_tokens` — max output tokens for completions on this route
- `temperature` — sampling temperature (`0.0..=2.0`)
- `top_p`, `seed`, `stop` (string array) — standard sampling controls

`[anti_slop]` is a project overlay on the fiction shelf pack, not a new
scanner. `disable` skips a shelf, `soften` keeps a hard shelf advisory, and
`promote_to_hard` is the only way `said_bookism` (or another soft ID) becomes
hard. Soft-on-save stays advisory. Chapter-scoped quotas roll across
scenes. Learned suppressions apply when present. `experimental_structural`
emits StoryScope notes only when true — never a fail gate. See
[`authoring-supervisor.md`](authoring-supervisor.md) and
[`fiction-anti-slop.md`](fiction-anti-slop.md).

## Reasoning effort

OpenAI-compatible HTTP agents may set `reasoning_effort`. Spindle sends it as
the `reasoning_effort` field of the `/chat/completions` request body, using one
of `none`, `low`, `medium`, `high`, or `max`. An agent-level value is the
default for every route that agent serves; a `[[routing]]` entry may override it
per route. That is what lets one agent draft at `high` while deep consistency
checks run at `low` without disabling reasoning entirely. When neither level
sets a value, Spindle omits the field and the provider default applies.

The effective value is recorded on each `model_call` payload as
`reasoning_effort` and exposed on `bible://config/routing`, so a receipt shows
which effort a call actually used.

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

`reasoning_effort` is HTTP-only. The grok CLI keeps its existing `effort`
(`--effort`) knob; setting `reasoning_effort` on a non-HTTP agent is rejected at
load time rather than silently ignored.

## Provider-specific request fields (`extra_body`)

`extra_body` adds provider-specific fields to the OpenAI-compatible request
body. Set it on an agent to apply it to every route that agent serves, or on a
`[[routing]]` entry to apply it to that route only. Route values are merged over
agent values key by key; nested tables and arrays are sent as JSON.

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

`model`, `messages`, `max_tokens`, `stream`, and `reasoning_effort` are
reserved: Spindle builds those fields itself, and the loader rejects an
`extra_body` that tries to set one instead of silently overriding the request
contract. `extra_body` is HTTP-only. Values are never written to logs or
model-call telemetry; validation errors name only the offending field.

## Deep-check timeout

Model-backed consistency passes (`deep_check = true`) make one call per scene
or candidate. `[deep_check].timeout_ms` bounds each call's wall-clock time;
the default is `300000` (five minutes). A call that exceeds the budget, or
that hits `max_tokens` before producing a parseable verdict, is reported as
`INCONCLUSIVE` in `check_consistency`'s `audit_coverage`
(`inconclusive_ids` plus an `inconclusive_reason`) and the audit continues with
the remaining units. Truncated and timed-out calls are recorded in
`model_call` with `outcome = "truncated"` / `"timed_out"`, and
provider-reported reasoning tokens are kept in the call's usage block.

```toml
[deep_check]
timeout_ms = 300000
```

## Route names

Spindle dispatches across **17 shipped routes** (9 built-in default entries plus
8 specialized routes):

- **7 `PROSE_BEARING_ROUTES` (strictly rating-gated):**
  - `draft` — scene drafting, continuations, `draft_mode = "decoupled_prose"` Pass 1
  - `extract` — independent shadow canon extraction & decoupled Pass-2 structured extraction
  - `mine` — post-commit canon-delta mining (falls back to `review`)
  - `line_edit` — targeted scene line editing
  - `reader_sim` — cumulative reader simulation / `read_episode` (falls back to `review`)
  - `review` — dual-persona reviews & model-backed deep consistency passes
  - `continuity_semantic` — experimental semantic continuity judge
- **2 `IMPORT_ROUTES` (exempt from rating gate; opt-in `route_import_to_explicit`):**
  - `import_extract`, `import_synthesize`
- **8 non-prose / setup / utility routes:**
  - `import_validate`, `research`, `embedding`, `style_analyze`, `style_revise`,
    `replan` (falls back to `review`), `plan`, `outline` (`plan`/`outline` fall back to `review` when allowed)

For **`draft_mode = "decoupled_prose"`**, Pass-2 structured extraction resolves
the first active non-local rating-cleared route in `["extract", "mine", "draft"]`.

`embedding` stays local by default, but switches through the same config path
when bound to an HTTP agent. Spindle uses the configured agent's
OpenAI-compatible `POST /embeddings` endpoint for search indexing and query
vectors, and falls back to `token-hash-v1` when no `embedding` route is
configured.

## Independent extraction route (shadow integration)

The optional `extract` route serves independent canonical fact extraction from
accepted scene prose (and decoupled Pass-2 structured extraction). In
independent shadow extraction mode it receives exact accepted prose and bounded
preceding ratified context in a fresh analysis call without activating a canon
cutover or writing unratified claims.

Bind it to an HTTP agent whose declared ratings cover the scene:

```toml
[[routing]]
route = "extract"
agent = "analysis-agent"
max_tokens = 4096
```

Independent shadow extraction refuses agentic/CLI backends, runs within a
bounded HTTP response timeout, and records incomplete coverage or timeouts
explicitly without losing accepted prose receipts. The Rust
`IndependentCanonExtractor` takes a local cache directory and uses frozen task
IDs and request hashes to keep reports immutable and restart-safe.

## Per-rating routing (explicit content offload)

A `[[routing]]` block may carry an optional `rating` field. Multiple rules per
route are allowed when each declares a distinct rating, plus at most one
default rule (with no `rating` field) per route. Valid rating values are
`general`, `teen`, `mature`, and `explicit`.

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

Resolution order at request time:

1. If the request specifies a rating and a routing rule for `(route, rating)`
   is configured, use that rule's agent.
2. Otherwise fall back to the default rule for the route (the one with no
   `rating` field).
3. If neither exists for the requested route, the request errors.

All prose-bearing paths forward their content rating to the router and verify
the resolved agent declares that rating (fail closed):

- `complete_generation` / scene drafting receipts (`draft`)
- `complete_continuation` (`continue_generation`, passing `rating: "explicit"` when explicit)
- `revise_generation` and decoupled revise passes (preserving source receipt rating)
- decoupled Pass-2 extraction (`extract` / `mine` / `draft`) & independent extraction (`extract`)
- `mine_scene_canon` (`mine` / `review`)
- `line_edit`
- `reader_sim` / `read_episode` (`reader_sim` / `review`)
- `run_dual_persona_review` & deep `check_consistency(deep_check: true)` tiers (`review`)
- `prepare_semantic_continuity` / semantic continuity judge (`continuity_semantic`)
- `research_query` (strict explicit override on `research`)

Validation rules enforced by the loader:

- An unknown rating value emits a load-time lint warning and fails clearance for `KNOWN_RATINGS` (`general`, `teen`, `mature`, `explicit`).
- Distinct agents on the same `(route, rating)` pair are rejected; duplicate `(route, rating, agent)` triples emit a non-fatal lint warning.
- Two conflicting default rules (with no `rating`) for the same route are rejected.

Inspect the loaded rules through the `bible://config/routing` resource. The
`rating` and `system_prompt` fields are surfaced on each rule when configured.

## Mixed-rating chapters

Rating is a property of the **scene**, not the chapter, book, or run. A chapter
planned as General, General, Explicit dispatches its first two scenes to the
default agent and only the third to the explicit-capable one. Nothing collapses
those three ratings into a single chapter-level value.

The rating travels from `plan_chapter`'s per-scene `content_rating` through the
stored chapter plan, into the authoring run's per-scene state, and reaches the
router at dispatch time for each scene individually — for drafting, for
continuations, and for review (`run_dual_persona_review` and the checkpoint deep
tiers pass the saved scene's own `content_rating`). To route a mixed chapter you
need one `[[routing]]` default rule plus one `rating = "explicit"` override, as
in the example above; nothing per-chapter is required.

### Preflight over the planned rating set

`authoring_prepare_run` / `authoring_start_run` compute the set of **distinct**
ratings across every planned scene in the chapter range, then check route
coverage once per rating. So:

- Adding one Explicit scene to an otherwise-General chapter **does** require an
  explicit-capable `draft` route; the run blocks without one, and the reported
  `missing_requirements` entry names `explicit`.
- It does **not** require the General scenes to be servable by that explicit
  agent, and it does not report the covered ratings as gaps.

The same per-rating pass runs for the `mine` route (under
`mining_policy: "propose_all"`) and the `review` route (under the auto checkpoint
policies).

### Context does not cross the rating boundary

Per-scene routing would be hollow if the prompt smuggled the prose across
anyway. Drafting a General scene that follows an Explicit one assembles context —
including the previous scene's closing prose — and dispatches it to the *General*
route, i.e. an agent the operator never cleared for explicit content.

So `get_scene_context` elides across that boundary: when the preceding scene is
Explicit and the scene being drafted is not, `previous_scene_tail.excerpt`
carries the neighbour's stored **summary** instead of its prose, and
`elided_reason` explains the substitution. The markdown rendering labels it
rather than presenting it as closing lines:

```
## PREVIOUS SCENE (closing)
Ch 1.2 [prose withheld — previous scene is explicit; this scene is rated
general and drafts on a route that may not be cleared for explicit content,
so its closing prose is replaced by the scene summary]
Summary: Mara and the smith finally give in.
```

Elision is a rating boundary, not a blanket filter — an Explicit scene following
an Explicit one still receives the real closing prose, because it routes to the
cleared agent. The policy **fails closed**: if the target scene has no planned
rating and has not been drafted (so its clearance cannot be established), the
explicit neighbour is elided rather than gambled. Planning your scenes' ratings
is what restores the full hand-off.

## Import routes and content

The manuscript-import routes (`import_extract`, `import_synthesize`) carry your
full manuscript prose, but they are **not rating-gated**. The rating gate cannot
protect you here: content ratings are assigned by *analysis*, which runs during
and after import, so at import time there is no rating to gate on. Import is also
a direct operator action on your own manuscript — you point Spindle at your text
and choose which agents run the import.

Because the gate does not apply, the obligation is **informed configuration**: if
your manuscript contains explicit content, configure `import_extract` and
`import_synthesize` agents you trust with it end to end — for example, the same
explicit-cleared local agents you use for drafting. An import agent that is not
cleared for explicit content will still see your full explicit manuscript; the
gate will not stop it.

If you offload explicit work to a separate agent and want import to follow that
offload without wiring each import route by hand, set the top-level flag:

```toml
route_import_to_explicit = true
```

With it enabled, `import_extract` and `import_synthesize` resolve to your
explicit-cleared offload agent — the agent that serves `draft` at the `explicit`
rating (or an `import_*`-specific `rating = "explicit"` override if you defined
one) — instead of their default chair. This keeps un-rated manuscript prose off a
default agent whose provider safety classifier would refuse it (e.g. Qwen). It is
opt-in: a deliberately configured import chair is never overridden unless you set
the flag. If no explicit-cleared agent is configured, import falls back to its
default chair.

As a nudge, `spindle-mcp configure-agents` emits an advisory warning when an import route's
agent does **not** declare the `explicit` rating while another configured agent
does — a heuristic sign that you work with explicit content somewhere but your
import chair is not cleared for it. It is advisory, not an error: import routes
are not rating-gated, so ensure the agent may see your full manuscript (or set
`route_import_to_explicit = true`). The advisory is suppressed when the flag is
enabled.

## Research routing

`route = "research"` is the first-class route for agent-assisted factual
research. Research agents should return structured source/note/claim JSON and
must not draft story prose. Use a default research route for ordinary setting,
technical, historical, and social research. Add a rating-specific override for
adult/explicit factual research so those queries do not fall through to the
general research model.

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

When `research_query` is called with `rating = "explicit"`, Spindle requires
the explicit research override. This is stricter than generic model routing:
explicit research should never silently use the unrated research route.

## Startup behavior

At startup, `spindle-mcp`:

1. resolves the config path
2. loads `.spindle/config.toml` or `spindle.toml` if it exists
3. validates agent IDs, ratings, and route assignments
4. resolves API keys from `api_key_env`
5. populates the in-memory `ModelRouter`

If config loading fails, `spindle-mcp` logs a `tracing::error!` diagnostic,
falls back to local stubs, and surfaces `config_error` on HTTP `/health` and
`/events`. Always run `spindle-mcp configure-agents` after editing TOML configs
and **restart** `spindle-mcp` for changes to take effect. If the config file
is absent, Spindle uses the shipped local route stubs.

## Runtime behavior

Configured HTTP routes use OpenAI-compatible `POST /chat/completions` requests
(`anthropic` uses `x-api-key` + `anthropic-version: 2023-06-01`, and
`openrouter` adds `X-Title: Spindle`; unauthenticated localhost endpoints omit
auth headers when `api_key_env` is unset). Spindle sends:

- the configured model name
- `system_prompt` as the system message when the routing rule sets it
- otherwise, a short system message derived from the route `purpose`
- the user prompt generated by the existing service logic

`capabilities = ["system_prompt"]` is descriptive agent metadata. It does not
change request construction by itself; the actual field that controls the chat
system message is `[[routing]].system_prompt`.

For `rating = "explicit"` requests, Spindle also appends safety/craft floors to
the system message:

- On `route = "draft"`, Spindle appends the explicit-rating drafting directive
  instructing the cleared model to keep requested adult sexual material on page,
  avoid fade-to-black/euphemized handling, and preserve consent, adult age,
  continuity, voice, and tone.
- On the other six `PROSE_BEARING_ROUTES` (`mine`, `extract`, `line_edit`,
  `reader_sim`, `review`, `continuity_semantic`), Spindle appends
  `EXPLICIT_ANALYSIS_SYSTEM_APPENDIX` so explicit analytical passes stay clinical
  and faithful to on-page text without spurious refusals.

## Grok CLI provider (`provider = "grok-cli"`)

The `grok-cli` provider routes a logical route — typically the
explicit-rated `draft` rule — to the locally-installed `grok` CLI running in
single-turn headless mode. Unlike OpenAI-compatible HTTP agents, grok spawns
as a child process with full agentic loop, its own MCP session, and access to
spindle's own MCP server. That last part is the win: grok pulls the canon it
needs on demand (`search_bible`, `get_scene_context`, `get_character_snapshot`,
`get_entity`, `get_chapter_briefing`, …) instead of every request hauling a
pre-packed mega-prompt over the wire.

### Prerequisites

1. The `grok` CLI must be installed and on the spindle-mcp process's `PATH`
   (or addressable by absolute path). The binary lives at
   `~/.grok/bin/grok` after a standard install.
2. Spindle's MCP server must be reachable from grok. Grok loads MCP servers
   from `~/.claude.json`, `~/.grok/config.toml`, and project-scoped
   `.grok/config.toml` / `.mcp.json` files walking up from the working
   directory. The easiest one-time setup is to add a `spindle` entry to
   `~/.claude.json`:

   ```jsonc
   {
     "mcpServers": {
       "spindle": { "command": "/absolute/path/to/spindle-mcp" }
     }
   }
   ```

3. Recommended: run the operator CLI command `spindle-mcp init-grok-skills` so the
   `bible://skills/scene-writer` (and core specialist workflows) are installed as `~/.grok/skills/`
   adapters — grok's autoloader picks them up when the prompt looks
   spindle-flavored.

### TOML shape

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

### What spindle sends grok

For each request, spindle spawns:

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

The system prompt grok receives is layered:

1. The route's base `system_prompt`.
2. The explicit-rating drafting directive (for `route = "draft"` +
   `rating = "explicit"`), same one the HTTP path receives.
3. A grok-specific MCP usage hint instructing it to call
   `set_active_project` **first**, then use the read tools as needed.
4. A structured **Spindle Context** block listing the
   `project_id` / `book_id` / `chapter_id` / `scene_id` for this request.

### Bootstrap: `set_active_project` is required

The spawned grok process runs in its **own** MCP session and does not
inherit the caller's `active_project_id`. The bootstrap is what makes any
subsequent spindle MCP call resolve to the right project's bible.

To make this work, `continue_generation` now accepts optional
`project_id` / `book_id` / `chapter_id` / `scene_id` on
`ContinueGenerationInput`. When omitted, the MCP layer auto-fills
`project_id` from the calling session's active project (same fallback the
read tools already use). Pass the IDs explicitly when you're drafting
for a project other than the active one. If no project_id can be resolved,
the spawned grok session will error on its first bible call with the
standard "this MCP session has no active project" message.

### Long-scene drafting and `max_turns`

Default `--max-turns` is **200**. Grok consumes ~6 messages even for a
trivial reply (system reminders, reasoning, response), and a real explicit
scene that pulls bible canon and spans multiple output continuations can
legitimately use 50–150 messages. The 200 default leaves headroom; bump
`max_turns` on the agent if you see drafts truncated by the max-turns
guard (grok exits non-zero with `Internal error: "max_turns exceeded: …"`
in the JSON envelope and spindle surfaces that error verbatim).

### Continuations

Grok's headless `-p` mode has no native concept of resuming a prior
assistant message, so spindle handles continuations by embedding the
prior partial output into the prompt body with an explicit "continue
where you left off" instruction. The same `--max-turns`, system prompt,
and MCP wiring apply.

### Output envelope

Grok writes one JSON object to stdout under `--output-format json`:

```json
{
  "text": "<final assistant message>",
  "stopReason": "EndTurn",
  "sessionId": "...",
  "requestId": "...",
  "thought": "<chain-of-thought, may be very long>"
}
```

Spindle uses `.text` as the output, treats any `.stopReason != "EndTurn"`
as `truncated = true`, and ignores `.thought` on the happy path. On
failure grok emits `{"type":"error","message":"…"}` (and exits non-zero);
spindle surfaces the `message` verbatim. Grok's tracing logs go straight
to spindle-mcp's stderr in real time so long agentic loops don't feel
hung.

### Security and tool scoping

Use `allow_tools` / `deny_tools` to scope which MCP tools grok may call.
A reasonable explicit-draft default is to allow only the bible-reading
tools and deny every write tool; spindle persists grok's final prose
through its own draft-receipt pipeline (`continue_generation` → server
output verification → `save_scene_draft` with the receipt's
`generation_id`). The system prompt also explicitly tells grok not to
invoke any write tools.

## Explicit draft origin enforcement

`continue_generation` records a short-lived server-side generation receipt for
the completed output (`prior_output + output`), including the resolved route,
rating, agent id, and output hash. When `save_scene_draft` receives explicit
sexual prose (`content_rating: "explicit"` plus explicit sexual language), it
rejects the save unless the caller passes that receipt's `generation_id`. The
receipt must be from:

- `route: "draft"`
- `rating: "explicit"`
- an agent whose `ratings` includes `"explicit"`

The receipt is **provenance only**. The caller's `full_text` is authoritative
and is what Spindle persists; the receipt proves the save was authorized by a
cleared, explicit-capable draft generation and supplies the `agent:{id}` stamp.
Spindle does not substitute the receipt's output for your prose — in practice a
receipt carries agent narration and truncated turn fragments alongside the
prose, so treating it as the source of truth silently destroyed real drafts.

**One receipt authorizes one scene.** The first explicit save presenting a
receipt binds it to that scene's `(book, chapter, scene_order)` placement.
Re-saving the *same* scene with the same `generation_id` stays legal, so retries
and re-saves work. Presenting it for a *different* scene is rejected:

```
generation_id "model_generation:7:a1b2c3d4e5f6" already authorized a different
scene (book 1, chapter 1, scene 3); each explicit save needs its own receipt
```

This matters most in mixed-rating chapters (below): without it, a single trip
through the explicit-capable agent would blanket-authorize explicit saves across
every neighbouring scene, each stamped `agent:{id}` as though that agent had
written it.

This is a hard server-side gate. Explicit sexual scene text must be produced
through the explicit draft route and saved with the returned `generation_id`.
Minor cleanup of *any* generated draft — explicit, mature, teen, or general —
should use `revise_generation`, which sends the server-held generation text
plus edit instructions back through the **same draft route the source
receipt used** (preserving its rating routing) and returns a new receipt.
Save the revised receipt id. This lets you make surgical edits without a
full `continue_generation` re-roll regardless of rating.

Saved scenes record `draft_origin` as `client` or `agent:{agent_id}` so later
inspection can distinguish client-authored prose from server-side explicit
route output.

When an explicit draft route is configured, `get_scene_context` also injects a
hard constraint reminding the caller to use `continue_generation` with
`route: "draft"` and `rating: "explicit"`.

Provider-specific headers are handled for:

- `openrouter`
- `anthropic`
- all other providers through standard bearer auth when `api_key_env` resolves

If no API key is required, such as some local servers, the request is sent
without auth headers.

When `embedding` is configured, Spindle instead uses OpenAI-compatible
`POST /embeddings` requests with the configured model name and normalizes the
returned vector for cosine scoring.

When `[health_check].enabled = true`, Spindle also keeps agent reachability
fresh after startup with a background heartbeat. The refresh interval is
controlled by `SPINDLE_HEALTH_CHECK_INTERVAL_MS`; if unset it defaults to 10
minutes, and `0` disables the periodic refresh. Each heartbeat emits tracing
logs summarizing checked/unhealthy agents and logs reachability transitions
when a configured agent changes status.

## CLI operator commands vs. MCP inspection (`list_agents`)

`configure-agents`, `test-agent`, and `init-grok-skills` are **CLI-only**
operator commands (`OPERATOR_ONLY_TOOLS` are hidden and denied on stdio/HTTP
model transports). Config edits require restarting `spindle-mcp`.

```bash
# Validate .spindle/config.toml / spindle.toml and report advisories
spindle-mcp configure-agents --json

# Send one smoke prompt through an agent or route (uses the server's routing/rating gate)
spindle-mcp test-agent --agent local-http --route draft --rating general \
  --prompt "Confirm you are reachable in one sentence."

# Install Grok TUI skill adapters into ~/.grok/skills/
spindle-mcp init-grok-skills
```

On model-facing MCP transports, `list_agents` returns the sanitized configured
agent list, route assignments, and key-resolution status (`active`,
`missing_api_key`, etc.) without exposing secrets.

## MCP resources

The following resources are now implemented.

- `bible://config/agents`
- `bible://config/routing`
- `bible://system/model-routes`

`bible://config/agents` exposes sanitized agent metadata only. It never returns
resolved API keys.

Each routing rule (`bible://config/routing`) and resolved route
(`bible://system/model-routes`) carries two fields callers use to pick a
prompt strategy:

- `adapter_kind` — the resolved adapter (`http`, `grok`, `cli`, `local`).
- `caller_should_send_brief` — `true` when the adapter runs a child process
  that has its own MCP access back to spindle (currently `adapter_kind ==
  "grok"`). Callers building prompts should send a short brief instead of
  pre-packing canon, because the spawned agent pulls bible context on
  demand. `false` for stateless adapters where the caller must pre-pack
  everything. The scene-writer skill checks this flag before building its
  `continue_generation` prompt.

Routing rules also expose the effective `reasoning_effort` (the routing
override, else the agent default) so an operator can confirm what each route
will send without opening the config file.

When a future CLI-with-MCP adapter is added (e.g. Codex-CLI), it should
also report `caller_should_send_brief = true` so every existing caller
automatically uses the brief shape without further code changes.

## Validation rules

The loader currently enforces these rules:

- every agent must have a unique `id`
- every agent must define `endpoint` and `model`
- every routing rule must have a distinct `(route, rating)` when targeting different agents (duplicate `(route, rating, agent)` triples emit a non-fatal lint warning)
- every routing rule must reference a known `agent`
- every `fallback`, if present, must reference a known `agent`
- `effort`, when set, must be one of `low | medium | high | xhigh | max`
  (matches grok CLI's accepted values)
- `reasoning_effort`, when set on an agent or routing rule, must be one of
  `none | low | medium | high | max` and may only appear on HTTP agents
- `extra_body`, when set, may only appear on HTTP agents/routing rules and
  may not set `model`, `messages`, `max_tokens`, `stream`, or
  `reasoning_effort`
- `deep_check.timeout_ms`, when set, must be `>= 1`
- `max_turns`, when set, must be `>= 1`
- grok-cli-only fields (`effort`, `max_turns`, `agent_profile`,
  `working_directory`, `allow_tools`, `deny_tools`, `extra_args`) may only
  appear on agents whose `provider = "grok-cli"`. They are rejected at
  load time on other providers so misconfigs surface immediately rather
  than silently being ignored at request time.

## Minimal example

This is the smallest useful config for replacing the default `draft` route.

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

## Operational notes

This implementation keeps the current architecture boundaries intact.

- `spindle-core` owns the public DTOs for config tools and resources
- `spindle-adapters` owns TOML loading, validation, and the runtime router
- `spindle-mcp` owns the config tools, config resources, and startup reload

The active source of truth is the resolved `spindle.toml` file plus environment variables used for API key resolution.

## Privacy & Routing Implications for style_analyze and style_revise

The `style_analyze` and `style_revise` routes handle processing of user-provided drafting corpora and target prose. Because these may contain sensitive or copyrighted material, Spindle provides specific privacy controls:

1. **`metrics_only` Mode**: When creating a style profile, if `metrics_only` is set to `true`, Spindle completely strips all raw prose chunks from the synthesis prompt. The prompt only includes deterministic statistics (average sentence length, dialogue ratios, punctuation rates) and high-level structure metadata. This prevents any source text from leaking to the model.
2. **Local vs. External Routing**:
   - **External routing** (e.g., routing `style_analyze` to an external API provider like OpenAI or Anthropic): Chunks of the source corpus (up to `source_sample_word_budget`) will be sent over the network.
   - **Local routing**: To keep the corpus completely offline, route `style_analyze` to a locally running model provider (e.g., llama.cpp or Ollama on localhost) or use the local fallback.

## Environment variables reference

| Variable | Purpose |
|---|---|
| `SPINDLE_TOOL_PROFILE` | Startup profile name (`workflow-write` default when unset; see `spindle-mcp profiles`) |
| `SPINDLE_DATA_DIR` | Override workspace/data directory (same as `--data-dir`) |
| `SPINDLE_CONFIG` | Override TOML config path (same as `--config`) |
| `SPINDLE_HTTP_ADDR` | Bind HTTP listener for `/mcp`, `/console`, `/events`, `/health`, `/model-routes` |
| `SPINDLE_HTTP_ALLOW_NONLOOPBACK` | Set `"1"` to permit non-loopback `SPINDLE_HTTP_ADDR` binds |
| `SPINDLE_HEALTH_CHECK_INTERVAL_MS` | Agent health heartbeat interval in ms (default `600000`; `0` disables) |
| `SPINDLE_MODEL_CLI_COMMAND` | Legacy fallback binary for `provider = "cli"` agents without `endpoint` |
| `SPINDLE_SLOW_TOOL_MS` | Slow-tool logging threshold in ms (default `1000`) |
| `SPINDLE_PERF_LOG` | Set `"1"` to log elapsed time for every MCP tool call |

## Verified token counting for internal packet drafts

Packet drafting remains opt-in and internal; legacy authoring stays the default.
Configured HTTP routes can use a local Hugging Face `tokenizer.json` through the
pinned Rust `tokenizers` 0.22.2 engine. The encoder counts every assembly step
offline, including the complete system/user framing. No character estimate is
used. Padding/truncation-enabled assets and checksum mismatches are rejected.
CLI adapters without a verified counter still return `budget_unknown`.

The following profile was calibrated against Ollama Cloud `gemma4:31b` with
**zero-token tolerance**: four synthetic probes returned 26, 33, 30 and 790
prompt tokens, exactly matching local counts. Download only the tokenizer asset
from the immutable [Gemma revision](https://huggingface.co/google/gemma-4-31b-it/tree/842da3794eaa0b77d5f08bae87a17459d91ff475),
verify the SHA below, and put this table after that agent's ordinary fields and
before the next agent/routing table. Use the same exact model ID, deployment and
`max_context` for calibration and drafting. Framing is the published text-only,
non-thinking template; another template/model must be calibrated separately.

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

Relative paths resolve against the config file. Assets are operator-provided;
Spindle never downloads model files implicitly. After configuring the cleared
`draft` route, calibrate explicitly (the usage database is required):

```sh
cargo build -p spindle-adapters --bin spindle-tokenizer
OLLAMA_API_KEY="your-key" target/debug/spindle-tokenizer calibrate spindle.toml usage.db draft general
target/debug/spindle-tokenizer count spindle.toml draft general messages.json
```

`messages.json` contains `{"system":"…","user":"…"}`. `count` needs no key or
network. Certificates bind engine, checksum, revision, framing, tolerance and
provider deployment. Calibration fails closed if any required sample differs;
there is no estimate fallback. Explicit tolerances up to 16 tokens are supported;
the tolerance is added to offline message counts as a conservative budget margin.
Use zero unless measured evidence justifies another bound.

Provider probes use native Ollama `/api/chat`, `stream=false`, `truncate=false`
and the configured context window. Cloud uses bounded `num_predict=1`; only
`prompt_eval_count` supplies the count, and the generated token is discarded.
Each probe gets a durable pending row before dispatch, updated in place on
completion (interruption keeps unknown usage visible without double counting).
Probes are recorded in the existing `model_call` ledger with
`prompt_template_id=token_count.ollama_probe`, route, exact model and reported
input/output usage. Local `probe_mode="local_zero_output"` uses `num_predict=0`
only if the response proves positive `prompt_eval_count`, `eval_count=0`, and
empty generated text. Missing counts, model mismatches and excess generation
fail closed. Probes do consume provider capacity and may incur charges.

Counts are cached by exact model ID and message-byte hash, additionally scoped
to endpoint, revision, probe mode and context window. Concurrent identical probes
coalesce; disk cache survives restarts. Cache stores counts and call IDs, never
prompt/generated text. Interrupted or uncertain probes retain a recovery marker;
inspect provider/usage state before explicitly recovering it, rather than
silently paying for another attempt. Cache/probe artifacts belong outside Git.
The default final-message verification checks the actual assembled prompt once
before a draft dispatch; assembly itself performs no provider calls. Keep this
verification enabled for mutable provider model aliases; a changed deployment
requires a new revision/cache scope and recalibration. Disabling it opts into
certificate-only offline counting for a pinned deployment.

Configured packet prose uses the same native `/api/chat` deployment as its
probe, with identical `options.num_ctx`, `truncate=false` and `shift=false`.
It does not use `/v1/chat/completions`, whose context window cannot be set per
request. A deployment with a smaller default therefore receives the explicit
admitted window; an unsupported/rejected override fails closed. The actual
prose response's prompt count must also match the calibrated encoder before the
draft is returned. Native length stops remain truncated and cannot be accepted.
A configured profile takes precedence over an injected counter, preserving this
transport binding. Routes without profiles retain the existing caller-verified
counter contract (including responsibility for deployment window verification).
Public legacy completions retain their existing transport. See [Ollama request options](https://github.com/ollama/ollama/blob/main/api/types.go)
and [OpenAI compatibility limits](https://github.com/ollama/ollama/blob/main/docs/api/openai-compatibility.mdx).

## Explicit offload via Venice AI

To keep explicit prose strictly off default non-explicit backends while letting
non-explicit routes stay on your primary model, declare a Venice agent (with
`ratings = ["general", "teen", "mature", "explicit"]`) and bind all seven
`PROSE_BEARING_ROUTES` (`draft`, `mine`, `extract`, `line_edit`, `reader_sim`,
`review`, `continuity_semantic`) for `rating = "explicit"` (model names below
are illustrative — use your current Venice model IDs):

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
extra_body = { venice_parameters = { include_venice_system_prompt = false, disable_thinking = true } }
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

Spindle enforces rating clearance fail-closed at route resolution: explicit
voice anchors (`VoiceAnchor`), recent chapter prose (`recent_chapter_prose`), and
offloaded generation receipts never cross to non-explicit or unrated targets,
replacing explicit neighbor prose with summaries whenever `target_rating` is not
explicit.

### Decoupled Prose Drafting (`draft_mode = "decoupled_prose"`)

Starting an authoring run with `draft_mode = "decoupled_prose"` splits offloaded
autonomous drafting into two passes:

1. **Pass 1 (`draft`)**: Renders a `## DIRECTOR'S CARD` + voice/momentum prompt and
   generates raw UTF-8 scene prose (no JSON wrapper), binding a `generation_id`
   receipt on a route cleared for the scene's rating.
2. **Pass 2 (`["extract", "mine", "draft"]`)**: Resolves the first extraction route
   whose agent is active, non-local, and cleared for the scene's rating (skipping
   non-explicit agents and failing closed when none clears), then extracts
   structured continuity changes while preserving Pass-1 prose across retries.

### Venice Thinking Models & Output Budgets

Venice reasoning/thinking models count hidden reasoning tokens against
`max_tokens`. If `max_tokens` is too small, a draft call can hit the cap before
emitting visible prose, or a structured extraction call can truncate mid-JSON:

- Set `max_tokens = 8192` (or higher) on prose-generation routes (`draft`, `line_edit`).
- On structured JSON routes (`extract`, `mine`, `review`, `reader_sim`, `plan`,
  `style_analyze`, `continuity_semantic`), set `max_tokens = 4096` and disable
  hidden thinking in Venice:
  `extra_body = { venice_parameters = { include_venice_system_prompt = false, disable_thinking = true } }`.
