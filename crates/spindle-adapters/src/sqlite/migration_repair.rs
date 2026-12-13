use anyhow::{Context, Result, bail, ensure};
use refinery::Migrate;
use rusqlite::{Connection, OptionalExtension, Transaction, TransactionBehavior};

use super::migrations;

const FACT_LINK_SOURCE_VERSION: u32 = 37;
const FACT_LINK_REBUILD_VERSION: u32 = 38;

const CREATE_FACT_LINK_STATUS: &str = "
    CREATE TABLE spindle_v38_fact_link_status (
        singleton INTEGER PRIMARY KEY CHECK (singleton = 1),
        source_version INTEGER NOT NULL CHECK (source_version = 0 OR source_version >= 37),
        pending_pairs INTEGER CHECK (
            pending_pairs IS NULL OR (source_version = 37 AND pending_pairs >= 0)
        )
    ) STRICT;";

/// Preserve supersession links across the immutable V38 canonical fact rebuild.
/// The caller owns the migration lock throughout.
pub(super) fn migrate_preserving_fact_links(conn: &mut Connection) -> Result<()> {
    // Refinery's ungrouped mode can commit SQL ahead of its history row. Use
    // one transaction per phase so a retry starts at a recorded schema.
    let grouped_runner = || migrations::runner().set_grouped(true);
    let version = if table_exists(conn, "refinery_schema_history")? {
        conn.query_row(
            "SELECT coalesce(max(version), 0) FROM refinery_schema_history",
            [],
            |row| row.get::<_, u32>(0),
        )?
    } else {
        0
    };
    let status = if table_exists(conn, "spindle_v38_fact_link_status")? {
        Some(conn.query_row(
            "SELECT source_version, pending_pairs FROM spindle_v38_fact_link_status WHERE singleton = 1",
            [],
            |row| Ok((row.get::<_, u32>(0)?, row.get::<_, Option<usize>>(1)?)),
        )?)
    } else {
        None
    };
    ensure!(
        table_exists(conn, "spindle_v38_fact_link_journal")?
            == status.is_some_and(|(_, pending)| pending.is_some()),
        "incomplete V38 canonical fact link journal"
    );

    let pending_pairs = match status {
        Some((source, Some(count))) => {
            ensure!(
                source == FACT_LINK_SOURCE_VERSION && version >= source,
                "V38 canonical fact link journal does not match migration history"
            );
            Some(count)
        }
        Some((source, None)) => {
            ensure!(
                version >= FACT_LINK_REBUILD_VERSION && source <= version,
                "V38 canonical fact link status does not match migration history"
            );
            None
        }
        None if (1..FACT_LINK_REBUILD_VERSION).contains(&version) => {
            grouped_runner()
                .set_target(refinery::Target::Version(FACT_LINK_SOURCE_VERSION))
                .run(conn)?;
            Some(stage_fact_links(conn)?)
        }
        None => None,
    };

    if let Some(count) = pending_pairs {
        #[cfg(test)]
        super::pool::tests::pause_after_staging_fact_links(conn);

        if version < FACT_LINK_REBUILD_VERSION {
            rebuild_with_fact_links(conn, count)?;
        } else {
            grouped_runner()
                .set_target(refinery::Target::Version(FACT_LINK_REBUILD_VERSION))
                .run(conn)?;
            let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
            reconcile_fact_links(&tx, count)?;
            tx.commit()?;
        }
    }

    grouped_runner().run(conn)?;

    // A receipt without pending pairs is retained after a verified migration
    // (source 0 or 37) or when an already-upgraded database was first seen
    // (source 38+). Previously upgraded databases without a receipt have no
    // authoritative link snapshot.
    if status.is_none() && pending_pairs.is_none() {
        let possible_exposure = version >= FACT_LINK_REBUILD_VERSION
            && conn.query_row("SELECT EXISTS (SELECT 1 FROM canonical_fact)", [], |row| {
                row.get::<_, bool>(0)
            })?;
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(CREATE_FACT_LINK_STATUS)?;
        tx.execute(
            "INSERT INTO spindle_v38_fact_link_status VALUES (1, ?1, NULL)",
            [version],
        )?;
        tx.commit()?;
        if possible_exposure {
            tracing::warn!(
                database = ?conn.path(),
                source_version = version,
                "Canonical fact supersession may be affected by a previous V38 upgrade without a repair journal"
            );
        }
    }
    Ok(())
}

fn table_exists(conn: &Connection, name: &str) -> rusqlite::Result<bool> {
    conn.query_row(
        "SELECT EXISTS (SELECT 1 FROM main.sqlite_schema WHERE type = 'table' AND name = ?1)",
        [name],
        |row| row.get(0),
    )
}

fn require_v37_fact_schema(conn: &Connection) -> Result<()> {
    // An old ungrouped runner may
    // have committed the V38 rebuild without committing its history row.
    let scene_required: bool = conn.query_row(
        "SELECT \"notnull\" FROM pragma_table_info('canonical_fact') WHERE name = 'scene_id'",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        scene_required,
        "V38 canonical fact rebuild lacks a matching migration history entry"
    );
    Ok(())
}

