# Contributing

Spindle is a Rust workspace. Run commands from the repository root.

## Development Setup

Install a current stable Rust toolchain with `rustfmt` and `clippy`.

```bash
rustup component add rustfmt clippy
```

## Validation

Before opening a change, run the full CI check suite (`.github/workflows/ci.yml`):

```bash
cargo fmt --all -- --check
cargo test --workspace -- --skip authoring_supervisor_integration_flow
cargo build -p spindle-mcp
python3 -m unittest discover -s tools -p 'test_*.py'
python3 tools/profile_snapshot_probe.py
python3 evals/anti_slop.py self-test
python3 evals/anti_slop.py drift
python3 evals/anti_slop.py report
python3 evals/prose_judge.py self-test
python3 evals/plan_judge.py self-test
python3 evals/continuity_recall.py self-test
python3 evals/continuity_recall.py
python3 evals/continuity_recall.py held-out
node crates/spindle-mcp/tests/console_antislop_timeline.cjs
cargo clippy --workspace --all-targets -- -D warnings
```

Equivalent `Makefile` shortcuts exist for common Rust checks (`make check`,
`make fmt`, `make fmt-check`, `make lint`, `make test`, `make validate`,
`make release`). When you intentionally update tool catalogs, skill manifests, or
schema lints, regenerate snapshots explicitly with:

```bash
SPINDLE_UPDATE_SNAPSHOTS=1 cargo test -p spindle-mcp tools_list_matches_snapshots_for_every_profile
SPINDLE_UPDATE_SKILL_SNAPSHOT=1 cargo test -p spindle-mcp metadata_matches_snapshot
SPINDLE_UPDATE_SCHEMA_INVENTORY=1 cargo test -p spindle-mcp tool_schema_lint
```

For focused architecture-boundary feedback while editing crate ownership or
DTO placement, run:

```bash
cargo test -p spindle-core --test architecture_boundaries
```

Performance regression tests are opt-in:

```bash
cargo test -p spindle-core --features perf
cargo test -p spindle-adapters --features perf
```

## Local Runtime

Build and run the MCP server in stdio mode (the repo `.mcp.json` expects the prebuilt `target/release/spindle-mcp` binary so MCP clients never block on compilation or the Cargo lock during `initialize`):

```bash
cargo build --release -p spindle-mcp
./target/release/spindle-mcp
```

By default Spindle resolves the nearest project-local `.spindle/` workspace
(`.spindle/spindle.db` and `.spindle/config.toml`), falling back to a platform
data directory unless overridden by `--data-dir` / `SPINDLE_DATA_DIR` or
`--config` / `SPINDLE_CONFIG` (see `docs/project-local-workspaces.md` and
`docs/spindle-agent-config.md`). Operator maintenance utilities (`configure-agents`,
`test-agent`, `init-grok-skills`, `rebuild-search-index`,
`backfill-scene-source-offsets`, `operator-delete-scene`) are CLI subcommands on
`spindle-mcp`, not model-facing MCP tools.

## Change Guidelines

- Keep `spindle-core` free of transport and persistence details.
- Put public tool/resource DTOs in `spindle-core`; keep MCP handlers thin.
- Put repository orchestration, markdown/context assembly, and outbound runtime
  integrations in `spindle-adapters`.
- Keep behavior changes covered by focused tests.
- Update user-facing docs and embedded skills when public tool behavior changes.
- Do not commit local data directories, generated runtime state, API keys, or
  machine-specific client configuration.
