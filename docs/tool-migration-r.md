# Release R and R+1 migration guide

Status: **R and R+1 are both shipped** (as of Spindle `0.4.0` / `0.4.1`). The
legacy profiles (`minimal`, `write`, `import`, `authoring`, `legacy-all`) and
style preview twins (`preview_*`) have been removed, `use_profile` and `full`
enable single-server switching, and unset `SPINDLE_TOOL_PROFILE` starts the
generated `workflow-write` profile. The design contract is in
[tool surface and skill alignment](tool-surface-design.md). Stored history and
record IDs remain readable.

## Model surface changes

### Operator commands are CLI-only

Operator commands are no longer tool calls. They are absent from `tools/list`
for every model profile, including unset, and a `tools/call` by name returns
the same concise unknown-tool error as any other unavailable name. There is no operator MCP endpoint in release R. The authoring harness may
reach `test_agent` only through a server-issued internal dispatch token; an
external stdio or HTTP caller cannot.

| Old MCP tool | CLI replacement | Notes |
| --- | --- | --- |
| `init_grok_skills` | `spindle-mcp init-grok-skills` | Existing command; writes `~/.grok/skills/` adapters without opening the project DB or accepting `--json`. |
| `configure_agents` | `spindle-mcp configure-agents` | Validates and reports the resolved config. Point `SPINDLE_CONFIG` or `.spindle/config.toml` at the file and restart the server to apply changes. |
| `test_agent` | `spindle-mcp test-agent --agent <id>` | Optional `--prompt`, `--route`, `--rating`, `--project-id`, `--book-id`, `--chapter-id`, `--scene-id`, `--run-id`. |
| `rebuild_search_index` | `spindle-mcp rebuild-search-index --project <id>` | Rebuilds FTS and embedding rows for one project. |
| `backfill_scene_source_offsets` | `spindle-mcp backfill-scene-source-offsets --project <id> --branch <id>` | Backfills scene source offsets for one branch. |
| `operator_delete_scene` | `spindle-mcp operator-delete-scene --project <id> (--scene-id <id> \| --book-number <n> --chapter-number <n> --scene-order <n>)` | The operator bypass remains a deliberate deletion path; ordinary model deletion keeps its dependency gates. |

Except `init-grok-skills`, the operator CLI commands accept `--json` for
structured output. `--data-dir` and `--config` override `SPINDLE_DATA_DIR` and
`SPINDLE_CONFIG`. Commands that open the project database acquire the workspace
primary lock; stop a running server before using them. `configure-agents` and
`init-grok-skills` do not open the database.

### Ordinary scene work

The ordinary loop is `prepare_scene` then `commit_scene`. `commit_scene` is the
single atomic write for prose, author-declared continuity, beats, an optional
chapter-completion summary, and the writer cursor, with `dry_run`, stale-token
and stale-version checks, idempotent retries, and optional authoring-run phase
integration. Pass exactly one of `full_text` or `prose_path` (the 2 MB UTF-8 size cap applies
to both). `prose_path` is a UTF-8 file relative to the folder containing `.spindle/`; absolute paths,
`..`, dotfiles, `.spindle/` internals, non-regular files, non-UTF-8 files and
files over 2 MB are rejected. An optional `expected_sha256` verifies the source
bytes, and the receipt records the source, relative path, byte count and hash.
For HTTP or secondary clients, the primary process resolves the path in its
workspace. `save_scene_draft`, `revise_scene`, `authoring_save_scene_draft`,
`commit_scene_changes`, and `annotate_scene_beats` keep their release-R
save-only and branch semantics. Branch and revision tools are not removed.

### Style profiles

`refresh_style_profile` and `apply_style_profile` accept `dry_run`. A dry run
reports the proposed candidate or prose diff without inserting a profile
version, consuming candidates, activating the profile, invalidating caches, or
writing an audit record. The release-R `preview_refresh_style_profile`,
`preview_apply_style_profile`, and `preview_style_revision_patch` aliases are
removed in R+1; use the canonical dry-run and `create_style_revision_patch`
routes. Only `apply_style_revision_patch` writes prose.

### Typed entity updates

`update_character`, `update_location`, `update_conflict`, and
`update_character_arc` are the canonical typed updates for those records. They
reject unknown fields, leave omitted fields unchanged, and keep the existing
validation/cache behavior. `update_entity` remains available as a compatibility
path for entity types that do not have a typed replacement yet; do not use it
for the four typed records when a typed tool covers the field.

