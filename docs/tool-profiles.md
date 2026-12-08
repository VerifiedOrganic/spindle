[Spindle](../README.md) › [Docs](README.md) › Tool profiles

# Tool profiles

Every tool a server exposes costs the client context before any work starts,
so Spindle exposes one profile at a time: a focused set of tools for one kind
of work. Pick the starting profile with `SPINDLE_TOOL_PROFILE`, and switch a
running session with the `use_profile` tool.

```sh
SPINDLE_TOOL_PROFILE=research spindle-mcp
spindle-mcp profiles
spindle-mcp profiles --json
```

`spindle-mcp profiles` lists each profile's enabled units and every tool they
require, without opening a project database. Unset, Spindle starts
`workflow-write`.

## Profiles

| Profile | Enabled work | Tools | Input bytes | Input tokens | Full bytes | Full tokens |
| --- | --- | ---: | ---: | ---: | ---: | ---: |
| `workflow-write` | Scene-writer core + craft/packet/research refs + setup (incl. voice anchors) | 48 | 67,455 | 16,864 | 147,267 | 36,817 |
| `workflow-authoring` | Scene-writer (all refs) + authoring-supervisor + setup | 80 | 100,957 | 25,240 | 222,945 | 55,737 |
| `workflow-import` | Manuscript importer and source sync | 21 | 15,052 | 3,763 | 33,983 | 8,496 |
| `revision` | Branch/revision/history workflow | 35 | 27,332 | 6,833 | 79,398 | 19,850 |
| `worldbuilding` | Worldbuilder + character creator | 52 | 55,981 | 13,996 | 105,911 | 26,478 |
| `planning` | Plot architect | 40 | 37,606 | 9,402 | 83,122 | 20,781 |
| `new-book` | New-book entry: planning sessions, human gates and handoff | 15 | 22,528 | 5,632 | 29,348 | 7,337 |
| `research` | Researcher | 16 | 8,118 | 2,030 | 21,075 | 5,269 |
| `style` | Editor core + style reference (incl. voice anchors) | 44 | 40,573 | 10,144 | 113,918 | 28,480 |
| `release` | Editor + bible librarian | 64 | 51,136 | 12,784 | 111,622 | 27,906 |
| `setup` | New-book setup reference | 10 | 4,696 | 1,174 | 10,080 | 2,520 |
| `full` | Every model-facing skill and reference unit | 179 | 183,750 | 45,938 | 395,885 | 98,972 |

Input bytes measure each tool's name, description, and input schema as
compact JSON; full bytes measure the whole tool entry, output schema
included. Token counts use the profile probe's proxy,
`ceil(bytes / 4)`, not a host tokenizer.

Every profile includes the `spindle` entry core, seven tools: `get_reference`,
`get_skill`, `get_writer_state`, `list_projects`, `list_skills`,
`set_active_project`, and `use_profile`. `workflow-write`,
`workflow-authoring`, `style`, and `full` also include `save_voice_anchor` and
`list_voice_anchors`. Import doesn't depend on style; `style` is a separate
profile.

### Startup names

An unknown name fails before Spindle touches the workspace or database, in
both stdio and HTTP modes, and the error lists the valid names:

```text
Error: unknown tool profile 'nonsense'; choose one of: full, new-book, planning, release, research, revision, setup, style, workflow-authoring, workflow-import, workflow-write, worldbuilding. Unset SPINDLE_TOOL_PROFILE uses the generated workflow-write profile
```

The older names `minimal`, `write`, `import`, `authoring`, and `legacy-all`
are not profiles and fail the same way. The manifest label `default` means
"unset" and is not a name you can select. See
[Tool migration](tool-migration-r.md).

## Switch profiles in a session

Start one server with any profile, then switch without reconnecting by calling
`use_profile`:

```json
{"profile": "full"}
```

`use_profile` checks the name against the generated catalog and returns
`{profile, tool_count, tools}` for the new profile. The server declares
`tools.listChanged` and sends `notifications/tools/list_changed` after a
switch, so clients that support it refresh `tools/list`. Calls outside the new
profile are refused. An unknown name returns an error result with
`structuredContent.error.code = "unknown_profile"`.

