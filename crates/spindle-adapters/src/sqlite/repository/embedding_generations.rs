//! Provider/dimension-aware embedding index generations (P2 PR H).

use super::records::SearchDocumentSource;
use super::search::{
    QueuedEmbeddingRefresh, SearchSourceScope, legacy_document_is_independent,
    read_search_document, verify_authored_search_document,
};
use super::*;
use spindle_core::embeddings::*;
use std::collections::{BTreeMap, BTreeSet};

pub(crate) struct SourcedSearchEmbedding {
    pub(crate) record: SearchEmbedding,
    pub(crate) source: SearchDocumentSource,
}

fn sourced_embedding_rows(
    conn: &rusqlite::Connection,
    project_id: &str,
    generation_id: &str,
) -> rusqlite::Result<Vec<SourcedSearchEmbedding>> {
    let sql = format!(
        "SELECT {SEARCH_EMBEDDING_COLUMNS}, source_kind, source_branch_id
         FROM search_embedding WHERE project_id = ?1 AND generation_id = ?2
         ORDER BY entity_table, entity_id"
    );
    let mut stmt = conn.prepare_cached(&sql)?;
    stmt.query_map([project_id, generation_id], |row| {
        Ok(SourcedSearchEmbedding {
            record: SearchEmbedding::try_from(row)?,
            source: SearchDocumentSource::read(row, 13)?,
        })
    })?
    .collect()
}

fn generation_from_row(row: &rusqlite::Row<'_>) -> rusqlite::Result<EmbeddingGenerationV1> {
    Ok(EmbeddingGenerationV1 {
        generation_id: row.get(0)?,
        spec: EmbeddingGenerationSpecV1 {
            provider: match row.get::<_, String>(1)?.as_str() {
                "http" => EmbeddingProviderKindV1::Http,
                _ => EmbeddingProviderKindV1::TokenHash,
            },
            model: row.get(2)?,
            dimension: row.get::<_, i64>(3)? as usize,
            metric: match row.get::<_, String>(4)?.as_str() {
                "l2" => EmbeddingMetricV1::L2,
                _ => EmbeddingMetricV1::Cosine,
            },
            normalization: match row.get::<_, String>(5)?.as_str() {
                "none" => EmbeddingNormalizationV1::None,
                _ => EmbeddingNormalizationV1::L2,
            },
            version: row.get(6)?,
        },
        table_name: row.get(7)?,
        status: match row.get::<_, String>(8)?.as_str() {
            "building" => EmbeddingGenerationStatusV1::Building,
            "active" => EmbeddingGenerationStatusV1::Active,
            "retired" => EmbeddingGenerationStatusV1::Retired,
            _ => EmbeddingGenerationStatusV1::Failed,
        },
        created_at_micros: row.get(9)?,
        activated_at_micros: row.get(10)?,
        retired_at_micros: row.get(11)?,
        rollback_until_micros: row.get(12)?,
    })
}

fn safe_identifier(table_name: &str) -> bool {
    !table_name.is_empty()
        && table_name
            .chars()
            .all(|ch| ch.is_ascii_alphanumeric() || ch == '_')
}

fn generation_sql_columns() -> &'static str {
    "generation_id, provider, model, dimension, metric, normalization, version, \
     table_name, status, created_at, activated_at, retired_at, rollback_until"
}

pub(crate) fn bump_embedding_write_epoch(
    conn: &rusqlite::Connection,
    project_id: &str,
    now: i64,
) -> rusqlite::Result<()> {
    conn.execute(
        "INSERT INTO embedding_index_state (
            project_id, active_generation_id, previous_generation_id,
            rollback_until, updated_at
         ) SELECT ?1, 'token-hash-v1:64', NULL, NULL, ?2
         FROM project WHERE id = ?1
         ON CONFLICT(project_id) DO NOTHING",
        rusqlite::params![project_id, now],
    )?;
    conn.execute(
        "UPDATE embedding_index_state SET write_epoch = write_epoch + 1, \
            updated_at = ?2 WHERE project_id = ?1",
        rusqlite::params![project_id, now],
    )?;
    Ok(())
}

mod merge;
pub(super) use merge::{reconcile_merged_search_in_conn, remove_search_owner_in_conn};

pub(super) fn active_generation_in_conn(
    conn: &rusqlite::Connection,
    project: &str,
) -> rusqlite::Result<String> {
    conn.query_row(
        "SELECT COALESCE((SELECT active_generation_id FROM embedding_index_state WHERE project_id = ?1), 'token-hash-v1:64')",
        [project],
        |row| row.get(0),
    )
}

fn independent_publication(source: &SearchDocumentSource, document: &SearchDocument) -> bool {
    match source {
        SearchDocumentSource::Independent => true,
        SearchDocumentSource::Legacy => legacy_document_is_independent(document),
        SearchDocumentSource::Authored(_) => false,
    }
}

pub(super) struct IndexedDocument {
    pub(super) id: String,
    pub(super) branch_id: Option<String>,
    pub(super) generation: String,
    pub(super) vector_table: Option<String>,
    pub(super) document: SearchDocument,
    pub(super) source: SearchDocumentSource,
}

