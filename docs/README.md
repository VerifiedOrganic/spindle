# Spindle Documentation

Start here to navigate Spindle's guides, tool reference docs, architecture notes, and historical design records.

---

## User & Operator Guides

- [`codex.md`](codex.md) — Connecting Spindle to Codex, initializing `.codex/config.toml` and `$spindle`, host writing workflow, and runtime profile switching (`use_profile`).
- [`project-local-workspaces.md`](project-local-workspaces.md) — Project-local `.spindle/` directory layout, global fallback paths, `--data-dir` / `--config` precedence, `prose_path` confinement, and Git conventions.
- [`spindle-agent-config.md`](spindle-agent-config.md) — `.spindle/config.toml` / `spindle.toml` reference: model providers (Venice AI, OpenAI-compatible HTTP, Ollama, Anthropic, OpenRouter, Grok CLI), fail-closed rating gates (`general`, `teen`, `mature`, `explicit`), all 17 routing lanes, `reasoning_effort`, `extra_body`, tokenizers, CLI operator commands, and `SPINDLE_*` env vars.
- [`authoring-supervisor.md`](authoring-supervisor.md) — Autonomous multi-chapter supervisor (`authoring_*` tools), `draft_mode = "decoupled_prose"` (V0060), Golden Voice Anchors (V0059), evolving canonical facts, in-run verify/revise, self-clearing checkpoints, living outline (`replan_policy`), reader simulation, detached deep checks/reviews, and SSE run events.
- [`tool-profiles.md`](tool-profiles.md) — Generated startup profiles (12 profiles, 48-tool default `workflow-write`, 179-tool `full`), byte/token budgets, `use_profile` runtime switching, and semantic continuity evaluation commands.
- [`research-subsystem.md`](research-subsystem.md) — Project-local SQLite research library (all 9 `research_*` tools), normalized multi-word search & tag matching, fail-closed `research_query`, `source_policy`, and research resources.
- [`local-markdown-style-profiles.md`](local-markdown-style-profiles.md) — Deriving reusable style cards from Markdown corpora, style drift detection, revision patching, versioning, and complementarity with Golden Voice Anchors.
- [`fiction-anti-slop.md`](fiction-anti-slop.md) — The 12-shelf anti-slop scanner contract, `AntiSlopReport` telemetry, V0059 Voice Anchors, and boundary with `StyleDirective::scan` genre drift checks (`../references/anti-slop.md`).
- [`spindle-harness-usage.md`](spindle-harness-usage.md) — Companion guide for `spindle-harness` state management, HTTP `/console` v2 (7 panes + `POST /mcp`), and sample seed workflow (`spindle-harness-seed.example.json`).

---

## Architecture, Tool Surface & Contributor Reference

- [`spindle-architecture.md`](spindle-architecture.md) — Authoritative crate dependency graph, data model, fail-closed routing/rating chokepoints, planning engine Phases A–F, SQLite migration ledger (`V0001`–`V0060`), and service/repository layout.
- [`spindle-implementation-brief.md`](spindle-implementation-brief.md) — Condensed codebase orientation: workspace split, MCP profile surface summary, resource URIs, and recent architectural state.
- [`../crates/spindle-adapters/migrations/README.md`](../crates/spindle-adapters/migrations/README.md) — SQLite migration naming rules and explanation of the intentional `V0035` and `V0046` version gaps (`V0001`–`V0060`).
- [`skill-manifests.md`](skill-manifests.md) — Authoring rules for `skills/<name>/manifest.toml`, `skills/profiles.toml`, tool closure enforcement, load budgets, and snapshot updates.
- [`spindle-skills/README.md`](spindle-skills/README.md) — Canonical source-of-truth note for embedded skills (root `skills/` directory).
- [`tool-response-contracts.md`](tool-response-contracts.md) — Slim discovery `outputSchema` projection (`REFERENCED_OUTPUTS`) and `bible://contracts/tools/v1` / `get_reference` loading.
- [`tool-surface-guards.md`](tool-surface-guards.md) — Maintainer guide to schema lints (`tool_schema_lint`), closed-set enum enforcement, `skill_load_budgets`, and profile byte budgets.
- [`tool-migration-r.md`](tool-migration-r.md) — Release R / R+1 transition guide: removed legacy profiles and preview twins, remaining compatibility aliases, CLI-only `OPERATOR_ONLY_TOOLS`, and `commit_scene` `prose_path`.
- [`../evals/README.md`](../evals/README.md) — Evaluation suites (`anti_slop`, `prose_judge`, `plan_judge`, `continuity_recall` including `held-out-3`/`held-out-4`, `semantic_eval`, `critic_quality`, `spindle-tokenizer`).
- [`../CONTRIBUTING.md`](../CONTRIBUTING.md) — Local development, `Makefile` targets, full CI check suite, and crate-boundary change guidelines.
- [`../SECURITY.md`](../SECURITY.md) — Security posture, HTTP loopback protections, path confinement, secret-free logging, and vulnerability disclosure.

