mod bible;

use super::records::SearchDocumentSource;
use super::*;

#[derive(Clone, Copy)]
pub(super) enum SearchSourceScope {
    ExactBranch,
    BranchLineage,
}

// These are the authored entity types that publish search documents through
// the service. Other repository callers can supply independent documents.
pub(super) fn search_source_columns(table: &str) -> Option<(&'static str, &'static str)> {
    Some(match table {
        "character" | "location" | "faction" | "religion" | "economy" | "plot_line" => {
            ("name", "summary")
        }
        "world_rule" => ("rule_name", "description"),
        "term" => ("term_text", "definition"),
        "conflict" => ("name", "stakes"),
        "theme" => ("theme_statement", "thesis_antithesis"),
        "motif" => ("name", "description"),
        "narrative_promise" => ("promise_type", "description"),
        _ => return None,
    })
}

// Historical authored publishers wrote title and excerpt verbatim, with an
// optional alias section for characters. This check can rule out an authored
// projection without guessing which revision of the entity was indexed.
pub(super) fn legacy_document_is_independent(document: &SearchDocument) -> bool {
    if search_source_columns(&document.entity_table).is_none() {
        return false;
    }
    let suffix = document
        .content
        .strip_prefix(document.title.as_str())
        .and_then(|content| content.strip_prefix("\n\n"))
        .and_then(|content| content.strip_prefix(document.excerpt.as_str()));
    match suffix {
        Some("") => false,
        Some(suffix)
            if document.entity_table == "character"
                && suffix.starts_with("\n\nAlso known as: ") =>
        {
            false
        }
        _ => true,
    }
}

pub(super) fn read_search_document(
    row: &rusqlite::Row<'_>,
    table: &str,
    offset: usize,
) -> rusqlite::Result<SearchDocument> {
    Ok(SearchDocument {
        entity_table: table.into(),
        title: row.get(offset)?,
        excerpt: row.get(offset + 1)?,
        content: row.get(offset + 2)?,
    })
}

pub(super) fn authored_search_document(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    table: &str,
    id: &str,
    scope: SearchSourceScope,
) -> Result<Option<(String, SearchDocument)>> {
    let Some((title, excerpt)) = search_source_columns(table) else {
        return Ok(None);
    };
    let branches = match scope {
        SearchSourceScope::ExactBranch => vec![branch_id.to_owned()],
        SearchSourceScope::BranchLineage => {
            resolve_branch_lineage_in_conn(conn, Some(project_id), branch_id)?
        }
    };
    // The inventory above admits only fixed table and column names.
    let aliases = if table == "character" {
        "aliases"
    } else {
        "'[]'"
    };
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {title}, {excerpt}, {aliases} FROM {table}
                  WHERE project_id = ?1 AND branch_id = ?2 AND id = ?3"
    ))?;
    for branch in branches {
        let fields: Option<(String, String, String)> = stmt
            .query_row(rusqlite::params![project_id, branch, id], |row| {
                Ok((row.get(0)?, row.get(1)?, row.get(2)?))
            })
            .optional_inner()?;
        if let Some((title, excerpt, aliases)) = fields {
            let aliases: Vec<String> = serde_json::from_str(&aliases)?;
            return Ok(Some((
                branch,
                SearchDocument::from_entity(table, &title, &excerpt, &aliases),
            )));
        }
    }
    Ok(None)
}

pub(super) fn verify_authored_search_document(
    conn: &rusqlite::Connection,
    project_id: &str,
    branch_id: &str,
    id: &str,
    document: &SearchDocument,
    scope: SearchSourceScope,
    expected_owner: Option<&str>,
) -> Result<SearchDocumentSource> {
    let resolved = authored_search_document(
        conn,
        project_id,
        branch_id,
        &document.entity_table,
        id,
        scope,
    )?;
    if let Some((owner, source)) = resolved
        && source == *document
        && expected_owner.is_none_or(|expected| expected == owner)
    {
        return Ok(SearchDocumentSource::Authored(owner));
    }
    anyhow::bail!(
        "indexed {} {id} changed during search refresh",
        document.entity_table
    );
}

