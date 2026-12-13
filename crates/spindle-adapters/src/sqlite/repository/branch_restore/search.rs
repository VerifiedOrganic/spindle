//! Rewind stores only authoritative rows. Invalidate obsolete vector documents
//! in the same transaction, then refresh missing documents outside SQLite.
use super::*;

use super::super::embedding_generations::{IndexedDocument, active_generation_in_conn};
use super::super::records::SearchDocumentSource;
use super::super::search::{
    SearchSourceScope, authored_search_document, read_search_document, search_source_columns,
};

#[derive(Debug)]
pub(crate) struct RewindSearchDocument {
    pub(crate) id: String,
    pub(crate) document: SearchDocument,
}

impl RestorePlan {
    pub(super) fn invalidate_search_index(
        &self,
        tx: &Transaction<'_>,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<RewindSearchDocument>> {
        let mut index = RewindIndex::open(tx, project_id, branch_id)?;
        let mut refresh = Vec::new();
        for table in &self.tables {
            let name = table.table.name;
            // The selected branch may still have an older indexed type that
            // is outside today's authored search source inventory.
            for key in &table.deleted {
                let row = &table.live[key];
                if let Some(id) = row.get("id").and_then(Value::as_str) {
                    index.reconcile(name, id, search_source_columns(name).is_some(), None)?;
                }
            }
            if search_source_columns(name).is_none() {
                continue;
            }
            for (key, row) in table.retained.iter().chain(&table.inserted) {
                let Some(id) = row.get("id").and_then(Value::as_str) else {
                    continue;
                };
                let (_, document) = authored_search_document(
                    tx,
                    project_id,
                    branch_id,
                    name,
                    id,
                    SearchSourceScope::ExactBranch,
                )?
                .context("restored search source no longer belongs to the branch")?;
                let previous = table
                    .live
                    .get(key)
                    .and_then(|row| previously_authored_document(name, row));
                if !index.reconcile(
                    name,
                    id,
                    previous.as_ref() != Some(&document),
                    Some(&document),
                )? {
                    refresh.push(RewindSearchDocument {
                        id: id.to_owned(),
                        document,
                    });
                }
            }
        }
        if index.changed || !refresh.is_empty() {
            super::super::embedding_generations::bump_embedding_write_epoch(
                tx,
                project_id,
                timestamp_to_micros(chrono::Utc::now()),
            )?;
        }
        Ok(refresh)
    }
}

fn previously_authored_document(table: &str, row: &SnapshotRow) -> Option<SearchDocument> {
    let (title, excerpt) = search_source_columns(table)?;
    let title = row.get(title)?.as_str()?;
    let excerpt = row.get(excerpt)?.as_str()?;
    let aliases = if table == "character" {
        serde_json::from_str::<Vec<String>>(row.get("aliases")?.as_str()?).ok()?
    } else {
        Vec::new()
    };
    Some(SearchDocument::from_entity(table, title, excerpt, &aliases))
}

struct RewindIndex<'a> {
    conn: &'a Connection,
    project_id: &'a str,
    branch_id: &'a str,
    active_generation: String,
    inherits_source: BTreeMap<String, bool>,
    changed: bool,
}

impl<'a> RewindIndex<'a> {
    fn open(conn: &'a Connection, project_id: &'a str, branch_id: &'a str) -> Result<Self> {
        let active_generation = active_generation_in_conn(conn, project_id)?;
        Ok(Self {
            conn,
            project_id,
            branch_id,
            active_generation,
            inherits_source: BTreeMap::new(),
            changed: false,
        })
    }

    fn is_obsolete(
        &self,
        published_branch: Option<&str>,
        document: &SearchDocument,
        source: &SearchDocumentSource,
        desired: Option<&SearchDocument>,
    ) -> bool {
        if desired == Some(document) {
            return false;
        }
        match source {
            SearchDocumentSource::Authored(owner) => owner == self.branch_id,
            SearchDocumentSource::Independent => false,
            SearchDocumentSource::Legacy => published_branch == Some(self.branch_id),
        }
    }

    fn inherits_source(&mut self, branch: &str) -> Result<bool> {
        if let Some(inherits) = self.inherits_source.get(branch) {
            return Ok(*inherits);
        }
        let same_project: bool = self.conn.query_row(
            "SELECT EXISTS(SELECT 1 FROM bible_branch WHERE id = ?1 AND project_id = ?2)",
            params![branch, self.project_id],
            |row| row.get(0),
        )?;
        let inherits = same_project
            && resolve_branch_lineage_in_conn(self.conn, Some(self.project_id), branch)?
                .iter()
                .any(|ancestor| ancestor == self.branch_id);
        self.inherits_source.insert(branch.to_owned(), inherits);
        Ok(inherits)
    }