---

## Operator Console Product & UI Specs (Repo Root)

- [`../PRODUCT.md`](../PRODUCT.md) — Impeccable schema brief defining target users, capabilities, and evidence bar for Spindle's webseries workflows and `/console`.
- [`../DESIGN.md`](../DESIGN.md) — Visual design system tokens and CSS layout constraints strictly governing the embedded `/console` HTML UI (not backend architecture).

---

## Architecture Decision Records (`docs/adr/`)

- [`adr/0001-canon-delta-classes.md`](adr/0001-canon-delta-classes.md) — Canonical 14 delta classes and ratification boundary (`V0024`).
- [`adr/0002-authoring-run-event-journal.md`](adr/0002-authoring-run-event-journal.md) — Authoring run SQLite journal and SSE stream contract (`V0027`).
- [`adr/0003-plan-amendment-classes.md`](adr/0003-plan-amendment-classes.md) — Plan amendment classes and living-outline staging (`V0029`, `V0030`).
- [`adr/0004-initial-planning-ratification.md`](adr/0004-initial-planning-ratification.md) — Premise/arc/chapter planning ratification engine (`Phases A–F`).
- [`adr/0005-independent-canon-extraction.md`](adr/0005-independent-canon-extraction.md) — Independent canon-event store, reducers, and cutover controls (`PRs B–H`).

---

## Historical Design Specifications & Implementation Ledgers

These documents preserve design rationale, schema decisions, and rollout history. Where later code or migrations evolved, the codebase and [`spindle-architecture.md`](spindle-architecture.md) are canonical:

- [`spindle-evolution-design.md`](spindle-evolution-design.md) — Completed P0–P6 autonomous authoring evolution design.
- [`serial-fiction-implementation.md`](serial-fiction-implementation.md) — Completed serial-fiction & console implementation ledger.
- [`tool-surface-design.md`](tool-surface-design.md) — Completed Wave 2 / P4 tool-surface & profile slimming design.
- [`canon-memory-design.md`](canon-memory-design.md) — Completed Wave 2 / P2 canon-event memory & layered context design (`PRs A–H`).
- [`continuity-timing-design.md`](continuity-timing-design.md) — Completed story-time, pacing, and chronology continuity design.
- [`continuity-quantity-design.md`](continuity-quantity-design.md) — Completed quantity scheme, stock ledger, and price consistency design.
- [`planning-engine-design.md`](planning-engine-design.md) — Completed Wave 2 / P3 initial planning engine design (`Phases A–F`).
- [`drafting-and-revision-design.md`](drafting-and-revision-design.md) — Staged `DraftingPacketV1` / `critique_v1` drafting & revision design record.
- [`secret-knowledge-gating-design.md`](secret-knowledge-gating-design.md) — Secret-knowledge gating design (prompt/disclosure gating implemented; reveal-aware briefing remains future work).
- [`semantic-continuity-design.md`](semantic-continuity-design.md) — Experimental semantic continuity lane design and blind held-out measurement record (ships off by default).