The switch lasts for that session only and lives in memory. Other sessions
keep their profiles, and a restart returns to the startup profile.

### When to use `full`

`full` composes every model-facing skill and reference unit: the union of all
other profiles plus the `continuity-editor` and `canon-steward` units that no
smaller profile enables. Use it when one session needs every workflow at once
without switching. It is also the largest: 179 tools, 183,750 input bytes
(about 45,938 proxy tokens), and 395,885 full bytes (about 98,972 proxy
tokens). Prefer the smallest profile that covers the work.

### Skills outside the active profile

Reading a skill never adds tools to a profile. `get_skill` and
`get_reference` check whether the active profile covers what they return, and
report structured coverage (`covered`, `required_profile`, `available_units`,
`missing_capabilities`) without changing the profile.

## Operator commands stay out

The operator commands (`configure_agents`, `init_grok_skills`, `test_agent`,
`rebuild_search_index`, `backfill_scene_source_offsets`, and
`operator_delete_scene`) are in no model-facing profile, including the unset
default, and stdio and HTTP model transports refuse them by name. Run them as
`spindle-mcp` subcommands instead; see [Tool migration](tool-migration-r.md).
The authoring harness reaches `test_agent` only with a server-issued internal
token that an external caller can't obtain. This filters discovery and
invocation; it is not operator authentication.

## Profiles across processes

Stdio, HTTP, and secondary proxies apply the same profile gate. A secondary
filters the primary's catalog and refuses out-of-profile calls before
forwarding them, and the primary may restrict further. A secondary's
`use_profile` can narrow within the primary's catalog, but a profile that
needs tools the primary doesn't expose returns `profile_not_available`;
reconnect to a broader primary to widen it.

## How profiles are built

`skills/profiles.toml` composes profiles from skill and named-reference units.
The build resolves transitive skill dependencies, includes each reference's
owning core, rejects unknown units, duplicate definitions or units, cycles, and
reserved profile names, and emits sorted, deduplicated static allowlists.
Registry and operator checks stay in the MCP alignment tests, which keeps the
packaging crate's boundaries intact. Generated skill and reference metadata
reports which profiles include each unit.

`tools/generated-profiles.json` is the checked compiler output, not a second
file to edit. Regenerate it and the embedded skill metadata with:

```sh
SPINDLE_UPDATE_SKILL_SNAPSHOT=1 cargo test -p spindle-mcp metadata_matches_snapshot
```

Review every profile's `tools/list` snapshot and measured caps in the same
pull request. The snapshot for a directly constructed unknown-profile router
is empty on purpose: such a router lists nothing and refuses every call, so a
startup typo never falls back to another profile.

Large context and analysis output schemas load on demand through versioned
[response contracts](tool-response-contracts.md); tool results are unchanged.
`tools/profile-budgets.json` records each profile's measured byte ceilings.
The canonical target caps there are not yet met, pending domain consolidation
and compatibility cleanup. `commit_scene` is the first canonical write in these
profiles that returns its receipts inline.

Tests cover real HTTP sessions, per-session profile isolation, and a secondary
over a primary, including refused writes that leave the database unchanged.
The isolated live probe checks every profile, the CLI metadata and help, and
unknown-name rejection before data access. The stalled-child test observes the
real child process and workspace from the parent, which avoids marker races.

## Semantic continuity evaluation

`check_consistency` accepts `semantic_mode: off | shadow | on` (default
`off`). `shadow` builds and judges candidates but emits no findings, and `on`
emits policy-approved semantic findings. `prepare_semantic_continuity` is the
read-only surface for host-run judging, and
`check_consistency.semantic_host_reports` accepts validated host reports.

To evaluate it, with `OLLAMA_API_KEY` set in the environment:

```sh
python3 evals/continuity_recall.py run \
  --semantic shadow --agent-config /path/to/agents.toml --binary target/debug/spindle-mcp
```

Use `run`, `held-out`, `held-out-2`, `held-out-3`, or `held-out-4` as the set
subcommand. The report compares deterministic-only and semantic-on recall, and
gives semantic warning precision, control warnings by check type, evidence
validity, repair, cache, and call rates, p95 prompt and output tokens and
latency, and token totals per scene and chapter. See
[Evaluations](../evals/README.md).
