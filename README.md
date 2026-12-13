<p align="center">
  <picture>
    <source media="(prefers-color-scheme: dark)" srcset="docs/assets/spindle-wordmark-dark.svg">
    <img src="docs/assets/spindle-wordmark-light.svg" alt="Spindle" width="260">
  </picture>
</p>

<p align="center">
  A local story bible and authoring engine for long-form fiction. Your AI client writes through it over MCP, and Spindle brings its own model routes for the work your client can't or shouldn't do alone.
</p>

<p align="center">
  <a href="LICENSE"><img src="https://img.shields.io/badge/license-MIT-blue" alt="License: MIT"></a>
  <a href="https://github.com/VerifiedOrganic/spindle/releases/latest"><img src="https://img.shields.io/github/v/release/VerifiedOrganic/spindle?label=release" alt="Latest release"></a>
  <img src="https://img.shields.io/badge/platform-macOS%20%7C%20Linux%20%7C%20Windows-lightgrey" alt="Platforms: macOS, Linux, Windows">
  <img src="https://img.shields.io/badge/MCP-stdio%20%7C%20HTTP-6ea8fe" alt="MCP over stdio or HTTP">
</p>

<p align="center">
  <a href="#quickstart">Quickstart</a> ·
  <a href="#how-it-works">How it works</a> ·
  <a href="#your-models-not-just-your-clients">Model routes</a> ·
  <a href="#mature-and-explicit-fiction">Explicit offload</a> ·
  <a href="#continuity-and-quality-checks">Checks</a> ·
  <a href="#faq">FAQ</a> ·
  <a href="docs/README.md">Docs</a>
</p>

Spindle is an MCP server that keeps a novel's state in SQLite inside the
book's folder: characters, places, world rules, plot lines, promises to the
reader, timelines, and every committed scene. Claude Code, Codex, Grok, or any
MCP client asks Spindle for the context a scene needs, writes the prose, and
commits the scene and its consequences back in one step. Spindle checks every
commit for continuity problems, and it can call models of your choosing for
drafting, review, reader simulation, and canon mining, including models
cleared for explicit scenes your client's model may refuse or soften.

> [!NOTE]
> Spindle is pre-1.0. Tool names and schemas can change between minor
> releases, and [CHANGELOG.md](CHANGELOG.md) records every change.

## Why Spindle

An AI co-writer only sees what fits in its context window. Past a few chapters
that stops being the whole book: a character's eye color drifts, a subplot
seeded in chapter 4 never pays off, a revision overwrites the draft you liked,
and the model grading the scene is the same one that wrote it. If the book has
explicit scenes, the client's model may refuse them or fade to black.

Spindle moves the book out of the context window and into typed records the
client queries one scene at a time. It keeps the decisions that need you
(planning, canon, what counts as explicit) behind gates you control, and it
lets a second model read the work instead of the author grading itself.

## Features

