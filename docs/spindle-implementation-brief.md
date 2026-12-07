# Spindle implementation brief

Spindle is a local-first MCP server for fiction planning, drafting, branching,
revision, and story-bible search. This brief describes the current
implementation shape, the active architectural boundaries, and the remaining
cleanup direction.

## Architecture status

The implementation has a modularized service layer under
`crates/spindle-adapters/src/sqlite/service/` (rooted in `service.rs`), with
source-file bridge logic in `crates/spindle-adapters/src/sqlite/source_bridge.rs`.
Deterministic and cached validators surface directly on write-tool outputs
(`SaveSceneDraftOutput`, `ReviseSceneOutput`, `CommitSceneOutput`, etc.,
including `temporal_findings`, `world_rule_hits`, `voice_drift`,
`retcon_findings`, `style_warnings`, and `anti_slop`) as well as
`check_consistency`.

For new contributors, start with `docs/spindle-architecture.md` for the current
repo shape.

## Project snapshot

The server name is `spindle`. The implementation target is now a Rust workspace
with `spindle-core`, `spindle-adapters`, `spindle-skills`, `spindle-mcp`, and
`spindle-harness`. The server entry point lives in `spindle-mcp`, and the
default client transport is MCP stdio.

Repository inventory note: this section is intentionally non-exhaustive and
focuses on stable top-level orientation, not a full file listing.

Major roots you should expect:

- workspace crates under `crates/` (`spindle-core`, `spindle-adapters`,
  `spindle-skills`, `spindle-mcp`, `spindle-harness`)
- SQLite migrations under `crates/spindle-adapters/migrations/`
- operator and contributor docs under `docs/`
- skill definitions under root `skills/`
- reference material under `references/`

This brief records the actual implemented workspace and the intended long-term
boundaries.

## Product state

The original v0.1 loop is implemented and still matters: a client can create a
project, assemble scene context, save scene drafts, and persist downstream
state changes. The codebase now also includes post-v0.1 work in several areas.

The implemented surface now includes:

- the original scene drafting loop
- project structure tools for books and chapters
- expanded world entities such as factions, religions, economies, and terms
- plot, conflict, theme, motif, promise, and character-arc records
- pacing configuration, pacing curves, chapter plans, beat annotations, and
  chapter summaries
- consistency checks and semantic search
- public branch creation, switching, diff, merge, and save points
- revision workflows, alternatives workflows, and revision markers
- future knowledge, timeline events, temporal interventions, and system
  overlays
- manuscript import sessions, review queues, hydration, and canonical knowledge
  recording
- embedded craft references and model-route resources
- an optional streamable HTTP MCP transport plus read-only operational HTTP and
  SSE endpoints

## Architecture decisions

The current architecture keeps transport concerns out of the shared crates while
keeping the adapter-layer split in progress under the SQLite service modules.

- `spindle-core` owns shared tool contracts and context DTOs.
- `spindle-adapters` owns concrete database bootstrap, migrations,
  repositories, service implementations, local model routing, embedding logic,
  external model-agent config loading, and embedded guidance access.
- `spindle-skills` owns build-time embedding of root `skills/` and exports the
  embedded skill registry.
- `spindle-mcp` owns `rmcp`, resource URIs, initialize instructions, and thin
  tool handlers, plus an optional streamable HTTP MCP transport and read-only
  operational HTTP and SSE endpoints.
- `spindle-harness` owns operator automation over MCP for batch drafting,
  checkpointing, and resume workflows.
- Root `skills/` is the single source of truth for skill content.
- `crates/spindle-adapters/migrations/` is the source of truth for runtime
  SQLite migration SQL.
- Project resources use opaque IDs under the `bible://projects/{project_id}/`
  prefix.

The adapter extraction is real and storage-driver concerns are isolated.
`spindle-core` no longer owns the concrete database record structs, and it no
longer depends on persistence drivers. DB-shaped records, adapter-only storage
types, search embedding logic, model-routing details, and validator cache
persistence now live in `spindle-adapters`, while `spindle-core` stays focused
on shared tool contracts and public DTOs.

## Current repository layout

The layout evolves as migration and adapter modules are added. Use this stable
mental model instead of a frozen tree dump:

- `crates/spindle-core/src/`: shared models and non-transport contracts.
- `crates/spindle-adapters/src/`: database, repository, and service logic.
- `crates/spindle-mcp/src/`: MCP server/tool/resource wiring.
- `crates/spindle-skills/`: embedded skill asset packaging.
- `crates/spindle-harness/`: CLI harness for long-running MCP workflows.
- `crates/spindle-adapters/migrations/`: ordered SQLite schema migrations.
- `skills/`: root source-of-truth skill prompts.
- `docs/`: architecture plans, implementation notes, and operator references.

