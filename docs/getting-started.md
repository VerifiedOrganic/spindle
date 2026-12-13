[Spindle](../README.md) › [Docs](README.md) › Getting started

# Getting started

Install `spindle-mcp`, give a book its own workspace, connect your AI client,
and commit a first scene.

If you already have a Spindle workspace, follow [Upgrade and recovery](upgrade-and-recovery.md)
before opening it with 0.4.5.

| You'll | With |
|---|---|
| Install the server | A release archive or `cargo build` |
| Create a book workspace | `spindle-mcp init` |
| Connect a client | `claude mcp add`, `grok mcp add`, or the Codex config |
| Check the connection | `list_projects` |
| Plan a book and draft a scene | The `spindle` and `new-book` skills, `prepare_scene`, `commit_scene` |

> [!NOTE]
> The release checksum example shows 0.4.5. The command output was captured
> with `spindle-mcp` 0.4.4. Home-directory paths are shortened to `~`, and
> long output is trimmed with `...`.

## Prerequisites

You need an MCP client: Claude Code, Codex, Grok, or any client that can start
a stdio MCP server. To build from source you also need a stable Rust toolchain
([rustup](https://rustup.rs/)). Git is optional but recommended for your book
folder.

You don't need a model API key. Your AI client writes the prose, and Spindle
only calls models of its own if you configure routes later.

## Step 1: Install spindle-mcp

Every release on the
[Releases page](https://github.com/VerifiedOrganic/spindle/releases/latest)
has one archive per platform, each with a `.sha256` checksum file beside it:

| Platform | Archive |
|---|---|
| macOS, Apple silicon | `spindle-vX.Y.Z-aarch64-apple-darwin.tar.gz` |
| macOS, Intel | `spindle-vX.Y.Z-x86_64-apple-darwin.tar.gz` |
| Linux x86_64 | `spindle-vX.Y.Z-x86_64-unknown-linux-gnu.tar.gz` |
| Windows x86_64 | `spindle-vX.Y.Z-x86_64-pc-windows-msvc.zip` |

An archive unpacks to a `spindle-vX.Y.Z-<platform>/` folder holding
`spindle-mcp`, `spindle-harness`, `LICENSE`, and `README.md`. On macOS or Linux,
download the latest release with the [GitHub CLI](https://cli.github.com/),
check it, and put `spindle-mcp` on your `PATH` (swap in your platform's name):

```bash
gh release download --repo VerifiedOrganic/spindle --pattern '*-aarch64-apple-darwin.tar.gz*'
shasum -a 256 -c spindle-v*-aarch64-apple-darwin.tar.gz.sha256
tar -xzf spindle-v*-aarch64-apple-darwin.tar.gz
mkdir -p ~/.local/bin
cp spindle-v*-aarch64-apple-darwin/spindle-mcp ~/.local/bin/
```

The checksum line should end in `OK`:

```text
spindle-v0.4.5-aarch64-apple-darwin.tar.gz: OK
```

You can also download both files from the Releases page in a browser. On
Windows, unpack the `.zip` and put the folder holding `spindle-mcp.exe` on
your `PATH`.

To build from source instead:

```bash
git clone https://github.com/VerifiedOrganic/spindle
cd spindle
cargo build --release -p spindle-mcp -p spindle-harness
```

The binaries land in `target/release/`. Check that the one on your `PATH`
runs:

```bash
spindle-mcp --help
```

```text
Spindle MCP server + helper commands

Usage: spindle-mcp [OPTIONS] [COMMAND]

Commands:
  profiles                       List startup profiles, enabled workflow units, and required capabilities
  init-codex                     Install the Spindle writing skill globally for Codex (~/.agents/skills/)
  init-grok-skills               Initialize Grok-compatible skill adapters so Spindle's bible://skills/* work as first-class skills in the Grok TUI (similar to how they appear in Claude)
  configure-agents               Validate and report an agent configuration file (operator CLI)
  test-agent                     Send one test prompt through a configured agent or route (operator CLI)
  ...
  init                           Initialize a local workspace (.spindle/) and install the global Codex skill
  help                           Print this message or the help of the given subcommand(s)

Options:
      --data-dir <DATA_DIR>  Override the Spindle data directory (same as SPINDLE_DATA_DIR)
      --config <CONFIG>      Override the agent configuration file (same as SPINDLE_CONFIG)
  -h, --help                 Print help
...
```

Run with no command, `spindle-mcp` is the MCP server itself, speaking MCP over
stdin and stdout. Your client starts it; you don't run it by hand.

## Step 2: Create a book workspace

Give each book its own folder and run `spindle-mcp init` inside it:

```bash
mkdir -p ~/books/my-book && cd ~/books/my-book
git init
spindle-mcp init
```

```text
Initialized Spindle project-local workspace at ~/books/my-book/.spindle
Spindle skill ready for Codex: ~/.agents/skills/spindle/SKILL.md
Connect the spindle MCP server in Codex, select your writing model in the host client, and use $spindle (loads specialist skills on demand via get_skill).
```

`init` creates the workspace and installs the `$spindle` entry skill for
Codex. If you don't use Codex, the skill file is harmless.

| Path | What it is |
|---|---|
| `.spindle/config.toml` | Model routes for this book. Every line starts commented out |
| `.spindle/.gitignore` | Keeps the database and `runtime/` out of Git |
| `.spindle/artifacts/` | Drafts, reviews, and checkpoint reports from authoring runs |
| `.spindle/runtime/` | Locks and other files that only matter while the server runs |
| `.spindle/spindle.db` | The story bible and manuscript. Created the first time the server starts |

Spindle finds this workspace by walking up from the directory the server
starts in, so the client must start it inside the book folder.
[Project-local workspaces](project-local-workspaces.md) covers the lookup
order, overrides, and what to commit.

## Step 3: Connect your client

Run the command for your client from inside the book folder. Each one writes
a project-scoped config, so the server starts in the book folder.

<details open>
<summary>Claude Code</summary>

```bash
claude mcp add --scope project spindle -- spindle-mcp
```

```text
Added stdio MCP server spindle with command: spindle-mcp to project config
File modified: ~/books/my-book/.mcp.json
```

The command writes `.mcp.json`:

```json
{
  "mcpServers": {
    "spindle": {
      "type": "stdio",
      "command": "spindle-mcp",
      "args": [],
      "env": {}
    }
  }
}
```

Claude Code asks you to approve a project-scoped server the first time it
starts.

</details>

<details>
<summary>Grok</summary>

```bash
grok mcp add --scope project spindle spindle-mcp
```

```text
Added stdio MCP server 'spindle' with command: spindle-mcp to project config
File modified: ~/books/my-book/.grok/config.toml
```

To load Spindle's skills as Grok skills too, run
`spindle-mcp init-grok-skills`. It installs adapters for the entry skill and
the core specialists into `~/.grok/skills/`.

</details>

<details>
<summary>Codex</summary>

Codex reads MCP servers from `.codex/config.toml` and needs the book folder as
the server's `cwd`. Follow [Writing with Codex](codex.md).

</details>

<details>
<summary>Another MCP client</summary>

Start `spindle-mcp` as a stdio server with the book folder as its working
directory. If your client can't set a working directory, set both
`SPINDLE_DATA_DIR` to the book's `.spindle` folder and `SPINDLE_CONFIG` to its
`.spindle/config.toml`. The data directory alone does not select the config.

</details>

> [!TIP]
> The server starts in the `workflow-write` profile (48 tools). To start in
> another, set `SPINDLE_TOOL_PROFILE` in the server's environment, for example
> `claude mcp add --scope project spindle -e SPINDLE_TOOL_PROFILE=new-book -- spindle-mcp`.
> A running session can switch with `use_profile` if its upstream catalog
> covers the profile. See [Tool profiles](tool-profiles.md#profiles-across-processes).

## Step 4: Check the connection

Open a new session in the book folder and ask:

```text
List my Spindle projects.
```

The client calls `list_projects`. In a fresh workspace the result is empty:

```json
{"projects": []}
```

If the client reports no `spindle` tools at all, see
[Troubleshooting](#troubleshooting).

## Step 5: Plan a book

Ask for a new book:

```text
Use Spindle to start a new book. Walk me through the premise and the
planning gates before we draft anything.
```

The client loads the `spindle` entry skill, which routes to `new-book`. If
it needs to switch profiles, it calls `use_profile` with
`{"profile":"new-book"}`. If a secondary returns `profile_not_available`,
set `SPINDLE_TOOL_PROFILE=new-book` on that secondary before restarting its
server connection. The skill asks about the premise and starts a planning
session with `planning_begin`. For a new project, Spindle creates the project,
book 1, and chapter 1 when you approve the Contract level. Each planning level
is staged for review and waits for your decision through `planning_decide`.

If you already have a draft, ask the client to import it with the
`manuscript-importer` skill instead. Switch to the `workflow-import` profile
first.

## Step 6: Draft and commit a scene

Ask for a scene with a clear purpose and length:

```text
Draft chapter 1, scene 1. About 1,200 words, close third, past tense.
Mara brings her father's boat key to Tobin and calls in his promise.
```

The client calls `prepare_scene` for a context packet, writes the scene, and
saves it with `commit_scene`. For a long scene it can write the prose to a
file in the book folder and pass `prose_path`. The response reports what was
saved and which checks ran:

```json
{
  "scene_id": "scene:01M9B2P4EN15QDJFAT7FG8PQXD",
  "version_number": 1,
  "prose": {
    "path": "prose/ch01-s01.md",
    "source": "file",
    "byte_count": 448,
    ...
  },
  "coverage": {
    "checks_run": ["world_rules", "canonical_fact_consistency", "retcon_reachability", "style_contract"],
    "checks_skipped": ["temporal_coherence: no persisted clock for a new scene"],
    "findings_total": 0
  },
  "follow_ups": [
    {"kind": "chapter_summary", "message": "provide chapter_summary when this is the chapter's final scene"}
  ],
  "issues": [],
  "warnings": [],
  ...
}
```

Findings land in `issues` and `warnings`. A skipped check says why it was
skipped, so a clean result with skips is not a clean bill of health.

## Troubleshooting

<details>
<summary>macOS refuses to open spindle-mcp</summary>

Release binaries are not notarized, so macOS blocks a copy that a browser
downloaded. Clear the quarantine flag once:

```bash
xattr -d com.apple.quarantine ~/.local/bin/spindle-mcp
```

Downloads through `gh` or `curl` don't get the flag.

</details>

<details>
<summary>The client shows no Spindle tools</summary>

The client could not start the server. Check that `spindle-mcp --help` works in
the same shell, then look at the client's MCP status (`/mcp` in Claude Code
and Codex, `grok mcp doctor` in Grok). If the client doesn't inherit your
`PATH`, use the absolute path to `spindle-mcp` in its config.

</details>

<details>
<summary>My existing book looks empty</summary>

The server opened a different store. It walks up from its working directory
to the nearest `.spindle/` and falls back to a platform data directory when
there is none. Make sure the client starts it in the book folder, or that
`SPINDLE_DATA_DIR` and `SPINDLE_CONFIG` carry the same values you used before.
Don't run `spindle-mcp init` in a folder whose book lives in the platform
data directory: the new `.spindle/` would be an empty workspace.

</details>

<details>
<summary>A tool I need isn't listed</summary>

It belongs to another profile. Ask the client to call `use_profile`, for
example with `{"profile": "workflow-authoring"}`, or `{"profile": "full"}` for
every tool. For serial releases, request `workflow-authoring` or `full`. If a
secondary returns `profile_not_available`, set `SPINDLE_TOOL_PROFILE` on the
secondary before restarting the server connection. See [Tool profiles](tool-profiles.md).

</details>

<details>
<summary>A review or deep check comes back skipped</summary>

Model-assisted passes need a route in `.spindle/config.toml` whose agent is
cleared for the scene's rating. Without one, Spindle skips the pass and says
so. See [Agent configuration](spindle-agent-config.md).

</details>

## Next steps

- [Concepts](concepts.md): the model behind projects, facts, canon, branches,
  and routes.
- [Authoring supervisor](authoring-supervisor.md): draft a stretch of chapters
  with verification and checkpoints.
- [Agent configuration](spindle-agent-config.md): send drafting, review, or
  canon mining to your own models.
- [Writing with Codex](codex.md): use Codex as the writing host.