<table>
<tr>
<td width="50%" valign="top">
<h4>A story bible that remembers</h4>
Characters with psychology and voice profiles, locations, factions, religions, economies, world rules, calendars, plot lines, promises to the reader, and timelines. Facts are <code>invariant</code>, <code>evolving</code>, or <code>conditional</code>, so a changing value replaces the old one instead of contradicting it.
</td>
<td width="50%" valign="top">
<h4>Scene context on demand</h4>
<code>prepare_scene</code> assembles who is present, the location and its exits, facts in force, overdue promises, secrets in play, style directives, curated voice anchors, and the tail of recent prose, bounded to fit your client's context.
</td>
</tr>
<tr>
<td width="50%" valign="top">
<h4>Its own model routes</h4>
Seventeen named routes (<code>draft</code>, <code>review</code>, <code>reader_sim</code>, <code>mine</code>, <code>extract</code>, <code>line_edit</code>, <code>embedding</code>, and more) bind to OpenAI-compatible APIs, local models, OpenRouter, Anthropic, or the Grok CLI. Your client is not the only model working on the book.
</td>
<td width="50%" valign="top">
<h4>Mature and explicit offload</h4>
Every scene carries a rating. Explicit scenes draft, review, and mine on agents you clear for them, explicit prose never reaches an uncleared model, and saving explicit prose needs a generation receipt from a cleared <code>draft</code> route.
</td>
</tr>
<tr>
<td width="50%" valign="top">
<h4>Continuity and craft checks</h4>
Story clocks, world rules, canonical facts, retcons, secret leaks, voice drift, quantities and prices, genre craft signals, and a 12-shelf anti-slop scanner. Commits report findings with the result, and model-assisted checks run as background jobs.
</td>
<td width="50%" valign="top">
<h4>Planning and canon you approve</h4>
A new book moves from premise to chapter plans through gates that wait for your decision. Facts mined from drafted scenes, and plan changes when the story drifts, wait in queues until you ratify them.
</td>
</tr>
<tr>
<td width="50%" valign="top">
<h4>Multi-chapter authoring runs</h4>
The authoring supervisor drafts, verifies, revises, commits, mines canon, summarizes, replans, and checkpoints across a range of chapters. Runs live in SQLite, resume after an interruption, and stream events over SSE.
</td>
<td width="50%" valign="top">
<h4>Serial fiction and a console</h4>
Release episodes as frozen snapshots, simulate a reader who remembers earlier episodes, turn reader concerns into an editorial queue, and watch runs, queues, and model usage in a local web console.
</td>
</tr>
<tr>
<td width="50%" valign="top">
<h4>Branches, save points, and versions</h4>
Try a what-if on a branch, compare it with the main line, then merge or drop it. Save points restore a known-good state, and every scene keeps its earlier versions.
</td>
<td width="50%" valign="top">
<h4>Import, research, style, and export</h4>
Import an existing manuscript through a reviewable multi-pass pipeline, keep a research library with sources and claims, learn a house style from your own Markdown, and export EPUBs (with LitRPG system boxes), recaps, and series bibles.
</td>
</tr>
</table>

## Quickstart

You need an MCP client. [Getting started](docs/getting-started.md) walks
through the same steps with the output you should see.

