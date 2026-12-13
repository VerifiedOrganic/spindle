use super::*;

#[derive(serde::Serialize)]
pub(in crate::sqlite) struct BookReviewReceipt {
    pub current: Option<VerifiedBookReviewReceipt>,
    record_digest: String,
}

#[derive(serde::Serialize)]
pub(in crate::sqlite) struct VerifiedBookReviewReceipt {
    pub id: String,
    pub source_hash: String,
}

impl SqliteSpindleService {
    /// Project reader provenance into the book scan's existing SQLite read
    /// snapshot. Compute the cumulative input fingerprints once for the book.
    pub(in crate::sqlite) async fn book_review_reader_receipts(
        &self,
        project_id: &str,
        branch_id: &str,
        book_number: i32,
        chapter_number: i32,
    ) -> Result<BTreeMap<i32, BookReviewReceipt>> {
        let model_signature = reader_model_signature(self)?;
        let input = ReadEpisodeInput {
            project_id: project_id.to_owned(),
            branch_id: Some(branch_id.to_owned()),
            book_number,
            chapter_number,
            force: false,
        };
        self.repository()
            .pool()
            .read(move |conn| Ok(read_receipts(conn, &input, &model_signature)))
            .await?
    }
}

fn read_receipts(
    conn: &rusqlite::Connection,
    input: &ReadEpisodeInput,
    model_signature: &str,
) -> Result<BTreeMap<i32, BookReviewReceipt>> {
    let mut statement = conn.prepare(&format!(
        "SELECT id, chapter_number, payload FROM reader_memory
         WHERE project_id = ?1 AND branch_id = ?2 AND {READER_CACHE_CURSOR}
           AND book_number = ?3 AND chapter_number <= ?4
         ORDER BY chapter_number",
    ))?;
    let mut rows = statement.query(rusqlite::params![
        input.project_id,
        input.branch_id,
        input.book_number,
        input.chapter_number,
    ])?;
    let mut receipts = BTreeMap::new();
    let Some(mut row) = rows.next()? else {
        return Ok(receipts);
    };
    let source = reader_source(conn, input, model_signature)?;
    loop {
        let id = row.get::<_, String>(0)?;
        let chapter_number = row.get::<_, i32>(1)?;
        let payload = row.get_ref(2)?.as_str()?;
        let position = (input.book_number, chapter_number);
        let current_key = format!("{}:{chapter_number}", input.book_number);
        let parsed = serde_json::from_str::<ReaderMemoryRecord>(payload).ok();
        let current = parsed.filter(|record| {
            record.outcome.status == "read"
                && record.chapters_read.contains(&current_key)
                && reader_memory_matches(
                    record,
                    &id,
                    position,
                    &input.project_id,
                    &source.branch_id,
                    &source.hashes,
                    &source.chapter_ratings,
                )
        });
        receipts.insert(
            chapter_number,
            BookReviewReceipt {
                current: current.map(|record| VerifiedBookReviewReceipt {
                    id: record.id,
                    source_hash: record.source_hash,
                }),
                record_digest: format!(
                    "{:x}",
                    sha2::Sha256::digest(serde_json::to_vec(&(&id, payload))?)
                ),
            },
        );
        match rows.next()? {
            Some(next) => row = next,
            None => break,
        }
    }
    Ok(receipts)
}
