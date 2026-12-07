# Spindle conventions

- Treat `docs/spindle-architecture.md` and `docs/spindle-implementation-brief.md` as the source of truth for current architecture.
- Keep `docs/` focused on current material. Do not reintroduce a `docs/legacy/` or `docs/new/` directory.
- Keep `spindle-core` free of MCP transport concerns.
- Keep public tool/resource DTOs in `spindle-core`; MCP should parse, invoke
  services, and serialize responses.
- Keep root `skills/` as the source of truth for embedded skill assets.
- Keep SQLite migrations under `crates/spindle-adapters/migrations/`.
- Prefer explicit typed contracts over loose JSON blobs.
- Branch and revision workflows are public MCP surface area; keep docs, tests,
  and skills aligned when changing them.
- Model-facing MCP profiles (`workflow-write`, `full`, etc.) omit CLI-only
  `OPERATOR_ONLY_TOOLS` (`configure-agents`, `test-agent`, `init-grok-skills`,
  `rebuild-search-index`, `backfill-scene-source-offsets`, `operator-delete-scene`).
- Any tool-surface, profile, schema, or `skills/*/manifest.toml` change must
  keep `tools/profile-budgets.json`, `tools/generated-profiles.json`,
  `crates/spindle-mcp/src/tools/snapshots/`, and `legacy-schema-inventory.json`
  synchronized and pass `.github/workflows/ci.yml` (`tools/` probes + `evals/` + Node tests).
- `PRODUCT.md` and `DESIGN.md` at repo root govern the `/console` UI and
  serial-fiction workflows rather than core backend crate architecture.