    fn reconcile(
        &mut self,
        entity_table: &str,
        entity_id: &str,
        authored_source_changed: bool,
        desired: Option<&SearchDocument>,
    ) -> Result<bool> {
        let queued = {
            let mut query = self.conn.prepare_cached(
                "SELECT branch_id, title, excerpt, content, source_kind, source_branch_id
                 FROM planning_embedding_refresh
                 WHERE project_id = ?1 AND entity_table = ?2 AND entity_id = ?3",
            )?;
            query
                .query_map(params![self.project_id, entity_table, entity_id], |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        read_search_document(row, entity_table, 1)?,
                        SearchDocumentSource::read(row, 4)?,
                    ))
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?
        };
        // Prevent a previously queued publication from reinstating an old
        // inherited document with the same identity after the rewind.
        for (branch, document, source) in queued {
            if self.is_obsolete(Some(&branch), &document, &source, desired) {
                self.conn.execute(
                    "DELETE FROM planning_embedding_refresh
                     WHERE project_id = ?1 AND branch_id = ?2 AND entity_id = ?3 AND entity_table = ?4",
                    params![self.project_id, branch, entity_id, entity_table],
                )?;
            }
        }
        let indexed =
            IndexedDocument::for_entity(self.conn, self.project_id, entity_table, entity_id)?;
        let mut present = false;
        for entry in indexed {
            let selected = entry.branch_id.as_deref() == Some(self.branch_id);
            let legacy = entry.source == SearchDocumentSource::Legacy;
            if entry.is_independent() {
                // The independent document owns its serving slot during rewind.
                present |= selected && entry.generation == self.active_generation;
                continue;
            }
            let orphan_in_scope = selected && entry.vector_table.is_none();
            // A renderer-compatible legacy record still has ambiguous origin.
            // Retire a superseded inheritance candidate while keeping its raw bytes.
            let obsolete_inherited_legacy = legacy
                && !selected
                && authored_source_changed
                && desired != Some(&entry.document)
                && match entry.branch_id.as_deref() {
                    Some(branch) => self.inherits_source(branch)?,
                    None => false,
                };
            if orphan_in_scope
                || obsolete_inherited_legacy
                || self.is_obsolete(
                    entry.branch_id.as_deref(),
                    &entry.document,
                    &entry.source,
                    desired,
                )
            {
                entry.retire(self.conn)?;
                self.changed = true;
            } else if selected
                && entry.generation == self.active_generation
                && let Some(vector_table) = &entry.vector_table
            {
                ensure_safe_export_identifier(vector_table)?;
                present |= self.conn.query_row(
                    &format!("SELECT EXISTS(SELECT 1 FROM {vector_table} WHERE se_id = ?1)"),
                    [&entry.id],
                    |row| row.get::<_, bool>(0),
                )?;
            }
        }
        Ok(present)
    }
}

impl Repository {
    pub(crate) async fn refresh_rewound_search(
        &self,
        project_id: &str,
        branch_id: &str,
        documents: Vec<RewindSearchDocument>,
    ) -> Result<()> {
        for RewindSearchDocument { id, document } in documents {
            let generation = self.active_embedding_generation(project_id).await?;
            let embedding = self
                .inner
                .model_router
                .embed_for_generation(
                    &document.content,
                    generation.spec.provider,
                    generation.spec.dimension,
                )
                .await?;
            self.upsert_source_embedding_document(
                project_id,
                branch_id,
                &id,
                &document,
                &generation,
                &embedding,
                SearchSourceScope::ExactBranch,
                Some(branch_id),
            )
            .await?;
        }
        Ok(())
    }
}

#[cfg(test)]
mod tests {
    use super::super::super::search::legacy_document_is_independent;
    use super::*;

    #[test]
    fn legacy_shape_accounts_for_all_historical_authored_publishers() {
        for table in [
            "character",
            "location",
            "faction",
            "religion",
            "economy",
            "plot_line",
            "world_rule",
            "term",
            "conflict",
            "theme",
            "motif",
            "narrative_promise",
        ] {
            let mut doc = SearchDocument {
                entity_table: table.into(),
                title: "Café\nOld Town".into(),
                excerpt: "Retained paragraph\n\n".into(),
                content: "Café\nOld Town\n\nRetained paragraph\n\n".into(),
            };
            assert!(!legacy_document_is_independent(&doc), "{table}");
            doc.content.push_str("\n\nAlso known as: La Cour");
            assert_eq!(
                legacy_document_is_independent(&doc),
                table != "character",
                "{table}"
            );
            doc.content = "Café\nOld Town\n\nRetained paragraph\n\nNotes for the edition".into();
            assert!(legacy_document_is_independent(&doc), "{table}");
        }

        let unknown = SearchDocument {
            entity_table: "unknown_legacy_kind".into(),
            title: "Archive".into(),
            excerpt: "Excerpt".into(),
            content: "Custom content".into(),
        };
        assert!(!legacy_document_is_independent(&unknown));
    }
}