impl IndexedDocument {
    pub(super) fn for_entity(
        conn: &rusqlite::Connection,
        project: &str,
        table: &str,
        entity: &str,
    ) -> rusqlite::Result<Vec<Self>> {
        let mut stmt = conn.prepare_cached(
            "SELECT s.id, s.branch_id, s.generation_id, g.table_name,
                    s.title, s.excerpt, s.content, s.source_kind, s.source_branch_id
             FROM search_embedding AS s LEFT JOIN embedding_generation AS g USING (generation_id)
             WHERE s.project_id = ?1 AND s.entity_table = ?2 AND s.entity_id = ?3
             ORDER BY s.updated_at DESC, s.id",
        )?;
        stmt.query_map([project, table, entity], |row| {
            Ok(Self {
                id: row.get(0)?,
                branch_id: row.get(1)?,
                generation: row.get(2)?,
                vector_table: row.get(3)?,
                document: read_search_document(row, table, 4)?,
                source: SearchDocumentSource::read(row, 7)?,
            })
        })?
        .collect()
    }

    pub(super) fn is_independent(&self) -> bool {
        independent_publication(&self.source, &self.document)
    }

    pub(super) fn retire(&self, conn: &rusqlite::Connection) -> rusqlite::Result<()> {
        if let Some(table) = &self.vector_table {
            if !safe_identifier(table) {
                return Err(rusqlite::Error::InvalidQuery);
            }
            conn.execute(&format!("DELETE FROM {table} WHERE se_id = ?1"), [&self.id])?;
        }
        // Renderer-compatible legacy rows have ambiguous origin. Keep their
        // original bytes even after removing them from serving and rebuilds.
        if self.source == SearchDocumentSource::Legacy {
            let retired = conn.execute(
                &format!(
                    "INSERT INTO retired_legacy_search_embedding ({SEARCH_EMBEDDING_COLUMNS})
                     SELECT {SEARCH_EMBEDDING_COLUMNS} FROM search_embedding WHERE id = ?1"
                ),
                [&self.id],
            )?;
            if retired != 1 {
                return Err(rusqlite::Error::StatementChangedRows(retired));
            }
        }
        let deleted = conn.execute("DELETE FROM search_embedding WHERE id = ?1", [&self.id])?;
        if deleted != 1 {
            return Err(rusqlite::Error::StatementChangedRows(deleted));
        }
        Ok(())
    }
}

