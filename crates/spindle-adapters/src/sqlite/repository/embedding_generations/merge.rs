//! Reconcile search inside the authoritative branch merge. No provider work
//! may run while holding the writer.

use super::super::branches::{self, require_merge_write};
use super::*;

/// Reconcile one affected canon key after the authoritative rehome. An index
/// row belongs to a branch's effective view, which may inherit a different
/// owner after a move. All relevant branches can reuse existing vectors.
pub(in crate::sqlite::repository) fn reconcile_merged_search_in_conn(
    conn: &rusqlite::Connection,
    project: &str,
    table: &str,
    moved: &str,
    now: i64,
) -> rusqlite::Result<()> {
    let sql = match table {
        "world_rule" => {
            "SELECT r.id, r.branch_id, r.rule_name, r.description
             FROM world_rule r JOIN world_rule m ON r.project_id = m.project_id
             AND r.rule_type = m.rule_type AND r.rule_name = m.rule_name
             WHERE m.project_id = ?1 AND m.id = ?2"
        }
        "narrative_promise" => {
            "SELECT p.id, p.branch_id, p.promise_type, p.description
             FROM narrative_promise p JOIN narrative_promise m ON p.project_id = m.project_id
             AND p.promise_type = m.promise_type AND p.description = m.description
             WHERE m.project_id = ?1 AND m.id = ?2"
        }
        _ => {
            return Err(super::branches::merge_write_error(
                "unsupported merge search table",
            ));
        }
    };
    let mut owners = BTreeMap::<String, Vec<(String, SearchDocument)>>::new();
    let mut stmt = conn.prepare_cached(sql)?;
    let rows = stmt.query_map(rusqlite::params![project, moved], |row| {
        let title: String = row.get(2)?;
        let excerpt: String = row.get(3)?;
        Ok((
            row.get::<_, String>(1)?,
            row.get::<_, String>(0)?,
            SearchDocument {
                entity_table: table.to_owned(),
                content: format!("{title}\n\n{excerpt}"),
                title,
                excerpt,
            },
        ))
    })?;
    for row in rows {
        let (branch, id, document) = row?;
        owners.entry(branch).or_default().push((id, document));
    }

    let mut stmt = conn.prepare_cached("SELECT id FROM bible_branch WHERE project_id = ?1")?;
    let branches = stmt
        .query_map([project], |row| row.get::<_, String>(0))?
        .collect::<rusqlite::Result<Vec<_>>>()?;
    let mut visible = BTreeMap::<String, BTreeSet<String>>::new();
    for branch in branches {
        let lineage = resolve_branch_lineage_in_conn(conn, Some(project), &branch)?;
        if let Some(records) = lineage.iter().find_map(|parent| owners.get(parent)) {
            for (id, _) in records {
                visible
                    .entry(id.clone())
                    .or_default()
                    .insert(branch.clone());
            }
        }
    }

    let mut index_changed = false;
    for (owner, records) in owners {
        for (id, doc) in records {
            let branches = visible.remove(&id).unwrap_or_default();
            index_changed |= reconcile_entity_projections(
                conn,
                project,
                table,
                &id,
                Some((&owner, &doc)),
                &branches,
            )?;
        }
    }
    if index_changed {
        bump_embedding_write_epoch(conn, project, now)?;
    }
    Ok(())
}

/// A replacement drops one world rule. Unrelated publications with the same
/// key on this or another branch still own their slots.
pub(in crate::sqlite::repository) fn remove_search_owner_in_conn(
    conn: &rusqlite::Connection,
    project: &str,
    entity_id: &str,
    now: i64,
) -> rusqlite::Result<()> {
    if reconcile_entity_projections(
        conn,
        project,
        "world_rule",
        entity_id,
        None,
        &BTreeSet::new(),
    )? {
        bump_embedding_write_epoch(conn, project, now)?;
    }
    Ok(())
}

