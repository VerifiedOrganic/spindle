# Contributing

Spindle is a five-crate Rust workspace with Python and Node checks around it.
Run every command from the repository root.

| You want to | Section |
|---|---|
| Set up a toolchain | [Set up](#set-up) |
| Run the server from a checkout | [Run from source](#run-from-source) |
| Know where a change belongs | [Crate boundaries](#crate-boundaries) |
| Run what CI runs | [Run the checks](#run-the-checks) |
| Change tools, profiles, schemas, or skills | [Changing the tool surface](#changing-the-tool-surface) |
| Edit documentation | [Writing guide](docs/writing-guide.md) |

## Set up

Install a current stable Rust toolchain with `rustfmt` and `clippy`, plus
Python 3 and Node.js for the non-Rust checks.

```bash
rustup component add rustfmt clippy
```

## Run from source

Build and run the server over stdio:

```bash
cargo build --release -p spindle-mcp
./target/release/spindle-mcp
```

The repository's `.mcp.json` points at the prebuilt
`target/release/spindle-mcp`, so an MCP client never waits on compilation or
the Cargo lock during `initialize`.

Spindle resolves the nearest `.spindle/` workspace (`.spindle/spindle.db` and
`.spindle/config.toml`) and otherwise falls back to the platform data
directory, unless `--data-dir` / `SPINDLE_DATA_DIR` or `--config` /
`SPINDLE_CONFIG` override it. See
[Project-local workspaces](docs/project-local-workspaces.md) and
[Agent configuration](docs/spindle-agent-config.md).

The operator utilities `configure-agents`, `test-agent`, `init-grok-skills`,
`rebuild-search-index`, `backfill-scene-source-offsets`, and
`operator-delete-scene` are `spindle-mcp` subcommands, not model-facing MCP
tools.

## Crate boundaries

| Crate | Owns |
|---|---|
| `spindle-core` | Shared models, validator contracts, and public tool and resource DTOs. No transport or persistence details |
| `spindle-adapters` | SQLite repositories, services, migrations, Markdown and context assembly, guidance, and the model router and other outbound integrations |
| `spindle-skills` | Packages the root `skills/` folder into the binary at build time |
| `spindle-mcp` | The process entry point: MCP and HTTP transports, tool and resource wiring, profiles, and the CLI. Handlers parse, call services, and serialize |
| `spindle-harness` | Operator automation over MCP for batch drafting, checkpoints, and resume, with its own CLI |

[Architecture](docs/spindle-architecture.md) explains how they fit. For quick
feedback while moving code or DTOs between crates:

```bash
cargo test -p spindle-core --test architecture_boundaries
```

## Run the checks

CI (`.github/workflows/ci.yml`) runs this suite. Run it before opening a pull
request:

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

The `Makefile` has shortcuts for the Rust checks: `make check`, `make fmt`,
`make fmt-check`, `make lint`, `make test`, `make validate`, and
`make release`. `make help` lists the rest.

Performance regression tests are opt-in:

```bash
cargo test -p spindle-core --features perf
cargo test -p spindle-adapters --features perf
```

[Evals](evals/README.md) covers the eval harnesses in detail.

## Changing the tool surface

Tool names, input schemas, profiles, and skill manifests are public surface.
A change to any of them must keep these files in sync, and CI checks each one:

| File | Holds |
|---|---|
| `tools/profile-budgets.json` | Per-profile tool and context budgets |
| `tools/generated-profiles.json` | The generated tool list per profile |
| `crates/spindle-mcp/src/tools/snapshots/` | The `tools/list` snapshot per profile |
| `crates/spindle-mcp/src/tools/quality/legacy-schema-inventory.json` | Known schema lint exceptions |

When you mean to change the catalog, manifests, or schema lints, regenerate
the snapshots explicitly:

```bash
SPINDLE_UPDATE_SNAPSHOTS=1 cargo test -p spindle-mcp tools_list_matches_snapshots_for_every_profile
SPINDLE_UPDATE_SKILL_SNAPSHOT=1 cargo test -p spindle-mcp metadata_matches_snapshot
SPINDLE_UPDATE_SCHEMA_INVENTORY=1 cargo test -p spindle-mcp tool_schema_lint
```

Model-facing profiles never include the CLI-only operator commands listed in
`OPERATOR_ONLY_TOOLS`. Branch and revision workflows are public MCP surface
too, so keep their docs, tests, and skills aligned. The root `skills/` folder
is the source of truth for embedded skills; see
[Skill manifests](docs/skill-manifests.md).

SQLite migrations live in `crates/spindle-adapters/migrations/`; see its
[README](crates/spindle-adapters/migrations/README.md).

## Change guidelines

- Cover behavior changes with focused tests.
- Prefer explicit typed contracts to loose JSON blobs.
- When public tool behavior changes, update the user docs and the embedded
  skills in the same change.
- Never commit local data directories, generated runtime state, API keys, or
  machine-specific client configuration.