impl Repository {
    /// Trigger an embedding refresh for one entity. The repository's role is
    /// scoped to the storage layer — the actual SearchDocument construction
    /// (which fields to index, how to summarize, etc.) lives at the service
    /// layer. This method is the entry point services call after mutating
    /// an entity; they pass a freshly-built SearchDocument.
    pub async fn refresh_search_embedding_for_entity(
        &self,
        project_id: &str,
        branch_id: &str,
        entity_id: &str,
        document: &SearchDocument,
    ) -> Result<()> {
        if self.pool().in_application_transaction() {
            return self
                .queue_planning_embedding(project_id, branch_id, entity_id, document)
                .await;
        }
        let source =
            search_source_columns(&document.entity_table).map(|_| SearchSourceScope::BranchLineage);
        self.upsert_search_embedding_document_with_source(
            project_id, branch_id, entity_id, document, source, None,
        )
        .await
    }

    /// Drain the write queue against each entity's current owning source. Model
    /// work happens before publication, whose writer rechecks the queue entry,
    /// source text and active generation together. A single entity is scoped
    /// by its table and ID.
    pub(crate) async fn flush_queued_embeddings(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        entity: Option<(&str, &str)>,
    ) -> Result<usize> {
        let project = project_id.to_owned();
        let branch = branch_id.map(str::to_owned);
        let (table, entity) = match entity {
            Some((table, id)) => (Some(table.to_owned()), Some(id.to_owned())),
            None => (None, None),
        };
        let queued = self
            .pool()
            .read({
                let project = project.clone();
                let branch = branch.clone();
                let table = table.clone();
                let entity = entity.clone();
                move |conn| {
                    let mut stmt = conn.prepare(
                        "SELECT branch_id, entity_id, entity_table, title, excerpt, content,
                                source_kind, source_branch_id
                         FROM planning_embedding_refresh
                         WHERE project_id = ?1 AND (?2 IS NULL OR branch_id = ?2)
                         AND (?3 IS NULL OR (entity_table = ?3 AND entity_id = ?4))",
                    )?;
                    stmt.query_map(
                        rusqlite::params![&project, &branch, &table, &entity],
                        |row| {
                            Ok(QueuedEmbeddingRefresh {
                                project_id: project.clone(),
                                branch_id: row.get(0)?,
                                entity_id: row.get(1)?,
                                source: SearchDocumentSource::read(row, 6)?,
                                document: SearchDocument {
                                    entity_table: row.get(2)?,
                                    title: row.get(3)?,
                                    excerpt: row.get(4)?,
                                    content: row.get(5)?,
                                },
                            })
                        },
                    )?
                    .collect::<rusqlite::Result<Vec<_>>>()
                }
            })
            .await?;
        for refresh in queued {
            if let Err(error) = self.refresh_queued_embedding(refresh).await {
                tracing::warn!(%project_id, %error, "search refresh remains queued");
            }
        }
        self.pool()
            .read(move |conn| {
                conn.query_row(
                    "SELECT COUNT(*) FROM planning_embedding_refresh
                     WHERE project_id = ?1 AND (?2 IS NULL OR branch_id = ?2)
                         AND (?3 IS NULL OR (entity_table = ?3 AND entity_id = ?4))",
                    rusqlite::params![project, branch, table, entity],
                    |row| row.get::<_, usize>(0),
                )
            })
            .await
    }

    async fn refresh_queued_embedding(&self, refresh: QueuedEmbeddingRefresh) -> Result<()> {
        let source = self
            .pool()
            .read({
                let refresh = refresh.clone();
                move |conn| refresh.current_document(conn)
            })
            .await?;
        let Some((owner, source)) = source else {
            return self
                .pool()
                .write(move |conn| {
                    let tx =
                        conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                    if refresh.current_document(&tx)?.is_none() {
                        refresh.consume(&tx)?;
                    }
                    tx.commit()
                })
                .await;
        };
        let generation = self
            .active_embedding_generation(&refresh.project_id)
            .await?;
        let vector = self
            .inner
            .model_router
            .embed_for_generation(
                &source.content,
                generation.spec.provider,
                generation.spec.dimension,
            )
            .await?;
        self.publish_queued_embedding(refresh, owner, &source, &generation, &vector)
            .await
    }