fn stage_fact_links(conn: &mut Connection) -> Result<usize> {
    require_v37_fact_schema(conn)?;

    // Persist the snapshot before any destructive change, including if power
    // is lost while the rebuild is in progress under the normal WAL settings.
    let synchronous: u32 = conn.pragma_query_value(None, "synchronous", |row| row.get(0))?;
    conn.pragma_update(None, "synchronous", "FULL")?;
    let result = (|| -> Result<usize> {
        let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
        tx.execute_batch(CREATE_FACT_LINK_STATUS)?;
        tx.execute_batch(
            "CREATE TABLE spindle_v38_fact_link_journal (
                old_id TEXT PRIMARY KEY NOT NULL,
                new_id TEXT NOT NULL
             ) STRICT;",
        )?;
        let count = capture_fact_links(&tx)?;
        tx.execute(
            "INSERT INTO spindle_v38_fact_link_status VALUES (1, ?1, ?2)",
            rusqlite::params![FACT_LINK_SOURCE_VERSION, count],
        )?;
        tx.commit()?;
        Ok(count)
    })();
    let restore_sync = conn.pragma_update(None, "synchronous", synchronous);
    let count = result?;
    restore_sync?;
    Ok(count)
}

fn capture_fact_links(tx: &Transaction<'_>) -> rusqlite::Result<usize> {
    tx.execute(
        "INSERT INTO spindle_v38_fact_link_journal (old_id, new_id)
         SELECT id, superseded_by FROM canonical_fact WHERE superseded_by IS NOT NULL",
        [],
    )
}

fn rebuild_with_fact_links(conn: &mut Connection, staged_count: usize) -> Result<()> {
    // Use Refinery's history validation and the exact embedded V38 migration.
    // The opener lock serializes migration runners. The SQLite transaction
    // below also excludes writers that opened before the journal was staged.
    let runner = migrations::runner();
    let rebuild = conn
        .get_unapplied_migrations(
            runner.get_migrations(),
            true,
            true,
            "refinery_schema_history",
        )?
        .into_iter()
        .next()
        .filter(|migration| migration.version() == FACT_LINK_REBUILD_VERSION)
        .context("V38 canonical fact rebuild is not the next validated migration")?;

    let tx = conn.transaction_with_behavior(TransactionBehavior::Immediate)?;
    require_v37_fact_schema(&tx)?;
    verify_journal_pair_count(&tx, staged_count)?;
    tx.execute("DELETE FROM spindle_v38_fact_link_journal", [])?;
    let count = capture_fact_links(&tx)?;

    // The durable first capture supports recovery. The capture above reflects
    // any writes made since then and shares a transaction with the rebuild,
    // its history entry, and link reconciliation.
    tx.execute_batch(rebuild.sql().context("embedded V38 migration has no SQL")?)?;
    tx.execute(
        "INSERT INTO refinery_schema_history (version, name, applied_on, checksum)
         VALUES (?1, ?2, ?3, ?4)",
        rusqlite::params![
            rebuild.version(),
            rebuild.name(),
            chrono::Utc::now().to_rfc3339(),
            rebuild.checksum().to_string(),
        ],
    )?;

    #[cfg(test)]
    super::pool::tests::pause_after_v38_rebuild(&tx);

    reconcile_fact_links(&tx, count)?;
    tx.commit()?;
    Ok(())
}

fn verify_journal_pair_count(conn: &Connection, expected_count: usize) -> Result<()> {
    let staged: usize = conn.query_row(
        "SELECT count(*) FROM spindle_v38_fact_link_journal",
        [],
        |row| row.get(0),
    )?;
    ensure!(
        staged == expected_count,
        "V38 canonical fact link journal pair count changed"
    );
    Ok(())
}

fn reconcile_fact_links(tx: &Transaction<'_>, expected_count: usize) -> Result<()> {
    verify_journal_pair_count(tx, expected_count)?;

    tx.execute(
        "UPDATE canonical_fact AS fact SET superseded_by = journal.new_id
         FROM spindle_v38_fact_link_journal AS journal
         WHERE fact.id = journal.old_id AND fact.superseded_by IS NULL",
        [],
    )?;
    let mismatch: Option<(String, String, Option<String>)> = tx
        .query_row(
            "SELECT journal.old_id, journal.new_id, fact.superseded_by
             FROM spindle_v38_fact_link_journal AS journal
             LEFT JOIN canonical_fact AS fact ON fact.id = journal.old_id
             LEFT JOIN canonical_fact AS successor ON successor.id = journal.new_id
             WHERE fact.superseded_by IS NOT journal.new_id OR successor.id IS NULL
             ORDER BY journal.old_id
             LIMIT 1",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )
        .optional()?;
    if let Some((old_id, new_id, actual)) = mismatch {
        if let Some(actual) = actual.filter(|actual| actual != &new_id) {
            bail!(
                "divergent successor for canonical fact {old_id} during V38 repair (recorded {new_id}, found {actual})"
            );
        }
        bail!("missing canonical fact link {old_id} -> {new_id} after V38 repair");
    }
    tx.execute_batch(
        "DROP TABLE spindle_v38_fact_link_journal;
         UPDATE spindle_v38_fact_link_status SET pending_pairs = NULL WHERE singleton = 1;",
    )?;
    Ok(())
}
