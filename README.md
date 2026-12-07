# Spindle

**A local-first story bible and autonomous authoring engine for long-form fiction.**

Spindle gives your AI writing assistant persistent memory across characters, world rules, plot threads, and prose — so chapter 32 still remembers what happened in chapter 3, who holds the cursed sword, what facts changed along the way, and which promises to the reader are overdue.

Everything lives in a project-local `.spindle/` workspace backed by SQLite on your machine. Manuscript, canon, revisions, and style anchors stay local; configured external model providers receive only the context needed for the calls you authorize through fail-closed content-rating gates.

**Using Codex?** Follow the [Codex setup guide](docs/codex.md) to connect your workspace, install the `$spindle` skill, and configure your preferred host model. Host drafting requires no external Spindle API key.

---

## The problem Spindle solves

Long manuscripts fall apart when an AI co-writer can only see a sliding window of pasted text:

- A character's eye color or inventory count drifts across chapters.
- Subplots seeded in chapter 4 quietly vanish by act three.
- Revised drafts overwrite the version you actually liked.
- Explicit or mature scenes collide with host safety filters or leak explicit material into general-rating prompts.

Spindle sits underneath your AI client as the structured memory, deterministic continuity checker, branching revision ledger, and rating-cleared model router for novels and ongoing serial fiction.

---

## Quickstart

### 1. Install `spindle-mcp` (and optionally `spindle-harness`)