    // =========================================================================
    // Search embeddings
    // =========================================================================
    //
    // The full search flow (kNN + FTS5) lands in Phase 5 once the vec0
    // virtual table is wired. Phase 4 here covers the write path that Phase 5
    // will consume: upsert_search_embedding_document does the embed-and-store,
    // delete_search_embedding_row removes a row, list returns rows for a
    // (project, branch) pair so the index can be rebuilt.

    pub async fn upsert_search_embedding_document(
        &self,
        project_id: &str,
        branch_id: &str,
        entity_id: &str,
        document: &SearchDocument,
    ) -> Result<()> {
        self.upsert_search_embedding_document_with_source(
            project_id, branch_id, entity_id, document, None, None,
        )
        .await
    }

    async fn upsert_search_embedding_document_with_source(
        &self,
        project_id: &str,
        branch_id: &str,
        entity_id: &str,
        document: &SearchDocument,
        source: Option<SearchSourceScope>,
        expected_owner: Option<&str>,
    ) -> Result<()> {
        for _ in 0..3 {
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
            let publish = match source {
                Some(scope) => {
                    self.upsert_source_embedding_document(
                        project_id,
                        branch_id,
                        entity_id,
                        document,
                        &generation,
                        &embedding,
                        scope,
                        expected_owner,
                    )
                    .await
                }
                None => {
                    self.upsert_active_embedding_document(
                        project_id,
                        Some(branch_id),
                        entity_id,
                        document,
                        &generation,
                        &embedding,
                    )
                    .await
                }
            };
            match publish {
                Ok(()) => return Ok(()),
                Err(error)
                    if format!("{error:#}")
                        .contains(spindle_core::embeddings::EMBEDDING_WRITE_CONFLICT) =>
                {
                    continue;
                }
                Err(error) => return Err(error),
            }
        }
        anyhow::bail!("embedding index kept switching during write; retry the entity refresh")
    }

    /// Embed a query with the project's active generation identity. A query
    /// from a different provider/model/dimension is rejected, never compared.
    pub async fn embed_query_for_active_generation(
        &self,
        project_id: &str,
        query: &str,
    ) -> Result<spindle_core::embeddings::EmbeddingQueryVectorV1> {
        let generation = self.active_embedding_generation(project_id).await?;
        let vector = self
            .inner
            .model_router
            .embed_for_generation(query, generation.spec.provider, generation.spec.dimension)
            .await?;
        Ok(spindle_core::embeddings::EmbeddingQueryVectorV1::new(
            generation.generation_id,
            generation.spec.dimension,
            vector,
        )?)
    }

