use spindle_adapters::sqlite::records::{SEARCH_EMBEDDING_COLUMNS, SearchEmbedding};

#[test]
fn decodes_the_original_thirteen_columns() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let sql = format!(
        "SELECT {SEARCH_EMBEDDING_COLUMNS} FROM (SELECT 'search_embedding:legacy' AS id,
         'project:legacy' AS project_id, NULL AS branch_id, 'character' AS entity_table,
         'character:legacy' AS entity_id, 'Keeper' AS title, 'Excerpt' AS excerpt,
         'Original content' AS content, 'token-hash-v1:64' AS generation_id,
         'token-hash-v1' AS embedding_version, 1 AS dimension, X'0000803F' AS embedding,
         1000000 AS updated_at)"
    );
    let row = db
        .query_row(&sql, [], |row| SearchEmbedding::try_from(row))
        .unwrap();
    assert_eq!(row.id, "search_embedding:legacy");
    assert_eq!(row.content, "Original content");
    assert_eq!(row.embedding, vec![1.0]);
    assert_eq!(row.updated_at.timestamp(), 1);
}

#[test]
fn decodes_a_downstream_thirteen_column_projection() {
    let db = rusqlite::Connection::open_in_memory().unwrap();
    let row = db
        .query_row(
            "SELECT 'search_embedding:legacy', 'project:legacy', 'bible_branch:legacy', 'character',
             'character:legacy', 'Keeper', 'Excerpt', 'Original content', 'token-hash-v1:64',
             'token-hash-v1', 1, X'0000803F', 1000000",
            [],
            |row| SearchEmbedding::try_from(row),
        )
        .unwrap();
    assert_eq!(row.branch_id.as_deref(), Some("bible_branch:legacy"));
    assert_eq!(row.embedding, vec![1.0]);
}

#[test]
fn downstream_callers_can_construct_and_exhaustively_match_embeddings() {
    let record = SearchEmbedding {
        id: "search_embedding:literal".into(),
        project_id: "project:legacy".into(),
        branch_id: None,
        entity_table: "character".into(),
        entity_id: "character:legacy".into(),
        title: "Keeper".into(),
        excerpt: "Excerpt".into(),
        content: "Original content".into(),
        generation_id: "token-hash-v1:64".into(),
        embedding_version: "token-hash-v1".into(),
        dimension: 1,
        embedding: vec![1.0],
        updated_at: chrono::DateTime::UNIX_EPOCH,
    };
    let SearchEmbedding {
        id,
        project_id: _,
        branch_id: _,
        entity_table: _,
        entity_id: _,
        title: _,
        excerpt: _,
        content: _,
        generation_id: _,
        embedding_version: _,
        dimension: _,
        embedding,
        updated_at: _,
    } = record;
    assert_eq!(id, "search_embedding:literal");
    assert_eq!(embedding, vec![1.0]);
}