## Persistence model

The original v0.1 schema still anchors the system, but later migrations expand
the model significantly.

- The core project, character, location, world-state, world-rule, scene, and
  directed relationship records still exist.
- Internal branch support is now public and includes branch and save-point
  records.
- Story architecture records now cover factions, religions, economies, terms,
  plot lines, conflicts, themes, motifs, narrative promises, and character
  arcs.
- Pacing and planning records now cover pacing configuration, pacing curves,
  pacing trackers, chapter plans, scene beat annotations, and chapter
  summaries.
- Search records now cover embedded search documents and versioned embedding
  state.
- Revision markers persist downstream invalidation produced by scene revision
  workflows.
- Advanced records now cover future knowledge, timeline events, temporal
  interventions, and system overlays.
- Import records now cover sessions, source documents, segments, extracted
  mentions, clusters, dossiers, review items, resume snapshots, and hydration
  reports.
- Canonical knowledge now covers `knowledge_fact` records plus `knows`
  relations, with `future_knowledge` reserved for time-displaced knowledge.
  `canonical_fact.secret` / `concealment_note` and `knowledge_fact.secret_of_fact_id`
  (V0023) add the circle-of-trust secret gate.
- `canon_delta`, `plan_amendment`, `authoring_run_event`, and style-learning
  records (`V0024`–`V0031`).
- Receipts, aliases, deep-check cache, model-call attribution, serial-episode
  releases, reader memory, editorial queue, anti-slop suppressions, and branch
  idempotency (`V0032`–`V0048`, skipping intentional gap `V0046`).
- Initial planning staging/apply/generation, append-only canon event store &
  cutover state, layered derived memory, embedding generations, calendar leap
  rules, semantic continuity cache, Golden Voice Anchors, and authoring run
  `draft_mode` (`V0049`–`V0060`; 58 SQL files total skipping `V0035` and
  `V0046`). See the migration ledger in `docs/spindle-architecture.md`.

Typed contracts remain preferred over loose JSON blobs, even when the model has
expanded beyond the original v0.1 set.

## MCP surface

Spindle's tool catalog registers **188 tools** total across three disposition classes
(`tools/tool-dispositions.toml`):

- **12 generated MCP profiles** (`skills/profiles.toml`), switchable live via
  `use_profile` and inspectable with `spindle-mcp profiles`. Unset
  `SPINDLE_TOOL_PROFILE` starts **`workflow-write` (48 tools)**; **`full`
  (179 tools)** exposes all 174 retained plus 5 skill-declared compatibility
  tools. Legacy profiles (`minimal`, `write`, `import`, `authoring`,
  `legacy-all`) were removed in `0.4.0`.
- **6 CLI-only `OPERATOR_ONLY_TOOLS`** (`init_grok_skills`, `configure_agents`,
  `test_agent`, `rebuild_search_index`, `backfill_scene_source_offsets`,
  `operator_delete_scene`) are omitted from every model profile and denied on
  MCP transports; invoke them as `spindle-mcp` CLI subcommands instead.
- **3 unowned compatibility tools** (`archive_entity`, `delete_scene`,
  `set_narrator_voice`) stay out of `full` in favor of canonical replacements.

Key families across the 179 model-facing tools (see `docs/tool-profiles.md` and
`docs/tool-migration-r.md` for full profile breakdowns):

- session & profile routing: `list_projects`, `set_active_project`, `use_profile`, `list_skills`, `get_skill`, `get_reference`
- new-book planning & outlines: `planning_begin`, `planning_advance`, `planning_status`, `planning_decide`, `plan_chapter`, `set_book_outline`, `set_chapter_outline`, `create_pacing_*`, `set_arc_pacing_constraints`
- world, characters & quantities/time: `create_*`, `update_*` (`character`, `location`, `conflict`, `character_arc`, `world_rule`, `relationship`, `promise_status`), typed batch ops (`create_terms`, `create_motifs`, `create_narrative_promises`, `set_character_voice_profiles`), calendars/clocks (`set_project_calendar`, `set_scene_clock`, `set_timeline_event_clock`, `set_character_birth`), quantities (`set_project_quantity_scheme`, `commit_quantity_state`, `scan_scene_prices`, `derive_quantity_scheme_from_system_overlay`)
- drafting, voice anchors & atomic commits: `prepare_scene`, `commit_scene` (with `prose_path`), `save_voice_anchor`, `list_voice_anchors`, `continue_generation`, `revise_generation`, plus legacy `get_scene_context`, `get_chapter_briefing`, `save_scene_draft`, `commit_scene_changes`, `annotate_scene_beats`, `save_summary`
- autonomous supervisor & staging: 9 `authoring_*` tools (`draft_mode = "decoupled_prose"` supported), canon mining (`mine_scene_canon`, `list_canon_deltas`, `decide_canon_deltas`), living outline (`replan_chapter`, `list_plan_amendments`, `decide_plan_amendments`)
- serial releases, style profiles & research: `get_series_status`, `prepare_episode_release`, `release_episode`, `get_episode_release`, `read_episode`, `get_editorial_queue`, `decide_editorial_item`, `get_model_usage`; 13 style-profile/patch tools; 9 `research_*` tools
- continuity, branches, import & export: `check_consistency` (detached deep jobs + `semantic_mode`), `prepare_semantic_continuity`, `run_dual_persona_review` (detached jobs), `search_bible`, `create_branch`/`switch_branch`/`diff_branches`/`merge_branch`/`create_save_point`/`restore_save_point`, `list_changes`/`undo_change`, `import_*`, `export_*`, `compile_manuscript`, `export_recap`, `export_series_bible`