    pub async fn list_search_embeddings_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<SearchEmbedding>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {SEARCH_EMBEDDING_COLUMNS} FROM search_embedding \
                     WHERE project_id = ?1 AND branch_id = ?2 \
                     ORDER BY entity_table, entity_id"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map(rusqlite::params![&project_id, &branch_id], |r| {
                        SearchEmbedding::try_from(r)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    /// Read ambiguous legacy records retained by a rewind. Their original
    /// vectors are available for inspection. Search and generation rebuilds
    /// use the live index, and deleting the project or branch removes its archive.
    pub async fn list_retired_legacy_search_embeddings(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<Vec<SearchEmbedding>> {
        let project_id = project_id.to_owned();
        let branch_id = branch_id.to_owned();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {SEARCH_EMBEDDING_COLUMNS} FROM retired_legacy_search_embedding
                     WHERE project_id = ?1 AND branch_id = ?2
                     ORDER BY entity_table, entity_id, generation_id, id"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_map([project_id, branch_id], |row| {
                    SearchEmbedding::try_from(row)
                })?
                .collect()
            })
            .await
    }

    /// Phase 5 lexical search across scene prose using FTS5.
    /// Returns `(scene_id, rank, snippet)` tuples ordered by relevance.
    /// `rank` is FTS5's bm25-style score (lower = better match); `snippet` is
    /// a 32-token preview of the matching prose with `<mark>` tags around the
    /// matched terms.
    #[allow(clippy::type_complexity)]
    pub async fn fts_search_scenes(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, f64, String)>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.map(|s| s.to_string());
        let query = query.to_string();
        let limit = limit as i64;
        self.inner
            .pool
            .read(move |conn| {
                let (sql, has_branch) = if branch_id.is_some() {
                    (
                        "SELECT scene_id, rank, snippet(fts_scene, 4, '<mark>', '</mark>', '…', 32) \
                         FROM fts_scene \
                         WHERE fts_scene MATCH ?1 AND project_id = ?2 AND branch_id = ?3 \
                         ORDER BY rank LIMIT ?4",
                        true,
                    )
                } else {
                    (
                        "SELECT scene_id, rank, snippet(fts_scene, 4, '<mark>', '</mark>', '…', 32) \
                         FROM fts_scene \
                         WHERE fts_scene MATCH ?1 AND project_id = ?2 \
                         ORDER BY rank LIMIT ?3",
                        false,
                    )
                };
                let mut stmt = conn.prepare_cached(sql)?;
                let rows = if has_branch {
                    stmt.query_map(
                        rusqlite::params![&query, &project_id, &branch_id.unwrap(), limit],
                        |r| Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, String>(2)?)),
                    )?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                } else {
                    stmt.query_map(rusqlite::params![&query, &project_id, limit], |r| {
                        Ok((r.get::<_, String>(0)?, r.get::<_, f64>(1)?, r.get::<_, String>(2)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                };
                Ok(rows)
            })
            .await
    }

    /// Lexical search across characters. Returns `(character_id, rank, snippet)`.
    pub async fn fts_search_characters(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, f64, String)>> {
        fts_search_named(
            &self.inner.pool,
            "fts_character",
            "character_id",
            -1, // any matched column
            project_id,
            branch_id,
            query,
            limit,
        )
        .await
    }

    /// Lexical search across locations.
    pub async fn fts_search_locations(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, f64, String)>> {
        fts_search_named(
            &self.inner.pool,
            "fts_location",
            "location_id",
            -1,
            project_id,
            branch_id,
            query,
            limit,
        )
        .await
    }

    /// Lexical search across world rules.
    pub async fn fts_search_world_rules(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        query: &str,
        limit: usize,
    ) -> Result<Vec<(String, f64, String)>> {
        fts_search_named(
            &self.inner.pool,
            "fts_world_rule",
            "world_rule_id",
            -1,
            project_id,
            branch_id,
            query,
            limit,
        )
        .await
    }

    /// k-nearest-neighbor search over the vec0 mirror of search_embedding.
    /// Returns `(SearchEmbedding, distance)` pairs ordered by distance.
    pub async fn knn_search_embeddings(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        query: &spindle_core::embeddings::EmbeddingQueryVectorV1,
        k: usize,
    ) -> Result<Vec<(SearchEmbedding, f64)>> {
        let generation = self.active_embedding_generation(project_id).await?;
        self.knn_search_embeddings_for_generation(project_id, branch_id, &generation, query, k)
            .await
    }

    pub async fn delete_search_embedding_for_entity(
        &self,
        project_id: &str,
        entity_id: &str,
    ) -> Result<bool> {
        let deleted = self
            .delete_embedding_rows_for_entity(project_id, entity_id)
            .await?;
        Ok(deleted > 0)
    }

    pub async fn delete_search_embeddings_for_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<()> {
        self.delete_embedding_rows_for_branch(project_id, branch_id)
            .await?;
        Ok(())
    }

    /// Clear the search-embedding index for a project's active branch.
    /// The caller is expected to iterate searchable entities and re-upsert
    /// embeddings via `upsert_search_embedding_document` afterwards. Returns
    /// the number of rows removed.
    pub async fn rebuild_search_index_clear(&self, project_id: &str) -> Result<usize> {
        let branch_id = self.active_branch_id(project_id).await?;
        self.rebuild_search_index_clear_for_branch(project_id, &branch_id)
            .await
    }

    pub(crate) async fn rebuild_search_index_clear_for_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<usize> {
        let generation = self.active_embedding_generation(project_id).await?;
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        let generation_id = generation.generation_id.clone();
        let table_name = generation.table_name.clone();
        anyhow::ensure!(
            table_name
                .chars()
                .all(|ch| ch.is_ascii_alphanumeric() || ch == '_'),
            "unsafe embedding table name"
        );
        let n: usize = self
            .inner
            .pool
            .write(move |conn| {
                let tx = conn.transaction()?;
                let ids: Vec<String> = {
                    let mut stmt = tx.prepare(
                        "SELECT id FROM search_embedding \
                         WHERE project_id = ?1 AND branch_id = ?2 AND generation_id = ?3",
                    )?;
                    stmt.query_map(
                        rusqlite::params![&project_id, &branch_id, &generation_id],
                        |row| row.get(0),
                    )?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                };
                for id in &ids {
                    tx.execute(&format!("DELETE FROM {table_name} WHERE se_id = ?1"), [id])?;
                }
                let deleted = tx.execute(
                    "DELETE FROM search_embedding \
                     WHERE project_id = ?1 AND branch_id = ?2 AND generation_id = ?3",
                    rusqlite::params![&project_id, &branch_id, &generation_id],
                )?;
                super::embedding_generations::bump_embedding_write_epoch(
                    &tx,
                    &project_id,
                    timestamp_to_micros(chrono::Utc::now()),
                )?;
                tx.commit()?;
                Ok(deleted)
            })
            .await?;
        Ok(n)
    }
}

