# Spindle Project-Local Workspaces

Spindle supports a project-local workspace convention designed to make it easy to manage separate books independently. This allows you to work in a book folder, connect an MCP client, and resolve all story bible state, database files, configuration, and authoring run artifacts local to that folder.

## Workspace Layout

When you run `spindle-mcp init` in a folder, Spindle initializes a local
workspace by creating a `.spindle/` folder (and installing the global Codex
entry skill at `~/.agents/skills/spindle/SKILL.md`):

```
my-book/
├── exports/               # EPUB/Bible exports intended to be reviewed or committed
├── prose/                 # Optional workspace prose files passed via commit_scene(prose_path)
├── .spindle/
│   ├── spindle.db         # SQLite database holding this book's story bible and runs
│   ├── config.toml        # Project-specific agent & routing configuration
│   ├── artifacts/         # Scene drafts, extraction/review artifacts, and checkpoint reports
│   └── runtime/           # Temporary runtime files (spindle.addr, locks, authoring temp state)
```

## Resolution Semantics

When the Spindle MCP server starts or a Spindle CLI command runs:
1. It looks for the nearest ancestor `.spindle/` directory starting from the current working directory.
2. If found, all data, configuration (`.spindle/config.toml`), database (`.spindle/spindle.db`), and artifacts resolve to that local workspace.
3. If no `.spindle/` folder is found:
   - It falls back to the platform-global data directory (`~/.local/share/spindle` on Linux, `~/Library/Application Support/spindle` on macOS, with the database file named `spindle.sqlite`).
4. Explicit overrides (`--data-dir` / `SPINDLE_DATA_DIR` and `--config` / `SPINDLE_CONFIG`) always win and bypass workspace lookup. When `SPINDLE_DATA_DIR` points to a path ending in `.spindle` or already containing `spindle.db`, Spindle opens `spindle.db`; otherwise it opens `spindle.sqlite`.

### Workspace `prose_path` Confinement

When calling `commit_scene` with `prose_path` instead of inline `full_text`, paths resolve relative to the workspace root containing `.spindle/`, are size-capped at 2 MB, must be valid UTF-8, and reject dotfiles and `.spindle/` internals.

This structure guarantees that two separate book folders will never share DB states or bleed context unless you explicitly configure them to.

## Git & Version Control Conventions

We recommend the following practices when using Spindle with Git:

### What to Ignore

You should **not** commit the binary SQLite database to Git. It changes with every run, leads to binary merge conflicts, and is not human-readable. `spindle-mcp init` writes `.spindle/.gitignore` with these runtime-only entries, and startup appends any missing entries to existing workspaces:

```gitignore
# Spindle local database and runtime files
spindle.db
spindle.db-journal
spindle.db-shm
spindle.db-wal
spindle.db.migration.lock
runtime/
```

### What to Commit

- **Project Config**: Committing `.spindle/config.toml` is highly recommended. It defines the model routes, custom prompts, and target agents that make your book's compilation environment reproducible for other collaborators or machines.
- **Human-Readable Exports**: In project-local workspaces, EPUB and Bible exports are written to the repository-root `exports/` directory. Commit the outputs you want to preserve or share. This keeps publishable artifacts outside the runtime `.spindle/` directory.
- **Durable Snapshots/Metadata**: If you generate JSON seed files or durable backup snapshots, commit them to your repository to serve as the source of truth for rebuilding the story bible when cloning the book to a new machine. Keep tokenizer cache and calibration probe artifacts out of Git.