### Batch creates

`create_terms`, `create_motifs`, `create_narrative_promises`, and
`set_character_voice_profiles` are the canonical batch operations. They accept
1-50 `items`, preflight every item, support `dry_run`, and commit all-or-nothing
in one branch transaction; errors identify the failing item index. Dry-run
preflight rejects existing exact-branch and within-batch normalized term/motif
collisions; child branches may shadow inherited names.
Post-commit derived work is best-effort and is reported in `warnings`; the
rows remain committed. The `batch_create_terms`, `batch_create_motifs`,
`batch_create_narrative_promises`, and `batch_set_character_voice_profiles`
names remain registered as compatibility aliases delegating to the canonical
batch tools (alongside `update_entity` for un-typed records and the three
unowned compatibility tools `archive_entity`, `delete_scene`, and
`set_narrator_voice` excluded from `full`).

### Unified history and undo scopes

`list_changes` is the discoverable history surface: it paginates scene saves,
branch checkpoints, style applications/patches, and marks each receipt
`reversible`, `checkpoint_only`, or `irreversible` with a reason.
`undo_change(project_id, operation_id, expected_head, dry_run)` resolves the
operation to its explicit revision scope. Automatic mutation is not enabled:
scene snapshots are `checkpoint_only` because they do not capture approved
continuity deltas, and style rollback is multi-step rather than atomic with its
audit. Use `restore_scene_version`, `restore_save_point`,
`rollback_style_profile_application`, or `rollback_style_revision_patch`
explicitly after reviewing the scope's effects.

### Profiles

Unset starts the generated `workflow-write` profile. The legacy `minimal`,
`write`, `import`, `authoring`, and `legacy-all` names are removed and fail
closed; select a generated workflow/specialist profile with
`SPINDLE_TOOL_PROFILE` and reconnect. Reading a skill never grants tools or
changes the active profile. `spindle-mcp profiles --json` prints the catalog,
units, and required tools without opening a project database.

## Remaining compatibility aliases (post-R+1)

The legacy `minimal`/`write`/`import`/`authoring`/`legacy-all` profiles and the
style preview twins (`preview_refresh_style_profile`,
`preview_apply_style_profile`, `preview_style_revision_patch`) are **removed**.
These families remain available on canonical model profiles:

- Save/revise/authoring-save/commit-changes/annotate-beats: save-only and
  branch semantics are preserved; `commit_scene` is the canonical atomic write.
- Batch create compatibility aliases (`batch_create_terms`, `batch_create_motifs`,
  `batch_create_narrative_promises`, `batch_set_character_voice_profiles`) and
  `update_entity` (for entity types without typed update tools).
- Branch, save-point, scene-version restore, alternative selection, and style
  rollback (`list_changes` and `undo_change` inspect scopes alongside them).
- Resource URIs and skill identifiers (shortened manifest-aligned skills and
  nested references are canonical).

## R+1 removal (shipped in 0.4.0)

This R+1 release:

- removes the deprecated style preview twins; `dry_run` and
  `create_style_revision_patch` are the canonical routes;
- switches the unset default profile to the generated `workflow-write` profile;
- removes `legacy-all` and the legacy `minimal`/`write`/`import`/`authoring`
  profiles; unknown or removed profile names fail closed;
- keeps stored history, record IDs, and scene/version data readable, with no
  history-destroying migration.

Unknown or removed names return a concise migration error and never route to a
different mutation.

## Migration checklist

1. Update MCP configuration to a generated profile (unset defaults to
   `workflow-write`; `use_profile` switches live; `full` exposes all 179
   model-facing tools).
2. Replace operator tool calls with the CLI commands above; stop the server
   before DB-mutating commands.
3. Replace ad-hoc save/revise/commit sequences with `prepare_scene` +
   `commit_scene` (with `prose_path` for long scenes) where the workflow is
   ordinary scene drafting; keep the legacy calls for save-only or targeted
   repair.
4. Replace removed style refresh/apply/patch preview calls with `dry_run: true`
   on `refresh_style_profile` / `apply_style_profile` and
   `create_style_revision_patch`.
5. Run `spindle-mcp profiles --json`, `python3 tools/profile_snapshot_probe.py`,
   and the workspace test suite in CI before upgrading clients.
