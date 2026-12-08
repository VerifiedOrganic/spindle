[Spindle](../README.md) › [Docs](README.md) › Tool migration

# Tool migration

Two releases reshaped Spindle's tool surface. Release R (Spindle 0.3.0) moved
the operator tools to the command line and added the canonical scene, batch,
typed-update, and history tools. Release R+1 (Spindle 0.4.0) removed the
legacy profiles and the style preview twins and made the generated
`workflow-write` profile the default. Use this page if a client, script, or
skill still calls an old name. Stored history and record IDs from earlier
versions stay readable.

The design contract is in
[Tool surface and skill alignment](tool-surface-design.md).

## Quick reference

| If you used | Use now |
|---|---|
| Profiles `minimal`, `write`, `import`, `authoring`, `legacy-all` | A generated profile, see [Tool profiles](tool-profiles.md). Unset starts `workflow-write`, and `full` exposes all 179 model-facing tools |
| Operator tools such as `configure_agents` or `test_agent` | The `spindle-mcp` subcommands in [Operator commands](#operator-commands-are-cli-only) |
| `save_scene_draft` then `commit_scene_changes` for ordinary drafting | `prepare_scene` then `commit_scene` |
| `preview_refresh_style_profile`, `preview_apply_style_profile` | `refresh_style_profile` or `apply_style_profile` with `dry_run: true` |
| `preview_style_revision_patch` | `create_style_revision_patch` |
| `update_entity` for characters, locations, conflicts, or character arcs | `update_character`, `update_location`, `update_conflict`, `update_character_arc` |
| `batch_create_terms`, `batch_create_motifs`, `batch_create_narrative_promises`, `batch_set_character_voice_profiles` | `create_terms`, `create_motifs`, `create_narrative_promises`, `set_character_voice_profiles` |

Unknown or removed names return a short migration error and never route to a
different write.

## Operator commands are CLI-only

Operator commands are no longer tool calls. No model profile lists them,
including the unset default, and calling one by name returns the same short
unknown-tool error as any other unavailable name. There is no operator MCP
endpoint. The authoring harness reaches `test_agent` only through a
server-issued internal dispatch token, which no external stdio or HTTP caller
has.

| Old MCP tool | CLI replacement | Notes |
| --- | --- | --- |
| `init_grok_skills` | `spindle-mcp init-grok-skills` | Writes `~/.grok/skills/` adapters without opening the project DB or accepting `--json`. |
| `configure_agents` | `spindle-mcp configure-agents` | Validates and reports the resolved config. Point `SPINDLE_CONFIG` or `.spindle/config.toml` at the file and restart the server to apply changes. |
| `test_agent` | `spindle-mcp test-agent --agent <id>` | Optional `--prompt`, `--route`, `--rating`, `--project-id`, `--book-id`, `--chapter-id`, `--scene-id`, `--run-id`. |
| `rebuild_search_index` | `spindle-mcp rebuild-search-index --project <id>` | Rebuilds FTS and embedding rows for one project. |
| `backfill_scene_source_offsets` | `spindle-mcp backfill-scene-source-offsets --project <id> --branch <id>` | Backfills scene source offsets for one branch. |
| `operator_delete_scene` | `spindle-mcp operator-delete-scene --project <id> (--scene-id <id> \| --book-number <n> --chapter-number <n> --scene-order <n>)` | The operator bypass remains a deliberate deletion path; ordinary model deletion keeps its dependency gates. |

Every operator command except `init-grok-skills` accepts `--json` for
structured output. `--data-dir` and `--config` override `SPINDLE_DATA_DIR` and
`SPINDLE_CONFIG`. Commands that open the project database take the workspace
primary lock, so stop a running server first. `configure-agents` and
`init-grok-skills` don't open the database.

## Scene writing

The ordinary loop is `prepare_scene`, then `commit_scene`. `commit_scene` is
one atomic write for the prose, the author-declared continuity, beats, an
optional chapter-completion summary, and the writer cursor. It supports
`dry_run`, stale-token and stale-version checks, idempotent retries, and
optional authoring-run phase integration.

Pass exactly one of `full_text` or `prose_path`; the 2 MB UTF-8 cap applies to
both. `prose_path` is a UTF-8 file relative to the folder that contains
`.spindle/`. Absolute paths, `..`, dotfiles, `.spindle/` internals,
non-regular files, non-UTF-8 files, and files over 2 MB are rejected. An
optional `expected_sha256` verifies the source bytes, and the receipt records
the source, relative path, byte count, and hash. For HTTP and secondary
clients, the primary process resolves the path in its own workspace.

`save_scene_draft`, `revise_scene`, `authoring_save_scene_draft`,
`commit_scene_changes`, and `annotate_scene_beats` keep their save-only and
branch semantics, so keep using them for save-only work or targeted repair.
Branch and revision tools are unchanged.

## Style profiles

`refresh_style_profile` and `apply_style_profile` accept `dry_run`. A dry run
reports the proposed candidate or prose diff without inserting a profile
version, consuming candidates, activating the profile, invalidating caches, or
writing an audit record. The `preview_refresh_style_profile`,
`preview_apply_style_profile`, and `preview_style_revision_patch` aliases are
gone; use the dry-run options and `create_style_revision_patch`. Only
`apply_style_revision_patch` writes prose.

## Typed entity updates

`update_character`, `update_location`, `update_conflict`, and
`update_character_arc` are the typed updates for those records. They reject
unknown fields, leave omitted fields unchanged, and keep the existing
validation and cache behavior. `update_entity` stays available for entity
types without a typed tool. Don't use it for those four records when a typed
tool covers the field.

## Batch creates

`create_terms`, `create_motifs`, `create_narrative_promises`, and
`set_character_voice_profiles` take 1 to 50 `items`, check every item first,
support `dry_run`, and commit all or nothing in one branch transaction. Errors
name the failing item's index. A dry run rejects collisions with existing
terms or motifs on the exact branch, and normalized collisions within the
batch; child branches may shadow inherited names. Derived work after the
commit is best effort and reported in `warnings`, and the rows stay committed.

## History and undo

`list_changes` is the history view. It pages through scene saves, branch
checkpoints, and style applications and patches, and marks each receipt
`reversible`, `checkpoint_only`, or `irreversible` with a reason.

`undo_change(project_id, operation_id, expected_head, dry_run)` resolves an
operation to its explicit revision scope but doesn't change anything
automatically. Scene snapshots are `checkpoint_only` because they don't capture
approved continuity deltas, and a style rollback takes several steps rather
than one atomic step with its audit. After reviewing the scope, use
`restore_scene_version`, `restore_save_point`,
`rollback_style_profile_application`, or `rollback_style_revision_patch`.

## Profiles

Unset starts the generated `workflow-write` profile. `minimal`, `write`,
`import`, `authoring`, and `legacy-all` fail closed; set a generated profile
with `SPINDLE_TOOL_PROFILE` and reconnect, or switch live with `use_profile`.
Reading a skill never grants tools or changes the active profile.
`spindle-mcp profiles --json` prints the catalog, units, and required tools
without opening a project database.

## What remains for compatibility

These stay available on the canonical model profiles:

- Save, revise, authoring save, commit changes, and annotate beats, with
  save-only and branch semantics. `commit_scene` is the canonical atomic write.
- The batch aliases `batch_create_terms`, `batch_create_motifs`,
  `batch_create_narrative_promises`, and `batch_set_character_voice_profiles`,
  which delegate to the canonical batch tools, and `update_entity` for entity
  types without typed tools.
- Three unowned compatibility tools excluded from `full`: `archive_entity`,
  `delete_scene`, and `set_narrator_voice`.
- Branches, save points, scene-version restore, alternative selection, and
  style rollback, with `list_changes` and `undo_change` to inspect scopes.
- Resource URIs and skill identifiers. The shortened, manifest-aligned skill
  names and nested references are canonical.

## What R+1 removed

Release R+1, in Spindle 0.4.0:

- removed the style preview twins, leaving `dry_run` and
  `create_style_revision_patch` as the routes;
- made the generated `workflow-write` profile the unset default;
- removed `legacy-all` and the `minimal`, `write`, `import`, and `authoring`
  profiles, so unknown or removed profile names fail closed;
- kept stored history, record IDs, and scene and version data readable, with no
  migration that destroys history.

## Migration checklist

1. Point MCP configuration at a generated profile. Unset means
   `workflow-write`, `use_profile` switches live, and `full` exposes all 179
   model-facing tools.
2. Replace operator tool calls with the CLI commands above, and stop the server
   before commands that write to the database.
3. For ordinary scene drafting, replace hand-built save, revise, and commit
   sequences with `prepare_scene` and `commit_scene`, using `prose_path` for
   long scenes. Keep the older calls for save-only work or targeted repair.
4. Replace style preview calls with `dry_run: true` on `refresh_style_profile`
   or `apply_style_profile`, and with `create_style_revision_patch`.
5. Run `spindle-mcp profiles --json`, `python3 tools/profile_snapshot_probe.py`,
   and the workspace test suite in CI before upgrading clients.
