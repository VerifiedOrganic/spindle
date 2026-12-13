use super::*;
use crate::sqlite::json_records::StoredPlannedScene;

use std::collections::BTreeMap;

pub(crate) struct ManuscriptSnapshot {
    pub project_name: String,
    pub min_scene_word_count: Option<i64>,
    pub books: BTreeMap<i32, ManuscriptBook>,
}

#[derive(Default)]
pub(crate) struct ManuscriptBook {
    pub title: Option<String>,
    pub chapters: BTreeMap<i32, ManuscriptChapter>,
}

#[derive(Default)]
pub(crate) struct ManuscriptChapter {
    pub title: Option<String>,
    pub scenes: Vec<Scene>,
    pub planned_slots: Vec<i32>,
}

impl Repository {
    /// Read the publishing scope once so validation and rendering use identical prose.
    pub(crate) async fn manuscript_snapshot(
        &self,
        project_id: &str,
        book_number: Option<i32>,
        start_chapter: Option<i32>,
        end_chapter: Option<i32>,
    ) -> Result<ManuscriptSnapshot> {
        let project_id = project_id.to_owned();
        self.pool()
            .read(move |conn| {
                let snapshot = conn.savepoint()?;
                Ok(load_manuscript(
                    &snapshot,
                    &project_id,
                    book_number,
                    start_chapter,
                    end_chapter,
                ))
            })
            .await?
    }
}

fn load_manuscript(
    conn: &rusqlite::Connection,
    project_id: &str,
    book_number: Option<i32>,
    start_chapter: Option<i32>,
    end_chapter: Option<i32>,
) -> Result<ManuscriptSnapshot> {
    let (project_name, min_scene_word_count, active_branch_id) = conn
        .query_row(
            "SELECT name, min_scene_word_count, active_branch_id FROM project WHERE id = ?1",
            [project_id],
            |row| Ok((row.get(0)?, row.get(1)?, row.get::<_, Option<String>>(2)?)),
        )
        .optional_inner()?
        .context("project not found")?;
    let branch_id: String = match active_branch_id {
        Some(id) => conn
            .query_row("SELECT id FROM bible_branch WHERE id = ?1", [&id], |row| {
                row.get(0)
            })
            .optional_inner()?
            .context("bible_branch not found")?,
        None => conn
            .query_row(
                "SELECT id FROM bible_branch WHERE project_id = ?1 AND name = 'main'",
                [project_id],
                |row| row.get(0),
            )
            .optional_inner()?
            .context("no main branch for project")?,
    };

    let mut books = conn
        .prepare_cached(
            "SELECT book_number, title FROM book
             WHERE project_id = ?1 AND (?2 IS NULL OR book_number = ?2)",
        )?
        .query_map(rusqlite::params![project_id, book_number], |row| {
            Ok((
                row.get(0)?,
                ManuscriptBook {
                    title: row.get(1)?,
                    ..Default::default()
                },
            ))
        })?
        .collect::<rusqlite::Result<BTreeMap<i32, ManuscriptBook>>>()?;

    let mut chapters = conn.prepare_cached(
        "SELECT b.book_number, c.chapter_number, c.title FROM chapter AS c
         JOIN book AS b ON b.id = c.book_id
         WHERE b.project_id = ?1 AND (?2 IS NULL OR b.book_number = ?2)
           AND (?3 IS NULL OR c.chapter_number >= ?3) AND (?4 IS NULL OR c.chapter_number <= ?4)",
    )?;
    for row in chapters.query_map(
        rusqlite::params![project_id, book_number, start_chapter, end_chapter],
        |row| Ok((row.get::<_, i32>(0)?, row.get(1)?, row.get(2)?)),
    )? {
        let (book, chapter, title) = row?;
        if let Some(book) = books.get_mut(&book) {
            book.chapters.insert(
                chapter,
                ManuscriptChapter {
                    title,
                    ..Default::default()
                },
            );
        }
    }

    let mut scenes = conn.prepare_cached(&format!(
        "SELECT {SCENE_COLUMNS} FROM scene
         WHERE project_id = ?1 AND branch_id = ?2 AND (?3 IS NULL OR book_number = ?3)
           AND (?4 IS NULL OR chapter_number >= ?4) AND (?5 IS NULL OR chapter_number <= ?5)
         ORDER BY book_number, chapter_number, scene_order"
    ))?;
    for row in scenes.query_map(
        rusqlite::params![
            project_id,
            &branch_id,
            book_number,
            start_chapter,
            end_chapter
        ],
        |row| Scene::try_from(row),
    )? {
        let scene = row?;
        if let Some(chapter) = books
            .get_mut(&scene.book_number)
            .and_then(|book| book.chapters.get_mut(&scene.chapter_number))
        {
            chapter.scenes.push(scene);
        }
    }

    // The nearest branch plan owns the entire chapter spine, including an empty override.
    let mut plans_by_chapter = BTreeMap::new();
    let mut plans = conn.prepare_cached(
        "SELECT book_number, chapter_number, scenes FROM chapter_plan
         WHERE project_id = ?1 AND branch_id = ?2 AND (?3 IS NULL OR book_number = ?3)
           AND (?4 IS NULL OR chapter_number >= ?4) AND (?5 IS NULL OR chapter_number <= ?5)",
    )?;
    for candidate in resolve_branch_lineage_in_conn(conn, Some(project_id), &branch_id)? {
        for row in plans.query_map(
            rusqlite::params![
                project_id,
                candidate,
                book_number,
                start_chapter,
                end_chapter
            ],
            |row| {
                Ok((
                    (row.get::<_, i32>(0)?, row.get::<_, i32>(1)?),
                    crate::sqlite::row::json::<Vec<StoredPlannedScene>>(row, 2)?,
                ))
            },
        )? {
            let (position, planned) = row?;
            plans_by_chapter.entry(position).or_insert(planned);
        }
    }
    for ((book, chapter), planned) in plans_by_chapter {
        if !planned.is_empty() {
            books
                .entry(book)
                .or_default()
                .chapters
                .entry(chapter)
                .or_default()
                .planned_slots = planned.into_iter().map(|scene| scene.scene_order).collect();
        }
    }

    Ok(ManuscriptSnapshot {
        project_name,
        min_scene_word_count,
        books,
    })
}