impl Repository {
    pub async fn get_embedding_generation(
        &self,
        generation_id: &str,
    ) -> Result<Option<EmbeddingGenerationV1>> {
        let generation_id = generation_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                conn.query_row(
                    &format!(
                        "SELECT {} FROM embedding_generation WHERE generation_id = ?1",
                        generation_sql_columns()
                    ),
                    [&generation_id],
                    generation_from_row,
                )
                .optional_inner()
            })
            .await
    }

    pub async fn list_embedding_generations(&self) -> Result<Vec<EmbeddingGenerationV1>> {
        self.inner
            .pool
            .read(move |conn| {
                let mut stmt = conn.prepare(&format!(
                    "SELECT {} FROM embedding_generation ORDER BY created_at, generation_id",
                    generation_sql_columns()
                ))?;
                let rows = stmt.query_map([], generation_from_row)?;
                rows.collect::<rusqlite::Result<Vec<_>>>()
            })
            .await
    }

    pub async fn get_embedding_index_state(
        &self,
        project_id: &str,
    ) -> Result<Option<EmbeddingIndexStateV1>> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                conn.query_row(
                    "SELECT project_id, active_generation_id, previous_generation_id, \
                            rollback_until, updated_at \
                     FROM embedding_index_state WHERE project_id = ?1",
                    [&project_id],
                    |row| {
                        Ok(EmbeddingIndexStateV1 {
                            project_id: row.get(0)?,
                            active_generation_id: row.get(1)?,
                            previous_generation_id: row.get(2)?,
                            rollback_until_micros: row.get(3)?,
                            updated_at_micros: row.get(4)?,
                        })
                    },
                )
                .optional_inner()
            })
            .await
    }

    pub async fn embedding_write_epoch(&self, project_id: &str) -> Result<i64> {
        let project_id = project_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let epoch: Option<i64> = conn
                    .query_row(
                        "SELECT write_epoch FROM embedding_index_state WHERE project_id = ?1",
                        [&project_id],
                        |row| row.get(0),
                    )
                    .optional_inner()?;
                Ok(epoch.unwrap_or(0))
            })
            .await
    }

    /// Read source rows and their mutation epoch in one read transaction.
    /// Callers must use the epoch as the snapshot version; a write before this
    /// read is included, and a write after it changes the epoch used by the
    /// activation check.
    pub async fn embedding_source_snapshot(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<(Vec<SearchEmbedding>, i64)> {
        let (rows, epoch) = self
            .sourced_embedding_snapshot(project_id, generation_id)
            .await?;
        Ok((rows.into_iter().map(|row| row.record).collect(), epoch))
    }

    pub(crate) async fn sourced_embedding_snapshot(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<(Vec<SourcedSearchEmbedding>, i64)> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let tx = conn.unchecked_transaction()?;
                let epoch: Option<i64> = tx
                    .query_row(
                        "SELECT write_epoch FROM embedding_index_state WHERE project_id = ?1",
                        [&project_id],
                        |row| row.get(0),
                    )
                    .optional_inner()?;
                let rows = sourced_embedding_rows(&tx, &project_id, &generation_id)?;
                tx.commit()?;
                Ok((rows, epoch.unwrap_or(0)))
            })
            .await
    }

    /// The project's active generation; projects created after V0056 fall back
    /// to the preserved legacy token-hash generation until they are migrated.
    pub async fn active_embedding_generation(
        &self,
        project_id: &str,
    ) -> Result<EmbeddingGenerationV1> {
        let active_id = self
            .get_embedding_index_state(project_id)
            .await?
            .map(|state| state.active_generation_id)
            .unwrap_or_else(|| LEGACY_TOKEN_HASH_GENERATION_ID.to_string());
        self.get_embedding_generation(&active_id)
            .await?
            .ok_or_else(|| anyhow!(EmbeddingValidationError::NoActiveGeneration.to_string()))
    }

    /// Create the generation row and its per-dimension vec0 table. Reusing an
    /// existing generation id resumes a previously interrupted build.
    pub async fn create_embedding_generation(
        &self,
        spec: EmbeddingGenerationSpecV1,
    ) -> Result<EmbeddingGenerationV1> {
        spec.validate()?;
        let generation_id = spec.generation_id();
        if let Some(existing) = self.get_embedding_generation(&generation_id).await? {
            return Ok(existing);
        }
        let table_name = spec.table_name();
        if !safe_identifier(&table_name) {
            anyhow::bail!("unsafe embedding generation table name");
        }
        let dimension = spec.dimension;
        let provider = match spec.provider {
            EmbeddingProviderKindV1::TokenHash => "token_hash",
            EmbeddingProviderKindV1::Http => "http",
        };
        let metric = match spec.metric {
            EmbeddingMetricV1::Cosine => "cosine",
            EmbeddingMetricV1::L2 => "l2",
        };
        let normalization = match spec.normalization {
            EmbeddingNormalizationV1::L2 => "l2",
            EmbeddingNormalizationV1::None => "none",
        };
        let model = spec.model.clone();
        let version = spec.version.clone();
        let generation_id_for_tx = generation_id.clone();
        let table_name_for_tx = table_name.clone();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.with_transaction(move |tx| {
            tx.tx.execute(
                "INSERT INTO embedding_generation (
                    generation_id, provider, model, dimension, metric, normalization,
                    version, table_name, status, created_at, activated_at, retired_at,
                    rollback_until
                 ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, 'building', ?9, NULL, NULL, NULL)",
                rusqlite::params![
                    &generation_id_for_tx,
                    provider,
                    &model,
                    dimension as i64,
                    metric,
                    normalization,
                    &version,
                    &table_name_for_tx,
                    now,
                ],
            )?;
            let create = format!(
                "CREATE VIRTUAL TABLE IF NOT EXISTS {table_name_for_tx} USING vec0(\
                 se_id TEXT PRIMARY KEY, embedding FLOAT[{dimension}])"
            );
            tx.tx.execute(&create, [])?;
            Ok(())
        })
        .await?;
        self.get_embedding_generation(&generation_id)
            .await?
            .ok_or_else(|| anyhow!("embedding generation vanished after create"))
    }

    pub async fn project_generation_status(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<Option<EmbeddingGenerationStatusV1>> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let status: Option<String> = conn
                    .query_row(
                        "SELECT status FROM embedding_generation_project \
                         WHERE project_id = ?1 AND generation_id = ?2",
                        rusqlite::params![&project_id, &generation_id],
                        |row| row.get(0),
                    )
                    .optional_inner()?;
                Ok(status.map(|status| match status.as_str() {
                    "building" => EmbeddingGenerationStatusV1::Building,
                    "active" => EmbeddingGenerationStatusV1::Active,
                    "retired" => EmbeddingGenerationStatusV1::Retired,
                    _ => EmbeddingGenerationStatusV1::Failed,
                }))
            })
            .await
    }

    pub async fn ensure_project_generation(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<()> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "INSERT INTO embedding_generation_project (
                        project_id, generation_id, status, created_at
                     ) VALUES (?1, ?2, 'building', ?3)
                     ON CONFLICT(project_id, generation_id) DO NOTHING",
                    rusqlite::params![&project_id, &generation_id, now],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn resume_embedding_generation(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<()> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "UPDATE embedding_generation_project SET status = 'building', \
                        failed_at = NULL \
                     WHERE project_id = ?1 AND generation_id = ?2 \
                       AND status IN ('failed', 'retired')",
                    rusqlite::params![&project_id, &generation_id],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    pub async fn fail_embedding_generation(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<()> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                conn.execute(
                    "UPDATE embedding_generation_project SET status = 'failed', failed_at = ?3 \
                     WHERE project_id = ?1 AND generation_id = ?2 AND status = 'building'",
                    rusqlite::params![&project_id, &generation_id, now],
                )?;
                Ok(())
            })
            .await?;
        Ok(())
    }

    /// Activate a completed building generation. The compare-and-swap on the
    /// expected previous active id makes concurrent switches fail instead of
    /// silently overwriting each other.
    pub async fn activate_embedding_generation(
        &self,
        project_id: &str,
        generation_id: &str,
        expected_previous_generation_id: &str,
        rollback_until_micros: i64,
        expected_write_epoch: i64,
    ) -> Result<EmbeddingIndexStateV1> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        let expected_previous_generation_id = expected_previous_generation_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.with_transaction(move |tx| {
            let current: Option<String> = tx
                .tx
                .query_row(
                    "SELECT active_generation_id FROM embedding_index_state WHERE project_id = ?1",
                    [&project_id],
                    |row| row.get(0),
                )
                .optional_inner()?;
            let current = current.unwrap_or_else(|| LEGACY_TOKEN_HASH_GENERATION_ID.to_string());
            anyhow::ensure!(
                current == expected_previous_generation_id,
                "stale embedding index state: expected active {expected_previous_generation_id}, current {current}"
            );
            let epoch: Option<i64> = tx
                .tx
                .query_row(
                    "SELECT write_epoch FROM embedding_index_state WHERE project_id = ?1",
                    [&project_id],
                    |row| row.get(0),
                )
                .optional_inner()?;
            anyhow::ensure!(
                epoch.unwrap_or(0) == expected_write_epoch,
                "{}",
                EMBEDDING_WRITE_CONFLICT
            );
            let status: String = tx.tx.query_row(
                "SELECT status FROM embedding_generation WHERE generation_id = ?1",
                [&generation_id],
                |row| row.get(0),
            )?;
            anyhow::ensure!(
                status == "building" || status == "active",
                "embedding generation {generation_id} is {status}, not buildable"
            );
            // Lifecycle changes are per project. The shared registry row and
            // its vec0 table must stay usable by other projects activating the
            // same spec.
            tx.tx.execute(
                "INSERT INTO embedding_generation_project (
                    project_id, generation_id, status, created_at, activated_at
                 ) VALUES (?1, ?2, 'active', ?3, ?3)
                 ON CONFLICT(project_id, generation_id) DO UPDATE SET
                    status = 'active', activated_at = excluded.activated_at,
                    retired_at = NULL, failed_at = NULL",
                rusqlite::params![&project_id, &generation_id, now],
            )?;
            if current != generation_id {
                tx.tx.execute(
                    "INSERT INTO embedding_generation_project (
                        project_id, generation_id, status, created_at, retired_at
                     ) VALUES (?1, ?2, 'retired', ?3, ?3)
                     ON CONFLICT(project_id, generation_id) DO UPDATE SET
                        status = 'retired', retired_at = excluded.retired_at",
                    rusqlite::params![&project_id, &current, now],
                )?;
            }
            tx.tx.execute(
                "UPDATE embedding_generation_project SET status = 'retired', retired_at = ?3 \
                 WHERE project_id = ?1 AND generation_id = ?2 AND status = 'active' \
                   AND generation_id <> ?4",
                rusqlite::params![&project_id, &current, now, &generation_id],
            )?;
            tx.tx.execute(
                "UPDATE embedding_generation SET status = 'active', \
                    activated_at = COALESCE(activated_at, ?2) \
                 WHERE generation_id = ?1 AND status = 'building'",
                rusqlite::params![&generation_id, now],
            )?;
            tx.tx.execute(
                "INSERT INTO embedding_index_state (
                    project_id, active_generation_id, previous_generation_id,
                    rollback_until, updated_at
                 ) VALUES (?1, ?2, ?3, ?4, ?5)
                 ON CONFLICT(project_id) DO UPDATE SET
                    active_generation_id = excluded.active_generation_id,
                    previous_generation_id = excluded.previous_generation_id,
                    rollback_until = excluded.rollback_until,
                    updated_at = excluded.updated_at",
                rusqlite::params![
                    &project_id,
                    &generation_id,
                    &current,
                    rollback_until_micros,
                    now,
                ],
            )?;
            Ok(EmbeddingIndexStateV1 {
                project_id: project_id.clone(),
                active_generation_id: generation_id.clone(),
                previous_generation_id: Some(current),
                rollback_until_micros: Some(rollback_until_micros),
                updated_at_micros: now,
            })
        })
        .await
    }

    /// Roll back to the previous generation while its window is open. The
    /// rolled-back generation is retired; old tables remain until cleanup.
    pub async fn rollback_embedding_generation(
        &self,
        project_id: &str,
    ) -> Result<EmbeddingRollbackOutputV1> {
        let project_id = project_id.to_string();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.with_transaction(move |tx| {
            let state = tx
                .tx
                .query_row(
                    "SELECT project_id, active_generation_id, previous_generation_id, \
                            rollback_until, updated_at \
                     FROM embedding_index_state WHERE project_id = ?1",
                    [&project_id],
                    |row| {
                        Ok(EmbeddingIndexStateV1 {
                            project_id: row.get(0)?,
                            active_generation_id: row.get(1)?,
                            previous_generation_id: row.get(2)?,
                            rollback_until_micros: row.get(3)?,
                            updated_at_micros: row.get(4)?,
                        })
                    },
                )
                .optional_inner()?
                .ok_or_else(|| anyhow!(EmbeddingValidationError::NoActiveGeneration.to_string()))?;
            let Some(previous) = state.previous_generation_id.clone() else {
                anyhow::bail!(EmbeddingValidationError::RollbackWindowClosed.to_string());
            };
            anyhow::ensure!(
                state
                    .rollback_until_micros
                    .is_some_and(|until| now <= until),
                "{}",
                EmbeddingValidationError::RollbackWindowClosed
            );
            tx.tx.execute(
                "UPDATE embedding_generation_project SET status = 'retired', retired_at = ?3 \
                 WHERE project_id = ?1 AND generation_id = ?2",
                rusqlite::params![&project_id, &state.active_generation_id, now],
            )?;
            tx.tx.execute(
                "UPDATE embedding_generation_project SET status = 'active', \
                    activated_at = ?3, retired_at = NULL, failed_at = NULL \
                 WHERE project_id = ?1 AND generation_id = ?2",
                rusqlite::params![&project_id, &previous, now],
            )?;
            tx.tx.execute(
                "UPDATE embedding_index_state SET active_generation_id = ?2, \
                    previous_generation_id = NULL, rollback_until = NULL, updated_at = ?3 \
                 WHERE project_id = ?1",
                rusqlite::params![&project_id, &previous, now],
            )?;
            Ok(EmbeddingRollbackOutputV1 {
                project_id: project_id.clone(),
                active_generation_id: previous,
                retired_generation_id: state.active_generation_id,
            })
        })
        .await
    }

    /// Remove target-generation rows that no longer exist in the source
    /// generation before activation, including their vec0 mirrors.
    pub async fn prune_embedding_generation(
        &self,
        project_id: &str,
        generation: &EmbeddingGenerationV1,
        keep: &BTreeSet<(Option<String>, String, String)>,
    ) -> Result<usize> {
        let table_name = generation.table_name.clone();
        if !safe_identifier(&table_name) {
            anyhow::bail!("unsafe embedding table name");
        }
        let project_id = project_id.to_string();
        let generation_id = generation.generation_id.clone();
        let keep = keep.clone();
        self.inner
            .pool
            .write(move |conn| {
                let tx = conn.transaction()?;
                let rows: Vec<(String, Option<String>, String, String)> = {
                    let mut stmt = tx.prepare(
                        "SELECT id, branch_id, entity_table, entity_id FROM search_embedding \
                         WHERE project_id = ?1 AND generation_id = ?2",
                    )?;
                    stmt.query_map(rusqlite::params![&project_id, &generation_id], |row| {
                        Ok((row.get(0)?, row.get(1)?, row.get(2)?, row.get(3)?))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?
                };
                let mut removed = 0usize;
                for (id, branch_id, entity_table, entity_id) in rows {
                    if keep.contains(&(branch_id, entity_table, entity_id)) {
                        continue;
                    }
                    tx.execute(&format!("DELETE FROM {table_name} WHERE se_id = ?1"), [&id])?;
                    removed += tx.execute("DELETE FROM search_embedding WHERE id = ?1", [&id])?;
                }
                tx.commit()?;
                Ok(removed)
            })
            .await
    }

    #[cfg(test)]
    pub(crate) async fn upsert_embedding_document_for_generation(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        entity_id: &str,
        document: &SearchDocument,
        generation: &EmbeddingGenerationV1,
        embedding: &[f64],
    ) -> Result<()> {
        self.upsert_embedding_document_inner(
            project_id,
            branch_id,
            entity_id,
            document,
            generation,
            embedding,
            None,
            EmbeddingSourceWrite::Independent,
        )
        .await
    }

    pub(crate) async fn copy_embedding_document_for_generation(
        &self,
        original: &SourcedSearchEmbedding,
        generation: &EmbeddingGenerationV1,
        embedding: &[f64],
    ) -> Result<()> {
        let SourcedSearchEmbedding { record, source } = original;
        let document = SearchDocument {
            entity_table: record.entity_table.clone(),
            title: record.title.clone(),
            excerpt: record.excerpt.clone(),
            content: record.content.clone(),
        };
        self.upsert_embedding_document_inner(
            &record.project_id,
            record.branch_id.as_deref(),
            &record.entity_id,
            &document,
            generation,
            embedding,
            None,
            EmbeddingSourceWrite::Copy {
                row_id: record.id.clone(),
                generation_id: record.generation_id.clone(),
                source: source.clone(),
            },
        )
        .await
    }

    /// Write through the active generation with a same-transaction generation
    /// check and source epoch bump. A concurrent activation makes this fail
    /// with `EMBEDDING_WRITE_CONFLICT`; the caller should retry against the new
    /// active generation.
    pub(crate) async fn upsert_active_embedding_document(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        entity_id: &str,
        document: &SearchDocument,
        generation: &EmbeddingGenerationV1,
        embedding: &[f64],
    ) -> Result<()> {
        self.upsert_embedding_document_inner(
            project_id,
            branch_id,
            entity_id,
            document,
            generation,
            embedding,
            Some(generation.generation_id.clone()),
            EmbeddingSourceWrite::Independent,
        )
        .await
    }

    /// A rewind or edit can complete while the provider computes this
    /// vector. Verify the source document when publishing.
    #[allow(clippy::too_many_arguments)]
    pub(super) async fn upsert_source_embedding_document(
        &self,
        project_id: &str,
        branch_id: &str,
        entity_id: &str,
        document: &SearchDocument,
        generation: &EmbeddingGenerationV1,
        embedding: &[f64],
        scope: SearchSourceScope,
        expected_owner: Option<&str>,
    ) -> Result<()> {
        self.upsert_embedding_document_inner(
            project_id,
            Some(branch_id),
            entity_id,
            document,
            generation,
            embedding,
            Some(generation.generation_id.clone()),
            EmbeddingSourceWrite::Authored {
                scope,
                expected_owner: expected_owner.map(str::to_owned),
            },
        )
        .await
    }

    pub(super) async fn publish_queued_embedding(
        &self,
        refresh: QueuedEmbeddingRefresh,
        source: SearchDocumentSource,
        document: &SearchDocument,
        generation: &EmbeddingGenerationV1,
        embedding: &[f64],
    ) -> Result<()> {
        let project = refresh.project_id.clone();
        let branch = refresh.branch_id.clone();
        let entity = refresh.entity_id.clone();
        self.upsert_embedding_document_inner(
            &project,
            Some(&branch),
            &entity,
            document,
            generation,
            embedding,
            Some(generation.generation_id.clone()),
            EmbeddingSourceWrite::Queued {
                refresh: Box::new(refresh),
                source,
            },
        )
        .await
    }

    #[allow(clippy::too_many_arguments)]
    async fn upsert_embedding_document_inner(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        entity_id: &str,
        document: &SearchDocument,
        generation: &EmbeddingGenerationV1,
        embedding: &[f64],
        expected_active_generation_id: Option<String>,
        source_write: EmbeddingSourceWrite,
    ) -> Result<()> {
        validate_embedding_vector(embedding, generation.spec.dimension)?;
        let table_name = generation.table_name.clone();
        if !safe_identifier(&table_name) {
            anyhow::bail!("unsafe embedding table name");
        }
        let blob = pack_embedding(embedding);
        let project_id = project_id.to_string();
        let branch_id = branch_id.map(str::to_owned);
        let entity_id = entity_id.to_string();
        let document = document.clone();
        let generation_id = generation.generation_id.clone();
        let dimension = generation.spec.dimension;
        let version = generation.spec.version.clone();
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                let tx =
                    conn.transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)?;
                if let Some(expected) = &expected_active_generation_id {
                    // New projects may not have a state row yet; seed the
                    // legacy pointer so the epoch check has a home.
                    tx.execute(
                        "INSERT INTO embedding_index_state (
                            project_id, active_generation_id, previous_generation_id,
                            rollback_until, updated_at
                         ) SELECT ?1, 'token-hash-v1:64', NULL, NULL, ?2
                         FROM project WHERE id = ?1
                         ON CONFLICT(project_id) DO NOTHING",
                        rusqlite::params![&project_id, now],
                    )?;
                    let active: String = tx.query_row(
                        "SELECT active_generation_id FROM embedding_index_state \
                         WHERE project_id = ?1",
                        [&project_id],
                        |row| row.get(0),
                    )?;
                    if &active != expected {
                        return Err(rusqlite::Error::ToSqlConversionFailure(
                            anyhow::anyhow!(EMBEDDING_WRITE_CONFLICT).into(),
                        ));
                    }
                }
                let preserve_independent = matches!(
                    &source_write,
                    EmbeddingSourceWrite::Authored {
                        scope: SearchSourceScope::ExactBranch,
                        ..
                    } | EmbeddingSourceWrite::Queued {
                        source: SearchDocumentSource::Authored(_),
                        ..
                    }
                );
                let source = match source_write {
                    EmbeddingSourceWrite::Independent => SearchDocumentSource::Independent,
                    EmbeddingSourceWrite::Queued { refresh, source } => {
                        // Consume and publish in one writer. A concurrent edit or a
                        // failed vector insert leaves the original work available.
                        if !refresh.consume(&tx)? {
                            return Ok(());
                        }
                        if !refresh
                            .current_document(&tx)?
                            .is_some_and(|(owner, current)| owner == source && current == document)
                        {
                            return Err(rusqlite::Error::ToSqlConversionFailure(
                                anyhow::anyhow!(
                                    "search source changed before queued embedding publication"
                                )
                                .into(),
                            ));
                        }
                        source
                    }
                    EmbeddingSourceWrite::Authored {
                        scope,
                        expected_owner,
                    } => verify_authored_search_document(
                        &tx,
                        &project_id,
                        branch_id
                            .as_deref()
                            .expect("authored search records have an explicit branch"),
                        &entity_id,
                        &document,
                        scope,
                        expected_owner.as_deref(),
                    )
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?,
                    EmbeddingSourceWrite::Copy {
                        row_id,
                        generation_id,
                        source,
                    } => {
                        let (kind, owner) = source.columns();
                        let still_current: bool = tx.query_row(
                            "SELECT EXISTS(SELECT 1 FROM search_embedding
                             WHERE id = ?1 AND generation_id = ?2 AND project_id = ?3
                               AND branch_id IS ?4 AND entity_table = ?5 AND entity_id = ?6
                               AND title = ?7 AND excerpt = ?8 AND content = ?9
                               AND source_kind = ?10 AND source_branch_id IS ?11)",
                            rusqlite::params![
                                row_id,
                                generation_id,
                                project_id,
                                branch_id,
                                document.entity_table,
                                entity_id,
                                document.title,
                                document.excerpt,
                                document.content,
                                kind,
                                owner,
                            ],
                            |row| row.get(0),
                        )?;
                        if !still_current {
                            return Err(rusqlite::Error::ToSqlConversionFailure(
                                anyhow::anyhow!(EMBEDDING_WRITE_CONFLICT).into(),
                            ));
                        }
                        source
                    }
                };
                let (source_kind, source_branch_id) = source.columns();
                let SearchDocument {
                    entity_table,
                    title,
                    excerpt,
                    content,
                } = document;
                let existing: Option<(String, bool)> = tx
                    .query_row(
                        "SELECT id, source_kind, source_branch_id, title, excerpt, content
                         FROM search_embedding \
                         WHERE project_id = ?1 AND branch_id = ?2 AND entity_table = ?3 \
                           AND entity_id = ?4 AND generation_id = ?5",
                        rusqlite::params![
                            &project_id,
                            &branch_id,
                            &entity_table,
                            &entity_id,
                            &generation_id,
                        ],
                        |row| {
                            let independent = preserve_independent
                                && independent_publication(
                                    &SearchDocumentSource::read(row, 1)?,
                                    &read_search_document(row, &entity_table, 3)?,
                                );
                            Ok((row.get(0)?, independent))
                        },
                    )
                    .optional_inner()?;
                if existing
                    .as_ref()
                    .is_some_and(|(_, independent)| *independent)
                {
                    // Commit consumption of superseded work without overwriting
                    // a newer independently published document.
                    return tx.commit();
                }
                let id = existing
                    .map(|(id, _)| id)
                    .unwrap_or_else(|| mint_id("search_embedding"));
                // Reuse the exact write parameters for the mirror. A changed
                // row must not discharge the durable publishing obligation.
                let publication = rusqlite::params![
                    &id,
                    &project_id,
                    &branch_id,
                    &entity_table,
                    &entity_id,
                    &title,
                    &excerpt,
                    &content,
                    &generation_id,
                    &version,
                    dimension as i64,
                    &blob,
                    now,
                    source_kind,
                    source_branch_id,
                ];
                let written = tx.execute(
                    "INSERT INTO search_embedding (
                        id, project_id, branch_id, entity_table, entity_id, title,
                        excerpt, content, generation_id, embedding_version,
                        dimension, embedding, updated_at, source_kind, source_branch_id
                     ) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15)
                     ON CONFLICT(project_id, branch_id, entity_table, entity_id, generation_id)
                     DO UPDATE SET
                        title = excluded.title,
                        excerpt = excluded.excerpt,
                        content = excluded.content,
                        embedding_version = excluded.embedding_version,
                        dimension = excluded.dimension,
                        embedding = excluded.embedding,
                        updated_at = excluded.updated_at,
                        source_kind = excluded.source_kind,
                        source_branch_id = excluded.source_branch_id",
                    publication,
                )?;
                // An ignored upsert or a trigger that removes the row must
                // roll back consumption of a queued refresh as well.
                if written != 1 {
                    return Err(rusqlite::Error::StatementChangedRows(written));
                }
                tx.execute(&format!("DELETE FROM {table_name} WHERE se_id = ?1"), [&id])?;
                let mirrored = tx.execute(
                    &format!(
                        "INSERT INTO {table_name}(se_id, embedding)
                         SELECT id, embedding FROM search_embedding
                         WHERE id = ?1 AND project_id = ?2 AND branch_id IS ?3
                           AND entity_table = ?4 AND entity_id = ?5 AND title = ?6
                           AND excerpt = ?7 AND content = ?8 AND generation_id = ?9
                           AND embedding_version = ?10 AND dimension = ?11 AND embedding = ?12
                           AND updated_at = ?13 AND source_kind = ?14 AND source_branch_id IS ?15"
                    ),
                    publication,
                )?;
                if mirrored != 1 {
                    return Err(rusqlite::Error::StatementChangedRows(mirrored));
                }
                if expected_active_generation_id.is_some() {
                    bump_embedding_write_epoch(&tx, &project_id, now)?;
                }
                tx.commit()?;
                Ok(())
            })
            .await
    }

    pub(crate) async fn list_sourced_embeddings_for_generation(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<Vec<SourcedSearchEmbedding>> {
        let project_id = project_id.to_owned();
        let generation_id = generation_id.to_owned();
        self.inner
            .pool
            .read(move |conn| sourced_embedding_rows(conn, &project_id, &generation_id))
            .await
    }

    pub async fn list_embeddings_for_generation(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<Vec<SearchEmbedding>> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {SEARCH_EMBEDDING_COLUMNS} FROM search_embedding \
                     WHERE project_id = ?1 AND generation_id = ?2 \
                     ORDER BY entity_table, entity_id"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt
                    .query_map(rusqlite::params![&project_id, &generation_id], |row| {
                        SearchEmbedding::try_from(row)
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }

    pub async fn embedding_row_count(
        &self,
        project_id: &str,
        generation_id: &str,
    ) -> Result<usize> {
        let project_id = project_id.to_string();
        let generation_id = generation_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let count: i64 = conn.query_row(
                    "SELECT COUNT(*) FROM search_embedding \
                     WHERE project_id = ?1 AND generation_id = ?2",
                    rusqlite::params![&project_id, &generation_id],
                    |row| row.get(0),
                )?;
                Ok(count as usize)
            })
            .await
    }

    async fn delete_embedding_rows_where(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        entity_id: Option<&str>,
    ) -> Result<usize> {
        let generations = self.list_embedding_generations().await?;
        let table_by_generation: BTreeMap<String, String> = generations
            .into_iter()
            .map(|generation| (generation.generation_id, generation.table_name))
            .collect();
        let project_id = project_id.to_string();
        let branch_id = branch_id.map(str::to_owned);
        let entity_id = entity_id.map(str::to_owned);
        let now = timestamp_to_micros(chrono::Utc::now());
        self.inner
            .pool
            .write(move |conn| {
                let tx = conn.transaction()?;
                let mut sql = String::from(
                    "SELECT id, generation_id FROM search_embedding WHERE project_id = ?1",
                );
                if branch_id.is_some() {
                    sql.push_str(" AND branch_id = ?2");
                    if entity_id.is_some() {
                        sql.push_str(" AND entity_id = ?3");
                    }
                } else if entity_id.is_some() {
                    sql.push_str(" AND entity_id = ?2");
                }
                let mut stmt = tx.prepare(&sql)?;
                let rows = match (&branch_id, &entity_id) {
                    (Some(branch), Some(entity)) => stmt
                        .query_map(rusqlite::params![&project_id, branch, entity], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?,
                    (Some(branch), None) => stmt
                        .query_map(rusqlite::params![&project_id, branch], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?,
                    (None, Some(entity)) => stmt
                        .query_map(rusqlite::params![&project_id, entity], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?,
                    (None, None) => stmt
                        .query_map(rusqlite::params![&project_id], |row| {
                            Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?))
                        })?
                        .collect::<rusqlite::Result<Vec<_>>>()?,
                };
                drop(stmt);
                for (id, generation_id) in &rows {
                    if let Some(table) = table_by_generation.get(generation_id)
                        && safe_identifier(table)
                    {
                        tx.execute(&format!("DELETE FROM {table} WHERE se_id = ?1"), [id])?;
                    }
                }
                let mut delete_sql =
                    String::from("DELETE FROM search_embedding WHERE project_id = ?1");
                if branch_id.is_some() {
                    delete_sql.push_str(" AND branch_id = ?2");
                    if entity_id.is_some() {
                        delete_sql.push_str(" AND entity_id = ?3");
                    }
                } else if entity_id.is_some() {
                    delete_sql.push_str(" AND entity_id = ?2");
                }
                let deleted = match (&branch_id, &entity_id) {
                    (Some(branch), Some(entity)) => {
                        tx.execute(&delete_sql, rusqlite::params![&project_id, branch, entity])?
                    }
                    (Some(branch), None) => {
                        tx.execute(&delete_sql, rusqlite::params![&project_id, branch])?
                    }
                    (None, Some(entity)) => {
                        tx.execute(&delete_sql, rusqlite::params![&project_id, entity])?
                    }
                    (None, None) => tx.execute(&delete_sql, rusqlite::params![&project_id])?,
                };
                bump_embedding_write_epoch(&tx, &project_id, now)?;
                tx.commit()?;
                Ok(deleted)
            })
            .await
    }

    pub async fn delete_embedding_rows_for_entity(
        &self,
        project_id: &str,
        entity_id: &str,
    ) -> Result<usize> {
        self.delete_embedding_rows_where(project_id, None, Some(entity_id))
            .await
    }

    pub async fn delete_embedding_rows_for_branch(
        &self,
        project_id: &str,
        branch_id: &str,
    ) -> Result<usize> {
        self.delete_embedding_rows_where(project_id, Some(branch_id), None)
            .await
    }

    pub async fn knn_search_embeddings_for_generation(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        generation: &EmbeddingGenerationV1,
        query: &EmbeddingQueryVectorV1,
        k: usize,
    ) -> Result<Vec<(SearchEmbedding, f64)>> {
        self.scoped_embedding_neighbors(project_id, branch_id, generation, query, k, None)
            .await
    }

    pub(super) async fn scoped_embedding_neighbors(
        &self,
        project_id: &str,
        branch_id: Option<&str>,
        generation: &EmbeddingGenerationV1,
        query: &EmbeddingQueryVectorV1,
        k: usize,
        subject: Option<SubjectTable>,
    ) -> Result<Vec<(SearchEmbedding, f64)>> {
        anyhow::ensure!(
            query.generation_id == generation.generation_id,
            "{}",
            EmbeddingValidationError::MixedGeneration {
                query_generation: query.generation_id.clone(),
                index_generation: generation.generation_id.clone(),
            }
        );
        validate_embedding_vector(&query.values, generation.spec.dimension)?;
        let table_name = generation.table_name.clone();
        if !safe_identifier(&table_name) {
            anyhow::bail!("unsafe embedding table name");
        }
        let project_id = project_id.to_string();
        let generation_id = generation.generation_id.clone();
        let branch_id = branch_id.map(str::to_owned);
        let query_blob = pack_embedding(&query.values);
        let k = k as i64;
        self.inner
            .pool
            .read(move |conn| {
                let qualified_cols = SEARCH_EMBEDDING_COLUMNS
                    .split(',')
                    .map(|column| format!("se.{}", column.trim()))
                    .collect::<Vec<_>>()
                    .join(", ");
                // A nullable OR on the branch drops the last term of the
                // generation index, even when the caller supplies a branch.
                // Bind optional filters in the same order as their predicates.
                let mut filters = String::new();
                let mut args: Vec<&dyn rusqlite::ToSql> =
                    vec![&query_blob, &k, &project_id, &generation_id];
                if let Some(branch) = &branch_id {
                    filters.push_str(" AND candidate.branch_id = ?");
                    args.push(branch);
                }
                let subject = subject.map(|table| table.as_str());
                if let Some(table) = &subject {
                    filters.push_str(" AND candidate.entity_table = ?");
                    args.push(table);
                }
                // Scope candidates before k. sqlite-vec 0.1.9 stops a KNN
                // query on a missing text ID, so check mirror membership
                // through the virtual table's point lookup first.
                let sql = format!(
                    "SELECT {qualified_cols}, vec.distance AS distance \
                     FROM {table_name} AS vec \
                     JOIN search_embedding AS se ON se.id = vec.se_id \
                     WHERE vec.embedding MATCH ?1 AND vec.k = ?2 AND vec.se_id IN ( \
                         SELECT candidate.id FROM search_embedding AS candidate \
                         WHERE candidate.project_id = ?3 AND candidate.generation_id = ?4{filters} \
                           AND EXISTS (SELECT 1 FROM {table_name} AS mirror WHERE mirror.se_id = candidate.id) \
                     ) ORDER BY vec.distance"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let rows = stmt.query_map(
                    args.as_slice(),
                    |row| Ok((SearchEmbedding::try_from(row)?, row.get::<_, f64>("distance")?)),
                )?.collect::<rusqlite::Result<Vec<_>>>()?;
                Ok(rows)
            })
            .await
    }
}

enum EmbeddingSourceWrite {
    Independent,
    Queued {
        refresh: Box<QueuedEmbeddingRefresh>,
        source: SearchDocumentSource,
    },
    Authored {
        scope: SearchSourceScope,
        expected_owner: Option<String>,
    },
    Copy {
        row_id: String,
        generation_id: String,
        source: SearchDocumentSource,
    },
}