fn reconcile_entity_projections(
    conn: &rusqlite::Connection,
    project: &str,
    table: &str,
    entity: &str,
    desired: Option<(&str, &SearchDocument)>,
    visible: &BTreeSet<String>,
) -> rusqlite::Result<bool> {
    let rows = IndexedDocument::for_entity(conn, project, table, entity)?;
    // Derive and reserve only the slots for this table. Other publishers
    // may have pending work under the same opaque entity ID.
    let mut stmt = conn.prepare_cached(
        "SELECT branch_id, entity_table, title, excerpt, content, source_kind, source_branch_id
         FROM planning_embedding_refresh WHERE project_id = ?1 AND entity_id = ?2 AND entity_table = ?3",
    )?;
    let mut pending = BTreeSet::new();
    let mut reserved = BTreeSet::new();
    for row in stmt.query_map([project, entity, table], |row| {
        let kind: String = row.get(1)?;
        let document = read_search_document(row, &kind, 2)?;
        let source = SearchDocumentSource::read(row, 5)?;
        Ok((
            row.get::<_, String>(0)?,
            independent_publication(&source, &document),
        ))
    })? {
        let (branch, independent) = row?;
        if independent {
            reserved.insert(branch);
        } else {
            pending.insert(branch);
        }
    }
    if rows.is_empty() && pending.is_empty() && reserved.is_empty() {
        return Ok(false);
    }
    let active = active_generation_in_conn(conn, project)?;
    let mut seeds = BTreeMap::new();
    let mut occupied = BTreeSet::new();
    let mut changed = false;
    let mut obsolete = Vec::new();
    for row in &rows {
        let Some(branch) = row.branch_id.as_ref() else {
            continue;
        };
        if row.is_independent() {
            occupied.insert((branch, &row.generation));
            if row.generation == active {
                reserved.insert(branch.clone());
            }
            continue;
        }
        let Some((owner, _)) = desired.filter(|(_, doc)| *doc == &row.document) else {
            row.retire(conn)?;
            changed = true;
            continue;
        };
        // A source losing visibility may still supply the only reusable vector.
        seeds.entry(&row.generation).or_insert(row);
        if !visible.contains(branch) {
            obsolete.push(row);
            continue;
        }
        occupied.insert((branch, &row.generation));
        if let SearchDocumentSource::Authored(previous) = &row.source
            && previous != owner
        {
            let count = conn.execute(
                "UPDATE search_embedding SET source_branch_id = ?1 WHERE id = ?2",
                [owner, &row.id],
            )?;
            require_merge_write(count == 1, "search source")?;
            changed = true;
        }
    }
    let refresh = !pending.is_empty() || !seeds.contains_key(&active);
    for branch in pending {
        if !visible.contains(&branch) || reserved.contains(&branch) {
            let deleted = conn.execute(
                "DELETE FROM planning_embedding_refresh WHERE project_id = ?1 AND branch_id = ?2 AND entity_id = ?3 AND entity_table = ?4",
                rusqlite::params![project, branch, entity, table],
            )?;
            require_merge_write(deleted == 1, "obsolete search refresh")?;
        }
    }
    if let Some((owner, doc)) = desired {
        for branch in visible {
            for (generation, seed) in &seeds {
                if !occupied.contains(&(branch, *generation)) {
                    copy_merge_projection(conn, branch, owner, seed)?;
                    changed = true;
                }
            }
            if refresh && !reserved.contains(branch) {
                let queued = conn.execute(
                    "INSERT INTO planning_embedding_refresh
                     (project_id, branch_id, entity_id, entity_table, title, excerpt, content,
                      source_kind, source_branch_id)
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, 'authored', ?8)
                     ON CONFLICT(project_id, branch_id, entity_id, entity_table) DO UPDATE SET
                       entity_table = excluded.entity_table, title = excluded.title,
                       excerpt = excluded.excerpt, content = excluded.content,
                       source_kind = excluded.source_kind, source_branch_id = excluded.source_branch_id",
                    rusqlite::params![project, branch, entity, table, doc.title, doc.excerpt, doc.content, owner],
                )?;
                require_merge_write(queued == 1, "search refresh")?;
            }
        }
    }
    for row in obsolete {
        row.retire(conn)?;
        changed = true;
    }
    Ok(changed)
}

fn copy_merge_projection(
    conn: &rusqlite::Connection,
    branch: &str,
    owner: &str,
    seed: &IndexedDocument,
) -> rusqlite::Result<()> {
    let table = seed
        .vector_table
        .as_deref()
        .filter(|table| safe_identifier(table))
        .ok_or_else(|| branches::merge_write_error("invalid merge embedding generation"))?;
    let id = mint_id("search_embedding");
    let copied = conn.execute(
        "INSERT INTO search_embedding (
             id, project_id, branch_id, entity_table, entity_id, title, excerpt, content,
             generation_id, embedding_version, dimension, embedding, updated_at, source_kind, source_branch_id
         )
         SELECT ?1, project_id, ?2, entity_table, entity_id, title, excerpt, content,
             generation_id, embedding_version, dimension, embedding, updated_at, 'authored', ?4
         FROM search_embedding WHERE id = ?3",
        rusqlite::params![&id, branch, &seed.id, owner],
    )?;
    if copied != 1 {
        return Err(branches::merge_write_error(
            "merge did not copy the embedding projection",
        ));
    }
    let mirrored = conn.execute(
        &format!("INSERT INTO {table}(se_id, embedding) SELECT id, embedding FROM search_embedding WHERE id = ?1"),
        [&id],
    )?;
    branches::require_merge_write(mirrored == 1, "search embedding mirror")
}
