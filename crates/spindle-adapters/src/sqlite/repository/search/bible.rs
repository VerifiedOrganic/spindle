//! Search the selected branch. A scope selects eligible documents and fields
//! before either FTS5 or the generation's vector index chooses its top hits.
use super::*;
use spindle_core::models::{
    SearchBibleField, SearchBibleInput, SearchBibleMode, SearchBibleResultItem,
};

#[derive(Clone, Copy)]
struct TextIndex {
    table: SubjectTable,
    title: &'static str,
    names: Option<&'static str>,
    content: &'static str,
}

// Only these fixed identifiers are interpolated in the queries below.
const TEXT: &[TextIndex] = &[
    TextIndex {
        table: SubjectTable::Scene,
        title: "summary",
        names: None,
        content: "summary full_text",
    },
    TextIndex {
        table: SubjectTable::Character,
        title: "name",
        names: Some("name aliases"),
        content: "summary role notes appearance",
    },
    TextIndex {
        table: SubjectTable::Location,
        title: "name",
        names: Some("name"),
        content: "kind summary notes",
    },
    TextIndex {
        table: SubjectTable::WorldRule,
        title: "rule_name",
        names: Some("rule_name"),
        content: "description notes",
    },
];

const TAGGED: &[(SubjectTable, &str, &str)] = &[
    (SubjectTable::WorldRule, "rule_name", "relevance_tags"),
    (SubjectTable::Faction, "name", "tags"),
    (SubjectTable::Religion, "name", "tags"),
];

enum SearchScope {
    Semantic(Option<SubjectTable>),
    Lexical {
        subject: Option<SubjectTable>,
        field: Option<SearchBibleField>,
    },
}

impl SearchScope {
    fn resolve(input: &SearchBibleInput) -> Result<Self> {
        let table = input
            .subject_table
            .as_deref()
            .map(str::parse::<SubjectTable>)
            .transpose()
            .context("unknown search_bible subject_table")?;
        match input.mode.unwrap_or(SearchBibleMode::Semantic) {
            SearchBibleMode::Semantic => {
                anyhow::ensure!(
                    input.field.is_none(),
                    "semantic search indexes whole documents. Use exact mode for a field filter"
                );
                anyhow::ensure!(
                    table
                        .is_none_or(|t| t == SubjectTable::Scene
                            || search_source_columns(t.as_str()).is_some()),
                    "subject_table is not indexed for semantic search"
                );
                Ok(Self::Semantic(table))
            }
            SearchBibleMode::Exact | SearchBibleMode::Fuzzy => {
                if input.field == Some(SearchBibleField::Tags) {
                    anyhow::ensure!(
                        table.is_none_or(|t| TAGGED.iter().any(|&(tagged, _, _)| t == tagged)),
                        "tags require a subject_table of world_rule, faction or religion"
                    );
                } else {
                    anyhow::ensure!(
                        table.is_none_or(|t| TEXT.iter().any(|index| t == index.table)),
                        "text search requires a subject_table of scene, character, location or world_rule"
                    );
                }
                Ok(Self::Lexical {
                    subject: table,
                    field: input.field,
                })
            }
        }
    }
}

impl Repository {
    pub(crate) async fn search_bible_matches(
        &self,
        input: &SearchBibleInput,
    ) -> Result<Vec<SearchBibleResultItem>> {
        let scope = SearchScope::resolve(input)?;
        let limit = input.limit.unwrap_or(20).min(100);
        let project = input.project_id.clone();
        let branch = self.active_branch_id_public(&project).await?;
        if limit == 0 || input.query.trim().is_empty() {
            return Ok(Vec::new());
        }
        match scope {
            SearchScope::Semantic(table) => {
                let query = self
                    .embed_query_for_active_generation(&project, &input.query)
                    .await?;
                let generation = self.active_embedding_generation(&project).await?;
                let matches = self
                    .scoped_embedding_neighbors(
                        &project,
                        Some(&branch),
                        &generation,
                        &query,
                        limit,
                        table,
                    )
                    .await?;
                Ok(matches
                    .into_iter()
                    .map(|(doc, distance)| SearchBibleResultItem {
                        entity_type: doc.entity_table,
                        entity_id: doc.entity_id,
                        title: doc.title,
                        excerpt: doc.excerpt,
                        score: 1.0 / (1.0 + distance),
                    })
                    .collect())
            }
            SearchScope::Lexical { subject, field } => {
                let query = input.query.clone();
                self.pool()
                    .read(move |conn| {
                        let snapshot = conn.savepoint()?;
                        lexical_matches(&snapshot, &project, &branch, &query, subject, field, limit)
                    })
                    .await
            }
        }
    }
}

