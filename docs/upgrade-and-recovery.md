[Spindle](../README.md) › [Docs](README.md) › Upgrade and recovery

# Upgrade and recovery

Use this guide to open an existing workspace with Spindle 0.5.0.

## Download and verify 0.5.0

Download your platform's archive and its matching `.sha256` file from the
[v0.5.0 release](https://github.com/VerifiedOrganic/spindle/releases/tag/v0.5.0).
Put both files in a new folder outside the book workspace. Keep the original
installation available for rollback.

On macOS or Linux, run this block in the download folder. For Intel Macs or
Linux, set `archive` to the exact `.tar.gz` filename you downloaded.

```bash
(
  set -e
  archive=spindle-v0.5.0-aarch64-apple-darwin.tar.gz
  expected=$(awk 'NR == 1 {print $1}' "$archive.sha256")
  if command -v sha256sum >/dev/null 2>&1; then
    checksum=$(sha256sum "$archive")
  else
    checksum=$(shasum -a 256 "$archive")
  fi
  if [ "${checksum%% *}" != "$expected" ]; then
    echo "Checksum mismatch for $archive" >&2
    exit 1
  fi
  tar -xzf "$archive"
)
```

On Windows, run this block in PowerShell from the download folder.

```powershell
& {
    $archive = 'spindle-v0.5.0-x86_64-pc-windows-msvc.zip'
    $checksum = Get-Content -LiteralPath "$archive.sha256" -TotalCount 1 -ErrorAction Stop
    $expected = ($checksum -split '\s+')[0]
    $actual = (Get-FileHash -LiteralPath $archive -Algorithm SHA256 -ErrorAction Stop).Hash
    if ($actual -ne $expected) { throw "Checksum mismatch for $archive" }
    Expand-Archive -LiteralPath $archive -DestinationPath . -ErrorAction Stop
}
```

Keep the unpacked version in its own folder. Run its `spindle-mcp` or
`spindle-mcp.exe` with `--help` to check it starts. When you switch over,
verify that every launcher uses the exact executable path in that folder.

## Back up and rehearse

1. Before shutting down, record the project IDs from `list_projects`. Note
   the books, branches, scene versions, and import sessions you expect. Record
   each pending run ID with its book and branch.
   Check the server's working directory and the data and config paths in each
   client or server launcher. `--data-dir` or `SPINDLE_DATA_DIR` selects the data
   directory. `--config` or `SPINDLE_CONFIG` selects the config independently.
   Confirm the existing `spindle.db` or `spindle.sqlite` before proceeding.
   Follow [Project-local workspaces](project-local-workspaces.md) for the
   lookup rules and platform defaults.
2. Stop all writers, including MCP clients, HTTP servers, harness jobs, and any
   scripts or editors that change linked manuscript files. Pause automatic
   restarts. With everything stopped, make one cold backup of the book folder
   (including `.spindle/`) and any separate data or config directories. Keep
   the database with its SQLite sidecars (`-wal`, `-shm`, `-journal`) if present.
   Include matching artifacts, save points, exports, linked prose and import
   sources, and any separate harness state and artifacts. Save the original
   binaries and record their release and launcher settings. See how the
   [harness tracks a batch](spindle-harness-usage.md#how-a-batch-is-tracked).
3. Keep the backup untouched. [Check the workspace paths](#check-workspace-paths)
   before opening a disposable copy with the original release. Stop that writer,
   then check and open a fresh isolated copy with the verified 0.5.0 binary.
   Keep old processes stopped.
4. Reopen the upgraded copy and compare `list_projects`, the books and branches,
   representative scene text and undo versions, canon links, and any pending
   runs, checkpoints, and imports. Open the corresponding files. If you inspect
   SQLite on the stopped copy with `sqlite-vec` loaded, expect `ok` from
   `PRAGMA integrity_check` and no rows from `PRAGMA foreign_key_check`. Resolve
   any missing data or unreadable files before switching over. Point every
   launcher at the verified 0.5.0 executable and repeat the checks on the live
   workspace before resuming work.

## What to check after upgrading from 0.4.5

The new server applies migrations V0076 through V0083 at startup. Keep the
pre-upgrade copy and use the new server and harness together. To go back,
follow [Rollback](#rollback) with the original copy and binaries.

- Open a chapter you outlined by hand and compare its intent and ending
  with the original. Check `prepare_scene` coverage on a representative
  revision. Spindle can omit a cue if the source's rating or revision
  cannot be established. Check the original scene before supplying new
  guidance. Changing the rating alone does not clear the old text.
- Check saved summaries, beats and review history against the actual
  prose. Older measurements without a matching revision stay historical.
  To record a current intensity, read the scene and include a value from
  0 through 1 in `annotate_scene_beats`.
- Check the public reader promise for spoilers. Cached readings from the
  previous prompt format require a fresh read. Start at the earliest gap
  and continue in order. Rereading replaces cached results. Saved
  checkpoint reports and previous editorial decisions keep their history.
- Try a pre-upgrade save point on the disposable copy. Verify the restored
  text, branch and scene versions. For multiple character edits with
  equal timestamps, check the selected goals and status. New save points
  record the order within each branch. Older ones lack that information.
- If you rewind past the creation of a narrative promise, decisions made on
  descendant branches can return with the same promise. This history lives
  in the upgraded database. Keep it with the save points. Spindle cannot
  recover history already lost before the upgrade.
- A writer retry may require fresh context. Keep the existing draft until
  the replacement saves. See the [authoring recovery steps](authoring-supervisor.md#recover-a-blocked-run)
  and [guarded writer requests](spindle-agent-config.md#when-a-routed-writer-fetches-its-own-context).

## Check workspace paths

Set the launcher's working directory, data directory, and any config override
for the copy you are about to open. Check that symlinks and stored absolute
paths resolve to the matching copied files, including linked prose, import
sources, and normalized import text. If those paths need the original layout,
verify the copy in an isolated environment that reproduces it.

## Recover from an interruption

Stop writers, keep the interrupted set and startup logs, and leave the original
backup untouched. After correcting an external cause such as full storage,
[check the workspace paths](#check-workspace-paths) for a copy of the
interrupted set. Reopen it with the same release and repeat the data checks.
If startup refuses a migration gap or checksum mismatch, preserve the
error and leave migration history and SQL files intact. Use a verified backup
with its matching release or get help with the preserved copy. Recover canon
links that were already missing as a separate step. Compare with known-good
material and review any reconstruction before applying it.

Before retrying a model call whose delivery is uncertain, check Spindle's saved
status and the provider's request or usage history if available. Leave the retry
paused while delivery remains unknown. A local restore can't undo a provider
request or charge.

- Pass the original `project_id` and `run_id` to every authoring recovery call.
  Start with `authoring_status` and confirm the book and branch against your
  pre-upgrade notes or saved run information. Retry `authoring_execute_next`
  for interrupted checkpoint creation. If a checkpoint awaits review, use its
  recorded chapter range for both `authoring_record_checkpoint_audit` and
  `authoring_review_checkpoint`, and complete the required sample reviews
  before approval. For a missing draft package, verify the saved prose and
  package before calling `authoring_save_scene_draft` for the same scene.
  Follow [Recover a blocked run](authoring-supervisor.md#recover-a-blocked-run).
- For an import, read `import_status` with the original `project_id` and
  `session_id`. Retry a keyed `import_hydrate_bible` with the same
  `operation_key` and the same options, including any destination IDs. For an
  unkeyed request that may have created a project, inspect the destination
  before sending another request. Follow the [Manuscript Importer](../skills/manuscript-importer/SKILL.md).

## Rollback

1. Stop writers again and preserve the updated workspace and matching files in
   a separate cold backup. Keep this set for review of post-upgrade edits.
2. Restore the pre-upgrade backup as a whole to an isolated location.
   [Check the workspace paths](#check-workspace-paths) and verify the data with
   the original binary. If references require the original path layout, test
   in an isolated environment that reproduces it. For the live switch, move
   the stopped updated set aside before putting the restored set at the
   original paths.
3. Set every launcher to the exact path of its original binary and to the
   restored working directory, data directory, and config. Confirm that
   referenced files resolve to the restored copies and repeat the data checks
   before resuming. Compare newer prose, decisions, and other changes with
   the restored state. Review and manually reapply the work you want to keep.
   Keep both sets until that review is complete.