impl Repository {
    // =========================================================================
    // Generic JSON-row dumps (used by export_bible / save_point snapshots)
    //
    // Walks an arbitrary table via `SELECT *` and converts each row to a JSON
    // object keyed by column name. Values follow rusqlite's `ValueRef`
    // taxonomy:
    //
    //   NULL    -> Value::Null
    //   INTEGER -> Value::Number (i64)
    //   REAL    -> Value::Number (f64; non-finite becomes Value::Null)
    //   TEXT    -> Value::String, with a heuristic to re-parse JSON-shaped
    //              text (objects "{...}" / arrays "[...]") when the column
    //              name suggests a JSON payload (see `looks_like_json_column`).
    //   BLOB    -> base64-encoded Value::String prefixed with "base64:".
    //
    // This deliberately does not piggy-back on the typed record TryFrom impls
    // because (a) ~59 record types would need `#[derive(Serialize)]` to mirror
    // the SurrealDB JSON shape, and (b) the SurrealDB reference reaches for
    // raw `db().select() / db().query()` which is itself shapeless — so the
    // export format is documented as "schema-by-name JSON" either way.
    // =========================================================================

    /// Dump every row of `table` where `project_id = ?` as a list of JSON
    /// objects. Columns are emitted under their schema names. Used by
    /// `export_bible` and save-point snapshots; the table name is validated
    /// against a fixed allowlist by the caller (`build_project_export_payload`),
    /// which is the only safe entry point for this primitive.
    pub async fn dump_project_table(&self, table: &str, project_id: &str) -> Result<Vec<Value>> {
        ensure_safe_export_identifier(table)?;
        let project_id = project_id.to_string();
        let sql = format!("SELECT * FROM {table} WHERE project_id = ?1");
        self.inner
            .pool
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let column_names: Vec<String> =
                    stmt.column_names().iter().map(|s| s.to_string()).collect();
                let rows = stmt
                    .query_map([&project_id], move |row| {
                        Ok(row_to_json_value(row, &column_names))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.into_iter().collect::<rusqlite::Result<Vec<Value>>>()
            })
            .await
    }

    /// Dump every row of `table` filtered by an arbitrary single-column WHERE
    /// `{column} = ?` clause. Used for join-table exports (e.g. `relates_to`
    /// keyed by branch_id) where the row itself has no `project_id` column.
    pub async fn dump_table_by_column(
        &self,
        table: &str,
        column: &str,
        value: &str,
    ) -> Result<Vec<Value>> {
        ensure_safe_export_identifier(table)?;
        ensure_safe_export_identifier(column)?;
        let value = value.to_string();
        let sql = format!("SELECT * FROM {table} WHERE {column} = ?1");
        self.inner
            .pool
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let column_names: Vec<String> =
                    stmt.column_names().iter().map(|s| s.to_string()).collect();
                let rows = stmt
                    .query_map([&value], move |row| {
                        Ok(row_to_json_value(row, &column_names))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.into_iter().collect::<rusqlite::Result<Vec<Value>>>()
            })
            .await
    }

    /// Dump every row of `table` where `{column} IN (...)`. Used to follow
    /// FK chains during export (e.g. `import_source_document` keyed by a set
    /// of `session_id` values gathered from `import_session`).
    pub async fn dump_table_by_column_in(
        &self,
        table: &str,
        column: &str,
        values: &[String],
    ) -> Result<Vec<Value>> {
        ensure_safe_export_identifier(table)?;
        ensure_safe_export_identifier(column)?;
        if values.is_empty() {
            return Ok(Vec::new());
        }
        let placeholders = (0..values.len())
            .map(|i| format!("?{}", i + 1))
            .collect::<Vec<_>>()
            .join(", ");
        let sql = format!("SELECT * FROM {table} WHERE {column} IN ({placeholders})");
        let owned: Vec<String> = values.to_vec();
        self.inner
            .pool
            .read(move |conn| {
                let mut stmt = conn.prepare(&sql)?;
                let column_names: Vec<String> =
                    stmt.column_names().iter().map(|s| s.to_string()).collect();
                let params: Vec<&dyn rusqlite::ToSql> =
                    owned.iter().map(|s| s as &dyn rusqlite::ToSql).collect();
                let rows = stmt
                    .query_map(rusqlite::params_from_iter(params.iter()), move |row| {
                        Ok(row_to_json_value(row, &column_names))
                    })?
                    .collect::<rusqlite::Result<Vec<_>>>()?;
                rows.into_iter().collect::<rusqlite::Result<Vec<Value>>>()
            })
            .await
    }
}
