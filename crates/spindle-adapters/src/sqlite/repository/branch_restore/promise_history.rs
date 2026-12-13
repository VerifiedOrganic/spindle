//! Checkpoints rewind the owning branch. Other branches' decisions may
//! share the same physical promise row, even across a rewind that removes it.
use super::*;

fn promise_scope(row: &SnapshotRow) -> Result<(&str, &str, &str)> {
    let text = |key| {
        row.get(key)
            .and_then(Value::as_str)
            .context("missing narrative promise identity")
    };
    Ok((text("project_id")?, text("branch_id")?, text("id")?))
}

fn split_promise_history(
    conn: &Connection,
    project_id: &str,
    branch_id: &str,
    cell: &Value,
) -> Result<(Vec<Value>, Vec<Value>)> {
    let entries: Vec<Value> = match cell {
        Value::String(json) => serde_json::from_str(json)?,
        _ => serde_json::from_value(cell.clone())?,
    };
    let mut owned = Vec::new();
    let mut independent = Vec::new();
    for entry in entries {
        let belongs_to_branch = if let Some(source_branch) = entry["source_branch_id"].as_str() {
            source_branch == branch_id
        } else if let Some(source_scene) = entry["source_scene_id"].as_str() {
            let source_branch: Option<String> = conn
                .query_row(
                    "SELECT branch_id FROM scene WHERE project_id = ?1 AND id = ?2",
                    [project_id, source_scene],
                    |row| row.get(0),
                )
                .optional()?;
            source_branch
                .as_deref()
                .is_none_or(|source| source == branch_id)
        } else {
            true
        };
        if belongs_to_branch {
            owned.push(entry);
        } else {
            independent.push(entry);
        }
    }
    Ok((owned, independent))
}

/// Save only the decisions the parent cannot recreate from its own earlier
/// checkpoint. Leave owner-only promises and their normal restores alone.
fn detach_descendant_history(tx: &Transaction<'_>, row: &SnapshotRow) -> Result<()> {
    let (project, owner, promise) = promise_scope(row)?;
    let Some(history) = row.get("status_history") else {
        return Ok(());
    };
    let (_, independent) = split_promise_history(tx, project, owner, history)?;
    if !independent.is_empty() {
        let history = serde_json::to_string(&independent)?;
        let count = tx.execute(
            "INSERT INTO detached_promise_history(project_id, owner_branch_id, promise_id, entries)
             VALUES (?1, ?2, ?3, ?4)",
            params![project, owner, promise, history],
        )?;
        anyhow::ensure!(
            count == 1 && detached_history(tx, row)?.as_ref() == Some(&history),
            "could not preserve branch decisions on {promise}"
        );
    }
    Ok(())
}

fn detached_history(conn: &Connection, row: &SnapshotRow) -> Result<Option<String>> {
    let (project, owner, promise) = promise_scope(row)?;
    Ok(conn
        .query_row(
            "SELECT entries FROM detached_promise_history
         WHERE project_id = ?1 AND owner_branch_id = ?2 AND promise_id = ?3",
            [project, owner, promise],
            |row| row.get(0),
        )
        .optional()?)
}

pub(super) fn reserve_journal_orders(tx: &Transaction<'_>, promises: &TablePlan) -> Result<()> {
    let mut changed = Vec::new();
    for (key, row) in &promises.live {
        let replacing_history = promises
            .retained
            .get(key)
            .and_then(|saved| saved.get("status_history"))
            .is_some_and(|new| Some(new) != row.get("status_history"));
        if replacing_history || promises.deleted.contains(key) {
            changed.push(promise_scope(row)?);
        }
    }
    if let Some(&(project, owner, _)) = changed.first() {
        let ids: Vec<_> = changed.into_iter().map(|(_, _, id)| id).collect();
        super::super::canon_backfill::reserve_promise_journal_orders(tx, project, owner, &ids)?;
    }
    Ok(())
}

pub(super) fn move_detached_entries(tx: &Transaction<'_>, promises: &TablePlan) -> Result<()> {
    for key in &promises.deleted {
        detach_descendant_history(tx, &promises.live[key])?;
    }
    for row in promises.inserted.values() {
        let (project, owner, promise) = promise_scope(row)?;
        tx.execute(
            "DELETE FROM detached_promise_history
             WHERE project_id = ?1 AND owner_branch_id = ?2 AND promise_id = ?3",
            [project, owner, promise],
        )?;
        anyhow::ensure!(
            detached_history(tx, row)?.is_none(),
            "could not reattach branch decisions on {promise}"
        );
    }
    Ok(())
}

pub(super) fn reattach(conn: &Connection, saved: &mut SnapshotRow) -> Result<()> {
    let (project, owner, _) = promise_scope(saved)?;
    if let Some(history) = detached_history(conn, saved)? {
        let (project, owner) = (project.to_owned(), owner.to_owned());
        // Legacy save points predate the history column.
        saved
            .entry("status_history")
            .or_insert_with(|| Value::String("[]".into()));
        merge_independent_history(
            conn,
            &project,
            &owner,
            serde_json::from_str(&history)?,
            saved,
        )?;
    }
    Ok(())
}

pub(super) fn restore_retained(
    conn: &Connection,
    project_id: &str,
    branch_id: &str,
    live_row: &SnapshotRow,
    saved_row: &mut SnapshotRow,
) -> Result<()> {
    let Some(live_cell) = live_row.get("status_history") else {
        return Ok(());
    };
    if saved_row.get("status_history") == Some(live_cell) {
        return Ok(());
    }
    let (_, independent) = split_promise_history(conn, project_id, branch_id, live_cell)?;
    merge_independent_history(conn, project_id, branch_id, independent, saved_row)
}

fn merge_independent_history(
    conn: &Connection,
    project_id: &str,
    branch_id: &str,
    live_independent: Vec<Value>,
    saved_row: &mut SnapshotRow,
) -> Result<()> {
    let Some(saved_cell) = saved_row.get_mut("status_history") else {
        return Ok(());
    };
    let (saved_owned, saved_independent) =
        split_promise_history(conn, project_id, branch_id, saved_cell)?;
    if saved_independent == live_independent {
        return Ok(());
    }

    // A branch owns the promise, but descendants can write into its
    // journal. Preserve the existing order of live decisions on those branches.
    let mut independent = live_independent.into_iter().peekable();
    let mut history = Vec::new();
    for entry in saved_owned {
        while independent
            .peek()
            .is_some_and(|live| live["recorded_at"].as_str() < entry["recorded_at"].as_str())
        {
            history.extend(independent.next());
        }
        history.push(entry);
    }
    history.extend(independent);
    *saved_cell = Value::String(serde_json::to_string(&history)?);
    Ok(())
}
