[Spindle](../README.md) › [Docs](README.md) › Implementation brief

# Implementation brief

Spindle is a local MCP server for fiction planning, drafting, branching,
revision, and story-bible search. This brief is a contributor's summary of
what is implemented, where the boundaries sit, and what maintenance comes
next. For the full picture start with [Architecture](spindle-architecture.md);
together the two pages are the source of truth for the current architecture.

## At a glance

| Item | Value |
|---|---|
| Server name | `spindle` |
| Workspace | Five Rust crates: `spindle-core`, `spindle-adapters`, `spindle-skills`, `spindle-mcp`, `spindle-harness` |
| Entry point | `spindle-mcp` |
| Default transport | MCP over stdio, with optional Streamable HTTP |
| Tools | [Registered tools by disposition](skill-manifests.md#tool-dispositions) |
| Profiles | 12 generated profiles from `skills/profiles.toml`. See [Tool profiles](tool-profiles.md#profiles) |
| Storage | SQLite, with 81 migrations through `V0083` in `crates/spindle-adapters/migrations/` |

The service layer is split into modules under
`crates/spindle-adapters/src/sqlite/service/`, rooted in `service.rs`, with
source-file bridge logic in `crates/spindle-adapters/src/sqlite/source_bridge.rs`.
Deterministic and cached validators report directly on write-tool outputs
(`SaveSceneDraftOutput`, `ReviseSceneOutput`, `CommitSceneOutput`, and others,
including `temporal_findings`, `world_rule_hits`, `voice_drift`,
`retcon_findings`, `style_warnings`, and `anti_slop`) as well as through
`check_consistency`.

## Repository layout

The tree changes as modules are added, so use this map rather than a file
listing:

| Path | Holds |
|---|---|
| `crates/spindle-core/src/` | Shared models and non-transport contracts |
| `crates/spindle-adapters/src/` | Database, repository, and service logic |
| `crates/spindle-mcp/src/` | MCP server, tool, and resource wiring |
| `crates/spindle-skills/` | Embedded skill asset packaging |
| `crates/spindle-harness/` | CLI harness for long-running MCP workflows |
| `crates/spindle-adapters/migrations/` | Ordered SQLite schema migrations |
| `skills/` | Source-of-truth skill prompts |
| `references/` | Embedded craft references |
| `docs/` | Architecture, guides, and operator references |

## Boundaries

- `spindle-core` owns shared tool contracts and context DTOs. It holds no
  concrete database record structs and depends on no persistence driver.
- `spindle-adapters` owns database bootstrap, migrations, repositories,
  service implementations, local model routing, embeddings, agent config
  loading, and embedded guidance access. DB-shaped records, adapter-only
  storage types, search embedding logic, model-routing details, and validator
  cache persistence all live here.
- `spindle-skills` embeds the root `skills/` folder at build time and exports
  the skill registry.
- `spindle-mcp` owns `rmcp`, resource URIs, initialize instructions, and thin
  tool handlers, plus the optional Streamable HTTP transport and read-only
  operational HTTP and SSE endpoints.
- `spindle-harness` owns operator automation over MCP for batch drafting,
  checkpoints, and resume, and depends only on `spindle-core`.
- Root `skills/` is the only source of skill content, and
  `crates/spindle-adapters/migrations/` the only source of runtime migration
  SQL.
- Project resources use opaque IDs under `bible://projects/{project_id}/`.

## What is implemented

The core loop works end to end: a client creates a project, assembles scene
context, saves scene drafts, and records the state changes that follow. Around
it, Spindle implements:

- project structure tools for books and chapters;
- world entities such as factions, religions, economies, and terms;
- plot, conflict, theme, motif, promise, and character-arc records;
- pacing configuration and curves, chapter plans, beat annotations, and
  chapter summaries;
- consistency checks and semantic search;
- branch creation, switching, diff, merge, and save points;
- revision, alternatives, and revision-marker workflows;
- future knowledge, timeline events, temporal interventions, and system
  overlays;
- manuscript import sessions, review queues, hydration, and canonical
  knowledge recording;
- embedded craft references and model-route resources;
- the optional Streamable HTTP transport with read-only operational HTTP and
  SSE endpoints.

## Persistence model

- Core records: project, character, location, world state, world rule, scene,
  and directed relationship.
- Branches and save points.
- Story architecture: factions, religions, economies, terms, plot lines,
  conflicts, themes, motifs, narrative promises, and character arcs.
- Pacing and planning: pacing configuration, curves, and trackers, chapter
  plans, scene beat annotations, and chapter summaries.
- Search: embedded search documents and versioned embedding state.
- Revision markers for downstream invalidation from scene revisions.
- Advanced records: future knowledge, timeline events, temporal
  interventions, and system overlays.
- Import: sessions, source documents, segments, extracted mentions, clusters,
  dossiers, review items, resume snapshots, and hydration reports.
- Canonical knowledge: `knowledge_fact` records and `knows` relations, with
  `future_knowledge` reserved for time-displaced knowledge. The secret gate
  uses `canonical_fact.secret`, `concealment_note`, and
  `knowledge_fact.secret_of_fact_id`.
- Staging and learning: `canon_delta`, `plan_amendment`,
  `authoring_run_event`, and style-learning records.
- Operations: receipts, aliases, the deep-check cache, model-call
  attribution, serial episode releases, reader memory, the editorial queue,
  anti-slop suppressions, and branch idempotency.
- Planning and memory: initial planning staging, apply, and generation, the
  append-only canon event store and cutover state, layered derived memory,
  embedding generations, calendar leap rules, the semantic continuity cache,
  voice anchors, and the authoring run `draft_mode`.

The [migration ledger](spindle-architecture.md) in the architecture doc maps
these to migration numbers, and the
[migrations README](../crates/spindle-adapters/migrations/README.md) explains
the two gaps. Typed contracts stay preferred over loose JSON blobs.

## MCP surface

The [tool disposition ledger](../tools/tool-dispositions.toml) records the
shipped tools by classification.

| Group | Where |
|---|---|
| Retained | Model-facing, owned by a skill or reference |
| Skill-declared compatibility | Model-facing |
| Unowned compatibility (`archive_entity`, `delete_scene`, `set_narrator_voice`) | Kept out of `full` in favor of canonical replacements |
| Operator (`OPERATOR_ONLY_TOOLS`) | Available as CLI subcommands, omitted from every model profile, and refused on MCP transports. Includes `init_grok_skills`, `configure_agents`, `test_agent`, `rebuild_search_index`, `backfill_scene_source_offsets`, and `operator_delete_scene` |

List the generated profiles with `spindle-mcp profiles` and switch live with
`use_profile`. Unset `SPINDLE_TOOL_PROFILE` starts `workflow-write`. `full`
exposes all retained and skill-declared compatibility tools. See
[Tool profiles](tool-profiles.md) and [Tool migration](tool-migration-r.md).

### Main model-facing tool families

| Family | Tools |
|---|---|
| Session and profiles | `list_projects`, `set_active_project`, `use_profile`, `list_skills`, `get_skill`, `get_reference` |
| New-book planning and outlines | `planning_begin`, `planning_advance`, `planning_status`, `planning_decide`, `plan_chapter`, `set_book_outline`, `set_chapter_outline`, `create_pacing_*`, `set_arc_pacing_constraints` |
| World, characters, quantities, and time | `create_*`; `update_*` for `character`, `location`, `conflict`, `character_arc`, `world_rule`, `relationship`, and `promise_status`; batch `create_terms`, `create_motifs`, `create_narrative_promises`, `set_character_voice_profiles`; calendars and clocks (`set_project_calendar`, `set_scene_clock`, `set_timeline_event_clock`, `set_character_birth`); quantities (`set_project_quantity_scheme`, `commit_quantity_state`, `scan_scene_prices`, `derive_quantity_scheme_from_system_overlay`) |
| Drafting and commits | `prepare_scene`, `commit_scene` (with `prose_path`), `save_voice_anchor`, `list_voice_anchors`, `continue_generation`, `revise_generation`, and the older `get_scene_context`, `get_chapter_briefing`, `save_scene_draft`, `commit_scene_changes`, `annotate_scene_beats`, `save_summary` |
| Authoring runs and staging | The 9 `authoring_*` tools (with `draft_mode = "decoupled_prose"`), canon mining (`mine_scene_canon`, `list_canon_deltas`, `decide_canon_deltas`), and the living outline (`replan_chapter`, `list_plan_amendments`, `decide_plan_amendments`) |
| Whole-book review | `prepare_book_review` provides read-only book evidence on `release` and `full` |
| Serial releases | `get_series_status`, `prepare_episode_release`, `release_episode`, `get_episode_release`, `read_episode`, `get_editorial_queue`, `decide_editorial_item`, `get_model_usage` |
| Style and research | 17 style-profile and revision-patch tools, and 9 `research_*` tools |
| Continuity, branches, import, and export | `check_consistency` (background deep jobs and `semantic_mode`), `prepare_semantic_continuity`, `run_dual_persona_review` (background jobs), `search_bible`, `create_branch`, `switch_branch`, `diff_branches`, `merge_branch`, `create_save_point`, `restore_save_point`, `list_changes`, `undo_change`, `import_*`, `export_*`, `compile_manuscript`, `export_recap`, `export_series_bible` |

## Resources and skill loading

| URI | Serves |
|---|---|
| `bible://skills/{skill-name}` | Embedded root skills (`list_skills`, `get_skill`) |
| `bible://references/{reference-name}` | Embedded craft and nested references (`get_reference`) |
| `bible://contracts/tools/v1`, `bible://contracts/tools/v1/{name}` | Large response schemas left out of discovery, see [Tool response contracts](tool-response-contracts.md) |
| `bible://system/model-routes` | The configured model routes |
| `bible://config/agents` | Agent state without secrets |
| `bible://config/routing` | Route assignments, including `reasoning_effort` |
| `bible://{table}:{id}` | Supported records, directly |
| `bible://projects/{project_id}/continuity/health` | Open findings, cache rows, branch lineage, and duplicate canonical fact diagnostics |
| `bible://projects/{project_id}/...` | Project resources, including `pacing/overview`, `imports/{session_id}/structure`, `research*`, `style-profiles*`, and `style-profile-applications` |

Initialize instructions point the client at the main setup and drafting
skills, and every other skill stays readable as a resource.

## HTTP mode

Setting `SPINDLE_HTTP_ADDR` runs the server over HTTP instead of stdio for the
foreground process. This mode is opt-in and experimental.

| Endpoint | Serves |
|---|---|
| `/mcp` | Streamable HTTP MCP clients, the full MCP surface |
| `GET /health` | Server status, the `/mcp` endpoint, and the list of read-only endpoints |
| `GET /model-routes` | The current model-route snapshot |
| `GET /events` | Server-sent events. With no `topic`, the model-route snapshot; with `?topic=run:<authoring_run_id>`, that run's append-only event journal, resumable by `seq` through `Last-Event-ID` ([ADR 0002](adr/0002-authoring-run-event-journal.md)) |
| `/console` | One embedded operator page. Its loopback-only `GET /console/api/*` endpoints are read-only; series, reader review, release, and author-decision actions go through the guarded MCP tools at `/mcp` |

## Maintenance direction

The product is proven; the remaining work is keeping code and docs reconciled
around the adapter split and removing stale assumptions. In priority order:

1. Keep [Tool profiles](tool-profiles.md), `tools/profile-budgets.json`, and
   the embedded `skills/` aligned whenever tool contracts change.
2. Widen real-world evaluation across serial fiction, continuity recall, and
   decoupled explicit drafting. See [Evaluations](../evals/README.md).
3. Keep crate ownership strict: `spindle-core` free of transport code, and
   `spindle-harness` coupled only to `spindle-core`.

## Review checklist

Use this when reviewing the implementation against the code and docs.

1. `spindle-core` contains no `rmcp` transport code.
2. Root `skills/` is still the source of truth for skill assets, and
   `crates/spindle-adapters/migrations/` for runtime migration SQL.
3. `spindle-mcp` depends on adapter-layer services rather than concrete core
   infrastructure.
4. Public docs don't describe the repository as docs-only or limited to the
   first nine tools.
5. Branch-aware fallback works across the read surface that relies on
   inherited branch state.
6. `cargo fmt --all`, `cargo test --workspace`, and
   `cargo clippy --workspace --all-targets -- -D warnings` pass.