Download prebuilt release archives from [GitHub Releases](https://github.com/VerifiedOrganic/spindle/releases/latest) (Linux x86_64, macOS arm64/x86_64, Windows x86_64), or build from source with [Rust](https://rustup.rs/):

```bash
git clone https://github.com/VerifiedOrganic/spindle
cd spindle
cargo build --release -p spindle-mcp -p spindle-harness
```

Binaries are written to `target/release/spindle-mcp` and `target/release/spindle-harness`.

### 2. Initialize a book workspace

Create a folder for your book, initialize Git (recommended for prose files and `prose_path` tracking), and initialize `.spindle/`:

```bash
mkdir my-book && cd my-book
git init
/path/to/spindle-mcp init
```

`spindle-mcp init` creates a project-local `.spindle/` directory (`config.toml`, `artifacts/`, `runtime/`, and `.spindle/.gitignore`; the SQLite database is created on first run) and installs the host-neutral `$spindle` entry skill globally for Codex (`~/.agents/skills/spindle/`).

By default, Spindle walks upward from the working directory to find `.spindle/`, falling back to a platform data directory (`~/.local/share/spindle` on Linux, `~/Library/Application Support/spindle` on macOS) when none exists. Override at any time with `--data-dir` / `SPINDLE_DATA_DIR` and `--config` / `SPINDLE_CONFIG`. See [project-local workspaces](docs/project-local-workspaces.md).

### 3. Connect your MCP client

- **Codex:** See the [Codex setup guide](docs/codex.md). For an existing book without creating `.spindle/`, run `spindle-mcp init-codex`.
- **Claude Code / generic stdio MCP (`.mcp.json`):**
  ```json
  {
    "mcpServers": {
      "spindle": {
        "command": "/path/to/spindle-mcp",
        "cwd": "/path/to/my-book",
        "env": {
          "SPINDLE_TOOL_PROFILE": "workflow-write"
        }
      }
    }
  }
  ```
- **Grok TUI:** Run the operator CLI command `spindle-mcp init-grok-skills` to install `~/.grok/skills/` adapters (`spindle` plus 9 core specialist workflows).
- **HTTP mode + `/console`:** Set `SPINDLE_HTTP_ADDR=127.0.0.1:8787` to serve Streamable HTTP MCP at `/mcp`, run event streams at `/events`, health at `/health`, routing inspection at `/model-routes`, and the embedded operator console at `http://127.0.0.1:8787/console`. Non-loopback binds refuse to start unless `SPINDLE_HTTP_ALLOW_NONLOOPBACK=1`.

---

## Tool profiles & runtime switching

MCP clients pay context budget per exposed tool schema. Spindle ships **12 generated profiles** (run `spindle-mcp profiles` to inspect enabled units and capabilities; see [tool profiles](docs/tool-profiles.md) for the full byte/token table):

| Profile | Tools | Input bytes (~tok) | Purpose |
|---|---:|---:|---|
| `workflow-write` *(default)* | 48 | 67,455 (~16,864) | Interactive scene drafting, voice anchors, research packs, and new-book setup |
| `workflow-authoring` | 80 | 100,957 (~25,240) | Scene writing plus autonomous supervisor orchestration and checkpoints |
| `new-book` | 15 | 22,528 (~5,632) | Host-neutral premise-to-plan ratification gates |
| `full` | 179 | 183,750 (~45,938) | Every model-facing skill & reference unit on one server (395,885 full bytes / ~98,972 proxy tokens) |

Start with a focused profile (`SPINDLE_TOOL_PROFILE` unset defaults to `workflow-write`) and switch on demand without reconnecting by calling `use_profile` (for example `{"profile":"workflow-authoring"}` or `{"profile":"full"}`). `use_profile` is session-scoped, returns the updated tool list, and emits `notifications/tools/list_changed`.

- The legacy pre-0.4.0 profiles (`authoring`, `write`, `minimal`, `import`, `legacy-all`) were removed in `0.4.0`.
- Six operator maintenance commands (`configure-agents`, `test-agent`, `init-grok-skills`, `rebuild-search-index`, `backfill-scene-source-offsets`, `operator-delete-scene`) are CLI-only subcommands on `spindle-mcp` and are denied on model MCP transports.

---

## What you get

### Story bible, evolving canon & branching
- **Persistent canon:** Characters, locations, factions, religions, economies, terms, relationships, timelines, world rules, plot lines, themes, motifs, and narrative promises.
- **Evolving `canonical_facts`:** Facts declare `scope: "invariant" | "evolving" | "conditional"` — mutable state (fuel counts, injuries, alliances, locations) automatically supersedes prior values on commit instead of colliding with earlier chapters.
- **Branching and save points:** Explore alternate timelines or "what if" rewrites, compare versions, inspect diffs, and undo changes without losing prior drafts.
- **Workspace prose commits (`commit_scene`):** Save long scenes cleanly from a workspace-relative UTF-8 file via `prose_path` (or inline `full_text`), atomically committing drafts, state deltas, beats, and optional chapter summaries.
- **Manuscript import & EPUB export:** Ingest existing drafts with reviewable extraction and export finished books to EPUB.

### Craft, voice anchors & genre engines
- **Golden Voice Anchor Bank (V0059):** Save curated `narrator_voice`, `character_dialogue`, `action_rhythm`, `intimacy_chemistry`, `system_voice`, and `anti_example` excerpts (`save_voice_anchor` / `list_voice_anchors`) and inject up to 8,000 characters of rating-gated recent chapter prose into scene packets without voice drift or stylistic mimicry.
- **Genre Craft Engines (`StyleIntent`) & Anti-Slop:** Tailored craft signals and deterministic checks across progression fantasy, LitRPG, sci-fi, explicit fiction, and webseries, including the 12-shelf anti-slop scanner (`save_scene_draft`) and rating-gated `StyleDirective::scan` signals (`fade_to_black_drift`, `litrpg_stat_wall`, `deflating_chapter_ending`) on `commit_scene`.
- **LitRPG system UI blocks:** Pandoc-style fenced divs (`::: system-box`) or backtick code fences (` ```system-box`, `system-notification`, `system-pull`, `system-quest`, or `system`) render as styled XHTML `div` blocks in exported EPUBs.
- **Dual-persona review & detached background checks:** Both `check_consistency` (`deep_check: true`) and `run_dual_persona_review` run as detached start-or-join background jobs (`status: "in_progress"` with `job_id`), applying genre-aware Target Reader lenses and preventing client timeouts.

### Autonomous authoring supervisor & decoupled drafting (`0.4.2`)
Once chapters are planned, the `authoring-supervisor` skill drives a SQLite-persisted loop (**draft → verify → revise → commit → mine → annotate → summarize → replan → checkpoint**) that resumes cleanly after any interruption:
- **`draft_mode = "decoupled_prose"` (V0060):** Splits creative prose from bookkeeping — Pass 1 sends a `## DIRECTOR'S CARD` for pure UTF-8 prose generation on `draft` (with continuation stitching and hidden-reasoning guards), and Pass 2 runs structured extraction across rating-cleared `["extract", "mine", "draft"]` routes.
- **In-run verification & revise:** Bounded `max_revise_attempts` (`0`–`2`) bounces continuity and craft warnings back to the drafter while scene context is hot.
- **Canon mining & ratification:** `mining_policy = "propose_all"` stages evidence-quoted canon deltas (matching present cast with aliases and normalized quantities) for explicit review via `canon-steward`.
- **Self-clearing checkpoints & living outline:** `checkpoint_policy` (`manual`, `auto_advisory`, `auto_strict`) coordinates deep consistency checks, sampled dual-persona reviews, cumulative `reader_memory` / rating-safe `open_questions`, and `[After Ch N]` `editorial_directives`; `replan_policy = "propose_all"` stages plan amendments when drafted reality diverges.

See [authoring supervisor](docs/authoring-supervisor.md) and [agent configuration](docs/spindle-agent-config.md).

### Fail-closed rating clearance & multi-model routing
Bind specific routes (`draft`, `extract`, `mine`, `review`, `reader_sim`, `line_edit`, `replan`, `plan`, `outline`, `research`, `embedding`, `import_*`, `style_*`, `continuity_semantic`) to OpenAI-compatible HTTP providers (such as Venice AI for uncensored explicit drafting), local Ollama/llama.cpp endpoints, Anthropic, OpenRouter, or Grok CLI via `.spindle/config.toml` / `spindle.toml`:
- **Strict rating gate:** All 7 `PROSE_BEARING_ROUTES` (`draft`, `mine`, `extract`, `line_edit`, `reader_sim`, `review`, `continuity_semantic`) enforce declared `ratings` (`general`, `teen`, `mature`, `explicit`). An `explicit` scene never reaches an uncleared model — routes fail closed instead of leaking prose, and explicit-capable prompts avoid cross-rating leakage back into general context.
- **Per-route tuning:** Configure `reasoning_effort`, `extra_body` (e.g., provider-specific `disable_thinking` or sampling flags — values are never logged), `temperature`, `max_tokens`, and token-calibrated prompt budgets per route.

### Long-running serial fiction & operator console
In HTTP mode (`SPINDLE_HTTP_ADDR=127.0.0.1:8787`), `/console` serves a 7-pane workspace (`Series`, `Editorial`, `Threads`, `Runs`, `Manuscript`, `Canon queue`, `Plan queue`) driven live by run event streams (`GET /events`) and read-only `GET /console/api/*` endpoints, executing author ratification and release actions through guarded `POST /mcp` sessions:
- `get_series_status`, `prepare_episode_release`, `release_episode` — local immutable chapter snapshots and revision tracking (nothing is published externally).
- `read_episode` — cumulative reader simulation across runs and books with automatic invalidation on manuscript/contract/model edits.
- `get_editorial_queue`, `decide_editorial_item` — turn reader concerns into reviewed revision directives.
- `get_model_usage` — provider token, timing, and truncation accounting.

---

## A first session

Each step is a short prompt to your MCP-connected AI assistant:

1. **Create the project** (sets up the story bible, Book 1, Chapter 1, and reader contract).
2. **Design & plan** using `new-book`, `character-creator`, `worldbuilder`, and `plot-architect` (`planning_begin` / `planning_advance` / `planning_decide` stage premises, arcs, and chapter scene manifests).
3. **Optionally seed voice anchors** with `save_voice_anchor` so scenes match your prose rhythm and avoid stylistic drift.
4. **Prepare scene context** (`prepare_scene`) to assemble characters present, location/exit state, evolving facts, overdue promises, style directives, and recent prose.
5. **Draft & commit atomically** — write prose into a workspace file and pass `prose_path` to `commit_scene` (with `authorship: "assistant"` for host AI prose, or a generation receipt for offloaded explicit routes), recording state updates, beats, and summaries in one transaction — or launch an autonomous `authoring-supervisor` run across a stretch of chapters.

---

## Embedded skills (14)

Spindle ships 14 domain skills accessible via `list_skills` / `get_skill` / `get_reference` and `bible://skills/*`:

- `spindle` — host-neutral entry skill for project recovery, profile switching, and workflow routing
- `new-book` — premise-to-plan ratification workflow before drafting starts
- `bible-librarian` — story bible search, resource lookup, and spoiler-bounded exports
- `authoring-supervisor` — autonomous multi-chapter drafting, verification, checkpoints, and living outlines
- `scene-writer` — context packet assembly, decoupled/offloaded drafting, voice anchors, and scene commits
- `character-creator` — character sheets, psychology, voice profiles, initial states, relationships, and arcs
- `worldbuilder` — realms, locations, factions, religions, economies, quantities, calendars, world rules, and terms
- `plot-architect` — plot lines, conflicts, themes, motifs, promises, pacing curves, and scene outlines
- `continuity-editor` — deterministic consistency checks, fact lifecycle, and surgical continuity fixes
- `canon-steward` — staged canon-delta and plan-amendment ratification queues
- `editor` — developmental edits, dual-persona reviews, style profiles, and pre-publish EPUB checks
- `revision-manager` — branches, Loom alternatives, save points, diffs, undo, and style learning
- `researcher` — project-local research library, provenance, and normalized tag matching
- `manuscript-importer` — multi-pass ingestion of existing prose with entity extraction

See [docs/README.md](docs/README.md) for the full documentation map, [docs/tool-profiles.md](docs/tool-profiles.md) for profile & tool counts (`spindle-mcp profiles`), and [docs/spindle-architecture.md](docs/spindle-architecture.md) for crate and data architecture.

---

## Architecture & Contributing

Spindle is a 5-crate Rust workspace (`edition = "2024"`, SQLite persistence via `rusqlite` + `refinery` + `sqlite-vec`):

- `spindle-core` — pure domain types, validators, craft scanners, and DTOs
- `spindle-skills` — compile-time embedded skills and generated MCP profiles
- `spindle-adapters` — SQLite repositories, services, model routing, tokenization, and FTS/vector search
- `spindle-harness` — resumable authoring-supervisor state machine, artifacts, and batch CLI
- `spindle-mcp` — stdio/HTTP MCP server, operator CLI subcommands, and `/console`

Common developer commands (see [CONTRIBUTING.md](CONTRIBUTING.md) and [`Makefile`](Makefile)):

```bash
make fmt-check
make lint
cargo test --workspace -- --skip authoring_supervisor_integration_flow
python3 tools/profile_snapshot_probe.py
```

Build the server binary used by the repository `.mcp.json` (`target/release/spindle-mcp`):

```bash
cargo build --release -p spindle-mcp -p spindle-harness
```