1. **Install `spindle-mcp`.** Each
   [release](https://github.com/VerifiedOrganic/spindle/releases/latest) has
   archives for macOS (arm64 and x86_64), Linux x86_64, and Windows x86_64.
   On an Apple silicon Mac, for example:

   ```bash
   gh release download --repo VerifiedOrganic/spindle --pattern '*-aarch64-apple-darwin.tar.gz*'
   shasum -a 256 -c spindle-v*-aarch64-apple-darwin.tar.gz.sha256
   tar -xzf spindle-v*-aarch64-apple-darwin.tar.gz
   cp spindle-v*-aarch64-apple-darwin/spindle-mcp ~/.local/bin/
   ```

   Or build from source with `cargo build --release -p spindle-mcp -p spindle-harness`.

2. **Create a book workspace.** Spindle keeps each book's data in a
   `.spindle/` folder next to the manuscript:

   ```bash
   mkdir -p ~/books/my-book && cd ~/books/my-book
   git init
   spindle-mcp init
   ```

   ```text
   Initialized Spindle project-local workspace at ~/books/my-book/.spindle
   Spindle skill ready for Codex: ~/.agents/skills/spindle/SKILL.md
   ...
   ```

3. **Connect your client** from inside the book folder:

   | Client | Command |
   |---|---|
   | Claude Code | `claude mcp add --scope project spindle -- spindle-mcp` |
   | Grok | `grok mcp add --scope project spindle spindle-mcp` |
   | Codex | Follow [Writing with Codex](docs/codex.md) |
   | Any stdio MCP client | Run `spindle-mcp` with the book folder as its working directory |

4. **Start writing.** Open a new session in the book folder and ask:

   ```text
   Use Spindle to start a new book. Walk me through the premise and the
   planning gates before we draft anything.
   ```

   For a book you already have in files, ask the client to import it with the
   `manuscript-importer` skill instead.

None of this needs an API key. Your client writes the prose until you
configure routes of your own.

## How it works

```mermaid
flowchart LR
  you["You"] --> client["AI client<br/>Claude Code, Codex, Grok"]
  client -->|"MCP over stdio or HTTP"| spindle
  subgraph spindle["spindle-mcp"]
    direction TB
    tools["Tools, skills, and checks"]
    gate{{"Rating gate"}}
    tools --> gate
  end
  spindle -->|"SQL"| db[(".spindle/spindle.db")]
  gate -->|"routes cleared for general to mature"| main["Your main model"]
  gate -->|"routes cleared for explicit"| cleared["Explicit-cleared model"]
  browser["Browser"] -.->|"/console, loopback only"| spindle
```

A scene can be written two ways, and one book can mix them.

| Aspect | Host drafting (default) | Routed drafting |
|---|---|---|
| Who writes the prose | Your AI client's own model | An agent bound to Spindle's `draft` route |
| How | `prepare_scene`, then the client writes and calls `commit_scene` | `continue_generation`, or an authoring run in `agent` or `decoupled_prose` mode |
| Needs | Nothing beyond the client | An `[[agents]]` entry and a `[[routing]]` rule in `.spindle/config.toml` |
| Typical use | Ordinary scenes in your client's voice | Explicit scenes, unattended runs, or a model you prefer for prose |

Whichever model writes, the same machinery runs around it. Spindle assembles a
bounded context packet, validates the commit, stores it on the active branch,
and sends review, reader simulation, and canon mining to the routes you
configured, out of band from your client's conversation.

Each book folder resolves its own `.spindle/` workspace by walking up from the
server's working directory, so books never share state. When several clients
open the same book, the first server becomes the primary and the others
forward to it over loopback, so every write goes through one process.

## Your models, not just your client's

Spindle makes its own model calls for work that benefits from a second model
or shouldn't depend on the client at all. Each kind of work is a route, and
each route binds to an agent you define.

| Route | What runs there |
|---|---|
| `draft` | Scene drafting and continuations, including explicit scenes your client may refuse |
| `review` | Dual-persona craft review and model-backed deep consistency checks |
| `reader_sim` | A reader who reads chapters in order, with memory, and reports engagement |
| `mine` | Mining committed scenes into canon deltas for you to ratify |
| `extract` | Independent extraction of state changes from prose, separate from what the drafter declared |
| `line_edit` | Targeted line edits |
| `continuity_semantic` | An experimental semantic continuity judge, off by default |
| `plan`, `outline`, `replan` | Planning levels and plan amendments |
| `research`, `embedding` | Research queries and the search index |
| `import_*`, `style_*` | Manuscript import, style analysis, and style revision |

An agent is a provider, an endpoint, a model, and the ratings it is cleared
for:

```toml
[[agents]]
id = "local"
name = "Local model"
provider = "openai-compatible"
endpoint = "http://localhost:11434/v1"
model = "example-local-model"
ratings = ["general", "teen", "mature"]

[[routing]]
route = "review"
agent = "local"
```

Agents can be any OpenAI-compatible chat API (OpenAI, Venice, OpenRouter,
Anthropic's compatible endpoint, and local servers such as Ollama or
llama.cpp), the Grok CLI as an agentic drafter that reads the bible through
Spindle's own MCP tools, or any command-line program. API keys come from the
environment variable each agent names in `api_key_env`, never from the config
file. `spindle-mcp configure-agents` validates a config, and `spindle-mcp
test-agent` sends one test prompt through a route.

> [!IMPORTANT]
> Picking a model in your AI client does not change Spindle's routes. Reviews,
> reader simulation, and mining always use the agents in `.spindle/config.toml`.

[Agent configuration](docs/spindle-agent-config.md) documents every field,
fallback, and environment variable.

## Mature and explicit fiction

Hosted assistants such as Claude and Codex may refuse explicit scenes or soften
them, and pasting explicit prose into a general model's context leaks it even when you
didn't ask that model to write anything. Spindle treats content rating as a
property of each scene and enforces it at one chokepoint.

- Every scene carries a rating: `general`, `teen`, `mature`, or `explicit`.
  A chapter can mix them, because routing is decided per scene.
- Every agent declares the ratings it is cleared for. A `[[routing]]` rule can
  name a rating, so `draft` goes to your main model for general scenes and to
  an explicit-cleared agent for explicit ones.
- All seven routes that carry prose (`draft`, `mine`, `extract`, `line_edit`,
  `reader_sim`, `review`, `continuity_semantic`) pass through the same gate.
  When no cleared agent exists, the pass is skipped and reported as skipped,
  never sent to an uncleared model.
- Context does not cross the boundary. When a general scene follows an
  explicit one, its context carries the explicit scene's summary instead of
  its closing prose, and explicit voice anchors and recent prose stay out of
  packets bound for uncleared agents.
- Saving explicit prose requires a generation receipt from a cleared `draft`
  route. One receipt authorizes one scene, so a single trip through the
  explicit agent can't stamp its neighbours.
- `draft_mode = "decoupled_prose"` splits a routed draft into a prose-only pass
  and a separate structured-extraction pass, both on cleared routes.
- Authoring runs check every planned rating before drafting and block with the
  missing rating named when one has no cleared route.

[Agent configuration](docs/spindle-agent-config.md#per-rating-routing-explicit-content-offload)
walks through per-rating routing, and its Venice section has a complete
explicit offload config.

## Continuity and quality checks

A chapter ends with a truce. Two chapters later the characters are still
arguing as if the truce never happened. To investigate, use
[`prepare_book_review`](docs/book-review.md) in the `release` or `full`
profile. It maps the current draft, points to open promises and shows which
chapters still need a fresh read. Read the scenes around the break to decide
whether the truce failed on the page or a reaction is missing. The scan
leaves your manuscript and review decisions unchanged.

| Check | What it catches | Kind |
|---|---|---|
| Story clocks and chronology | Time that doesn't add up within and between scenes, read from clocks, calendars, meals, bells, and signaled ellipses | Deterministic |
| World rules and canonical facts | Prose that breaks a world rule or contradicts an active fact | Deterministic |
| Retcons | Changes that contradict what earlier scenes established | Deterministic |
| Secret leaks | A secret surfacing in dialogue or narration to someone outside the circle that knows it | Deterministic, with a model tier under `deep_check` |
| Voice drift | Dialogue that strays from a character's voice profile | Deterministic |
| Quantities and prices | Purchases a character can't afford, and prices that break the book's currencies | Deterministic |
| Knowledge | A character acting on something before learning it, and knowledge that contradicts the record | Deterministic |
| Story structure | Promise payoffs, try-fail cycles, arc milestones, plot line convergence, motif usage, and pacing budgets | Deterministic, in `check_consistency` |
| Anti-slop | Twelve shelves of stock AI prose moves, with per-scene and per-chapter limits that style profiles can tune | Deterministic |
| Genre craft signals | Progression fantasy, LitRPG, sci-fi, explicit fiction, and webseries signals such as `litrpg_stat_wall` and `fade_to_black_drift` | Deterministic |
| Deep consistency | Problems that need reading across a chapter range | Model-assisted (`review`) |
| Dual-persona review | A literary critic and a craft technician review a scene through genre-aware target-reader lenses | Model-assisted (`review`) |
| Reader simulation | Engagement over chapters read in order, with memory | Model-assisted (`reader_sim`) |
| Semantic continuity | Dead characters acting, quantity drift, and facts drifting in prose. Experimental and off by default | Model-assisted (`continuity_semantic`) |

Commits run the scene-level deterministic checks and report which ran and
which were skipped. `check_consistency` runs the full audit of dozens of named
checks. Model-assisted
checks run on your routes as background jobs: the first call returns a
`job_id`, and repeating it collects the result.

## Authoring runs

The authoring supervisor drafts a range of chapters one bounded step at a
time. Each call to `authoring_execute_next` advances the run by one action,
and the run state lives in SQLite, so an interrupted run picks up where it
stopped.

```mermaid
flowchart TB
  subgraph scene["Each scene"]
    direction LR
    draft["Draft"] --> verify["Verify"] --> commit["Commit"] --> mine["Mine canon"] --> annotate["Annotate beats"]
    verify -.->|"findings: revise, up to 2 passes"| draft
  end
  subgraph chapter["Each chapter"]
    direction LR
    summarize["Summarize chapter"] --> replan["Propose plan amendments"]
  end
  scene --> chapter --> checkpoint["Checkpoint every checkpoint_interval chapters"]
```

In the default `hybrid` mode the run hands general, teen, and mature draft
steps to your client and sends explicit ones to the cleared `draft` route. In
`agent` mode every scene drafts on the route, and `decoupled_prose` keeps prose
and bookkeeping in separate passes. Checkpoints wait for you (`manual`), run
deep checks and reviews and report (`auto_advisory`), or block on any finding
(`auto_strict`). Mining and replanning only propose; you ratify in the canon
and plan queues. See [Authoring supervisor](docs/authoring-supervisor.md).

## Serial fiction and the console

For web serials and episodic releases, Spindle tracks what readers have seen.

| Tool | What it does |
|---|---|
| `prepare_episode_release`, `release_episode` | Preflight a chapter and freeze it as a local release snapshot. Nothing is published anywhere |
| `get_series_status` | The published cursor, the draft and ready backlog, episode revisions, and changes since release |
| `read_episode` | Read an episode as the promised reader, carrying memory across runs and books |
| `get_editorial_queue`, `decide_editorial_item` | Turn reader concerns into reviewed revision directives |
| `get_model_usage` | Token, timing, and truncation accounting for routed calls |

For serial releases, use the `workflow-authoring` or `full` profile.

Run the server with `SPINDLE_HTTP_ADDR=127.0.0.1:8787` to serve MCP over
Streamable HTTP at `/mcp`, run events at `/events`, and a local console at
`/console` with panes for the series, editorial queue, threads, runs,
manuscript, canon queue, and plan queue. The console's panes and actions call
tools over `/mcp`, so start the server with `SPINDLE_TOOL_PROFILE=full` to use
all of them; see [Harness and console](docs/spindle-harness-usage.md#the-operator-console).
HTTP mode refuses non-loopback addresses unless you set
`SPINDLE_HTTP_ALLOW_NONLOOPBACK=1`.

## Clients, providers, and platforms

| Area | Supported |
|---|---|
| MCP clients | Claude Code, Codex (with the `$spindle` skill from `spindle-mcp init`), Grok (with skill adapters from `spindle-mcp init-grok-skills`), and any client that speaks MCP over stdio or Streamable HTTP |
| Model providers | OpenAI-compatible HTTP APIs including Venice, OpenRouter, Anthropic, Ollama, and llama.cpp; the Grok CLI; any command-line program |
| Platforms | macOS (arm64, x86_64), Linux x86_64, Windows x86_64 |
| Storage | One SQLite database per book, with full-text and vector search, in the book folder |

### Tool profiles

Every tool schema a server exposes costs the client context, so Spindle starts
with a focused profile. Switch mid-session with the `use_profile` tool, or set
`SPINDLE_TOOL_PROFILE` before the server starts. If a secondary server returns
`profile_not_available`, set `SPINDLE_TOOL_PROFILE` on that secondary and
reconnect it so it can request the required profile from the primary. See
[Tool profiles](docs/tool-profiles.md#profiles-across-processes).

| Profile | Tools | For |
|---|---:|---|
| `workflow-write` (default) | 48 | Drafting scenes, with new-book setup |
| `workflow-authoring` | 80 | Scene writing plus supervised multi-chapter runs |
| `new-book` | 15 | Premise to a ratified plan |
| `workflow-import` | 21 | Importing a manuscript |
| `worldbuilding` | 52 | Worlds, characters, and continuity setup |
| `planning` | 40 | Plot architecture and outlines |
| `revision` | 35 | Branches, alternatives, and history |
| `style` | 44 | Style profiles |
| `research` | 16 | Sources, claims, and research packs |
| `release` | 65 | Whole-book review, scene editing, export, and bible lookup |
| `setup` | 10 | New-book setup only |
| `full` | 180 | Everything at once, at the largest context cost |

### Skills

Fourteen workflow skills ship inside the binary. The client loads them with
`get_skill` or as `bible://skills/*` resources, and the `spindle` entry skill
routes to the right one.

| Skill | Use it to |
|---|---|
| `spindle` | Pick the project, recover where you left off, and route to a workflow |
| `new-book` | Go from a premise through approved planning gates to a plan ready to draft |
| `scene-writer` | Prepare, draft, check, and commit scenes |
| `authoring-supervisor` | Run, resume, and checkpoint multi-chapter drafting |
| `character-creator` | Build characters: psychology, voice, initial state, relationships, and arcs |
| `worldbuilder` | Build places, factions, systems, calendars, quantities, and rules |
| `plot-architect` | Plan conflicts, plot lines, themes, promises, pacing, and chapter scenes |
| `continuity-editor` | Run checks, track promises, and repair continuity drift |
| `canon-steward` | Review and ratify mined canon deltas and plan amendments |
| `editor` | Developmental edits, dual-persona review, style profiles, and export preflight |
| `revision-manager` | Branches, alternatives, save points, and downstream revision |
| `researcher` | Keep a research library with sources, claims, and tags |
| `manuscript-importer` | Import an existing manuscript into a populated bible |
| `bible-librarian` | Look things up, summarize, and export spoiler-bounded views |

## FAQ

<details>
<summary>Do I need an API key?</summary>

No. Your AI client writes the prose and Spindle runs its deterministic checks
locally. You need a key only for routes you bind to a hosted provider, and
Spindle reads it from the environment variable you name.

</details>

<details>
<summary>Does my manuscript leave my machine?</summary>

Spindle stores everything in the book folder and sends requests only to the
agents you configure. Your AI client sends what it reads to its own model, as
it does with any file it opens. Rated prose goes only to agents cleared for
that rating.

</details>

<details>
<summary>What happens when an explicit scene has no cleared route?</summary>

The pass is skipped and reported, never sent to another model. An authoring
run checks coverage for every planned rating before it starts and blocks with
the missing rating named.

</details>

<details>
<summary>Can I use Spindle with a book I've already written?</summary>

Yes. The `manuscript-importer` skill runs a reviewable multi-pass import that
extracts characters, places, facts, and timelines, asks you to resolve what it
isn't sure of, and leaves you ready to continue from the current ending.

</details>

<details>
<summary>Can two clients work on the same book at once?</summary>

Yes. The first `spindle-mcp` process in a workspace becomes the primary, and
later ones forward their requests to it over loopback, so writes stay
serialized.

</details>

<details>
<summary>Is HTTP mode safe to expose to a network?</summary>

No. `/mcp` and `/console` are unauthenticated and meant for your own machine.
HTTP mode refuses non-loopback binds unless you opt in, and checks browser
`Origin` headers against the loopback address. See [SECURITY.md](SECURITY.md).

</details>

## Documentation

| Read | For |
|---|---|
| [Getting started](docs/getting-started.md) | Install, create a workspace, connect a client, and commit a first scene |
| [Concepts](docs/concepts.md) | Projects, the story bible, facts, canon, branches, ratings, routes, and runs |
| [Agent configuration](docs/spindle-agent-config.md) | Routes, providers, rating gates, explicit offload, and environment variables |
| [Authoring supervisor](docs/authoring-supervisor.md) | Multi-chapter runs, checkpoints, and run events |
| [Writing with Codex](docs/codex.md) | Codex as the writing host |
| [All documentation](docs/README.md) | Every guide, reference page, and design record |

## Build and verify

From the repository root on Linux or macOS, use Bash, Git, stable Rust with
`rustfmt` and `clippy`, and Python 3.10 or later. Bundled SQLite needs a native
C compiler and linker, available through GCC and binutils on Linux and through
the Xcode Command Line Tools on macOS. The profile probe uses the release
server built here.

```bash
cargo build --locked --release -p spindle-mcp -p spindle-harness
cargo fmt --all -- --check
RUST_MIN_STACK=4194304 cargo test --locked --workspace
python3 tools/profile_snapshot_probe.py --binary target/release/spindle-mcp
cargo clippy --locked --workspace --all-targets -- -D warnings
```

Spindle is a five-crate Rust workspace (`spindle-core`, `spindle-adapters`,
`spindle-skills`, `spindle-mcp`, `spindle-harness`).
[CONTRIBUTING.md](CONTRIBUTING.md) lists the full CI suite and the crate
boundaries, and [Architecture](docs/spindle-architecture.md) explains how the
pieces fit.

## License

MIT. See [LICENSE](LICENSE).