fn lexical_matches(
    conn: &rusqlite::Connection,
    project: &str,
    branch: &str,
    query: &str,
    subject: Option<SubjectTable>,
    field: Option<SearchBibleField>,
    limit: usize,
) -> rusqlite::Result<Vec<SearchBibleResultItem>> {
    let mut hits = Vec::new();
    let mut collect = |table: SubjectTable, sql: &str, expression: &str| -> rusqlite::Result<()> {
        let mut stmt = conn.prepare_cached(sql)?;
        let rows = stmt.query_map(
            rusqlite::params![expression, project, branch, limit],
            |row| hit(row, table.as_str()),
        )?;
        for row in rows {
            hits.push(row?);
        }
        Ok(())
    };

    if field == Some(SearchBibleField::Tags) {
        for &(table, title, column) in TAGGED {
            if subject.is_some_and(|wanted| wanted != table) {
                continue;
            }
            // A tag is a whole label, which can contain spaces. Collapse
            // duplicate labels before limiting and show the stored spelling.
            let sql = format!(
                "SELECT item.id, item.{title}, min(tag.value), 1.0
                 FROM {table} AS item, json_each(item.{column}) AS tag
                 WHERE item.project_id = ?2 AND item.branch_id = ?3
                   AND tag.type = 'text' AND trim(tag.value) = ?1 COLLATE NOCASE
                 GROUP BY item.id ORDER BY item.id LIMIT ?4"
            );
            collect(table, &sql, query.trim())?;
        }
    } else {
        for index in TEXT {
            if subject.is_some_and(|wanted| wanted != index.table) {
                continue;
            }
            let expression = match field {
                Some(SearchBibleField::Name) => {
                    let Some(columns) = index.names else { continue };
                    phrase(columns, query)
                }
                Some(SearchBibleField::Content) => phrase(index.content, query),
                _ => query.to_owned(),
            };
            let sql = format!(
                "SELECT {table}_id, {title},
                        snippet(fts_{table}, -1, '<mark>', '</mark>', '…', 32), -rank
                 FROM fts_{table}
                 WHERE fts_{table} MATCH ?1 AND project_id = ?2 AND branch_id = ?3
                 ORDER BY rank, {table}_id LIMIT ?4",
                table = index.table,
                title = index.title,
            );
            collect(index.table, &sql, &expression)?;
        }
    }
    hits.sort_by(|a, b| {
        b.score
            .total_cmp(&a.score)
            .then_with(|| a.entity_id.cmp(&b.entity_id))
    });
    hits.truncate(limit);
    Ok(hits)
}

fn hit(row: &rusqlite::Row<'_>, subject: &str) -> rusqlite::Result<SearchBibleResultItem> {
    Ok(SearchBibleResultItem {
        entity_id: row.get(0)?,
        entity_type: subject.to_owned(),
        title: row.get(1)?,
        excerpt: row.get(2)?,
        score: row.get(3)?,
    })
}

// Preserve existing FTS expressions on unscoped searches. A field query is
// one literal FTS phrase within its columns, including any embedded quotes.
fn phrase(columns: &str, query: &str) -> String {
    format!("{{{columns}}} : \"{}\"", query.replace('"', "\"\""))
}