#[derive(Clone)]
pub(super) struct QueuedEmbeddingRefresh {
    pub(super) project_id: String,
    pub(super) branch_id: String,
    pub(super) entity_id: String,
    document: SearchDocument,
    source: SearchDocumentSource,
}

impl QueuedEmbeddingRefresh {
    pub(super) fn current_document(
        &self,
        conn: &rusqlite::Connection,
    ) -> rusqlite::Result<Option<(SearchDocumentSource, SearchDocument)>> {
        let table = self.document.entity_table.as_str();
        match &self.source {
            SearchDocumentSource::Independent => {
                return Ok(Some((self.source.clone(), self.document.clone())));
            }
            SearchDocumentSource::Legacy
                if search_source_columns(table).is_none()
                    || legacy_document_is_independent(&self.document) =>
            {
                return Ok(Some((
                    SearchDocumentSource::Independent,
                    self.document.clone(),
                )));
            }
            _ => {}
        }
        // A newer edit can replace the queued text, but a different owner
        // cannot inherit the right to publish a superseded projection.
        let resolved = authored_search_document(
            conn,
            &self.project_id,
            &self.branch_id,
            table,
            &self.entity_id,
            SearchSourceScope::BranchLineage,
        )
        .map_err(|err| rusqlite::Error::ToSqlConversionFailure(err.into()))?;
        let Some((owner, document)) = resolved else {
            return Ok(None);
        };
        if let SearchDocumentSource::Authored(expected) = &self.source
            && expected != &owner
        {
            return Ok(None);
        }
        if table_has_archived_at(table)
            && conn.query_row(
                &format!(
                    "SELECT archived_at IS NOT NULL FROM {table}
                      WHERE project_id = ?1 AND branch_id = ?2 AND id = ?3"
                ),
                rusqlite::params![self.project_id, owner, self.entity_id],
                |row| row.get::<_, bool>(0),
            )?
        {
            return Ok(None);
        }
        Ok(Some((SearchDocumentSource::Authored(owner), document)))
    }

    pub(super) fn consume(&self, conn: &rusqlite::Connection) -> rusqlite::Result<bool> {
        let (kind, owner) = self.source.columns();
        let row_count = conn.execute(
            "DELETE FROM planning_embedding_refresh
             WHERE project_id = ?1 AND branch_id = ?2 AND entity_id = ?3
             AND entity_table = ?4 AND title = ?5 AND excerpt = ?6 AND content = ?7
             AND source_kind = ?8 AND source_branch_id IS ?9",
            rusqlite::params![
                &self.project_id,
                &self.branch_id,
                &self.entity_id,
                &self.document.entity_table,
                &self.document.title,
                &self.document.excerpt,
                &self.document.content,
                kind,
                owner,
            ],
        )?;
        Ok(row_count != 0)
    }
}
