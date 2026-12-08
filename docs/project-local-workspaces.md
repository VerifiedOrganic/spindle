[Spindle](../README.md) › [Docs](README.md) › Project-local workspaces

# Project-local workspaces

Each book keeps its Spindle state in a `.spindle/` folder inside the book
folder: the story bible database, the agent config, artifacts, and runtime
files. Open a client in the book folder and Spindle finds that workspace, so
two books never share a database or bleed context into each other unless you
point them at the same data on purpose.

## Layout

`spindle-mcp init` creates the `.spindle/` folder and installs the Codex entry
skill at `~/.agents/skills/spindle/SKILL.md`.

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

## How Spindle finds the workspace

The server and every CLI command resolve the data directory and the config
file separately, from the current working directory.

| Data directory, first match wins | Database file |
|---|---|
| `--data-dir` or `SPINDLE_DATA_DIR` | `spindle.db` if the path ends in `.spindle` or already holds `spindle.db`, otherwise `spindle.sqlite` |
| The nearest `.spindle/` folder, walking up from the working directory | `spindle.db` |
| The platform data directory: `~/Library/Application Support/spindle` on macOS, `~/.local/share/spindle` on Linux, the local app data folder on Windows | `spindle.sqlite` |

| Config file, first match wins |
|---|
| `--config` or `SPINDLE_CONFIG` |
| `.spindle/config.toml` in the nearest workspace, if the file exists |
| `spindle.toml` in the working directory |
| `~/.spindle/config.toml` |

> [!IMPORTANT]
> `SPINDLE_DATA_DIR` doesn't choose the config file. If a client points
> `SPINDLE_DATA_DIR` at a book's data from outside the book folder, also set
> `SPINDLE_CONFIG`, or that client loads a different config or none.

Without any config file, Spindle uses its built-in local model routes. See
[Agent configuration](spindle-agent-config.md#config-file-locations).

## Prose files

`commit_scene` accepts a `prose_path` instead of inline `full_text`, which
keeps long scenes out of the tool call. The path:

- is relative to the workspace root, the folder that contains `.spindle/`,
  never absolute and never containing `..`;
- must resolve to a regular UTF-8 file of at most 2 MB inside the workspace,
  after following symlinks;
- can't be a dotfile or anything inside `.spindle/`.

## Git

Keep the book folder in Git, but not the database.

### What Git ignores

The SQLite database changes on every run, can't be merged, and isn't readable
as text. `spindle-mcp init` writes `.spindle/.gitignore` with the runtime-only
files, and server startup adds any missing entries to existing workspaces
without touching lines you added:

```gitignore
# Spindle local database and runtime files
spindle.db
spindle.db-journal
spindle.db-shm
spindle.db-wal
spindle.db.migration.lock
runtime/
```

### What to commit

| Commit | Why |
|---|---|
| `.spindle/config.toml` | It defines the model routes, prompts, and agents, so another machine or collaborator gets the same setup. API keys stay in environment variables, not in this file |
| `exports/` | In a project-local workspace, EPUB and bible exports go to `exports/` at the book folder's root, outside `.spindle/`. Commit the ones you want to keep or share |
| Seed files and backup snapshots | If you generate JSON seed files or durable snapshots, commit them as the source for rebuilding the bible on a new machine |

Keep tokenizer caches and calibration probe files out of Git.