## Resource URIs and skill loading

Resource naming still follows the original ID-based direction, but the resource
surface is broader now.

- `bible://skills/{skill-name}` is used for embedded root skills (`list_skills` / `get_skill`).
- `bible://references/{reference-name}` is used for embedded craft/nested references (`get_reference`).
- `bible://contracts/tools/v1` and `bible://contracts/tools/v1/{name}` expose omitted large response schemas.
- `bible://system/model-routes` exposes the configured model adapter routes.
- `bible://config/agents` exposes sanitized configured agent state.
- `bible://config/routing` exposes configured route assignments (including `reasoning_effort`).
- `bible://{table}:{id}` resolves supported record entities directly.
- `bible://projects/{project_id}/continuity/health` exposes open findings, cache rows, branch lineage, and duplicate canonical fact diagnostics.
- `bible://projects/{project_id}/...` is used for project-scoped resources (including `pacing/overview`, `imports/{session_id}/structure`, `research*`, `style-profiles*`, and `style-profile-applications`).

Initialize instructions still steer the client toward the main setup and
drafting skills, while the broader skill set remains readable as resources.

## Optional HTTP surface

Spindle also keeps an experimental opt-in HTTP mode. This mode exposes the full
MCP surface over streamable HTTP at `/mcp` and read-only operational endpoints
for lightweight monitoring.

- `SPINDLE_HTTP_ADDR` enables the HTTP server instead of the stdio MCP
  transport for the foreground process.
- `/mcp` serves streamable HTTP MCP clients.
- `GET /health` returns server status, the `/mcp` endpoint, and the read-only
  operational endpoint list.
- `GET /model-routes` returns the current model-route snapshot.
- `GET /events` streams SSE. With no `topic` it streams the model-route
  snapshot (unchanged); with `?topic=run:<authoring_run_id>` it streams that
  authoring run's append-only event journal, `seq`-resumable via `Last-Event-ID`
  (ADR 0002).
- `/console` serves a single embedded operator page. Localhost-only
  `GET /console/api/*` endpoints remain read-only; series, reader review,
  release and author-decision actions use the guarded MCP tools at `/mcp`.

## Current cleanup direction

The remaining architecture work is not to re-prove the product. It is to finish
reconciling the code and docs around the adapter split and any remaining stale
assumptions.

The highest-value ongoing maintenance focus is keeping documentation, skill
prompts, and eval suites synchronized with shipped service behavior:

1. Keep `docs/tool-profiles.md`, `tools/profile-budgets.json`, and embedded
   `skills/` aligned whenever tool contracts evolve.
2. Expand real-world evaluation coverage across serial fiction, continuity
   recall, and decoupled explicit drafting.
3. Preserve strict crate ownership (`spindle-core` transport-free; `spindle-harness`
   coupled only to `spindle-core`).

## Review checklist

Use this checklist when reviewing the implementation against the current code
and docs.

1. `spindle-core` contains no `rmcp` transport code.
2. Root `skills/` remains the source of truth for skill assets, and
   `crates/spindle-adapters/migrations/` remains the source of truth for
   runtime SQLite migration SQL.
3. `spindle-mcp` depends on adapter-layer services rather than concrete core
   infrastructure code.
4. Public docs do not claim the repo is docs-only or limited to the original 9
   tools.
5. Branch-aware fallback works across the expanded read surface that now relies
   on inherited branch state.
6. Validation passes with `cargo fmt --all`, `cargo test --workspace`, and
   `cargo clippy --workspace --all-targets -- -D warnings`.
