use super::*;
use spindle_core::models::{ContentRating, VoiceAnchor, VoiceAnchorKind};
use std::collections::HashSet;
use std::str::FromStr;

const VOICE_ANCHOR_COLUMNS: &str = "id, project_id, branch_id, kind, character_id, scene_id, content_rating, excerpt, note, source_sha256, pinned, archived_at, created_at, updated_at";

fn parse_content_rating(raw: &str, idx: usize) -> rusqlite::Result<ContentRating> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "general" => Ok(ContentRating::General),
        "teen" => Ok(ContentRating::Teen),
        "mature" => Ok(ContentRating::Mature),
        "explicit" => Ok(ContentRating::Explicit),
        other => Err(rusqlite::Error::FromSqlConversionFailure(
            idx,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(
                std::io::ErrorKind::InvalidData,
                format!("unknown voice_anchor content_rating '{other}'"),
            )),
        )),
    }
}

fn parse_voice_anchor_row(r: &rusqlite::Row<'_>) -> rusqlite::Result<VoiceAnchor> {
    let kind_raw = row::text(r, 3)?;
    let kind = VoiceAnchorKind::from_str(&kind_raw).map_err(|err| {
        rusqlite::Error::FromSqlConversionFailure(
            3,
            rusqlite::types::Type::Text,
            Box::new(std::io::Error::new(std::io::ErrorKind::InvalidData, err)),
        )
    })?;
    let rating_raw = row::text(r, 6)?;
    let content_rating = parse_content_rating(&rating_raw, 6)?;
    let archived_at = row::opt_time(r, 11)?;
    Ok(VoiceAnchor {
        id: row::text(r, 0)?,
        project_id: row::text(r, 1)?,
        branch_id: row::text(r, 2)?,
        kind,
        character_id: row::opt_text(r, 4)?,
        scene_id: row::opt_text(r, 5)?,
        content_rating,
        excerpt: row::text(r, 7)?,
        note: row::opt_text(r, 8)?,
        source_sha256: row::text(r, 9)?,
        pinned: row::boolean(r, 10)?,
        archived: archived_at.is_some(),
        created_at: row::time(r, 12)?,
        updated_at: row::time(r, 13)?,
    })
}

impl Repository {
    pub async fn insert_voice_anchor(&self, anchor: &VoiceAnchor) -> Result<VoiceAnchor> {
        let anchor = anchor.clone();
        let id = anchor.id.clone();
        let project_id = anchor.project_id.clone();
        self.inner
            .pool
            .write(move |conn| {
                let archived_at = anchor
                    .archived
                    .then(|| timestamp_to_micros(anchor.updated_at));
                conn.execute(
                    "INSERT INTO voice_anchor (id, project_id, branch_id, kind, character_id, \
                     scene_id, content_rating, excerpt, note, source_sha256, pinned, archived_at, \
                     created_at, updated_at) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14)",
                    rusqlite::params![
                        &anchor.id,
                        &anchor.project_id,
                        &anchor.branch_id,
                        anchor.kind.as_str(),
                        &anchor.character_id,
                        &anchor.scene_id,
                        anchor.content_rating.as_str(),
                        &anchor.excerpt,
                        &anchor.note,
                        &anchor.source_sha256,
                        if anchor.pinned { 1i64 } else { 0i64 },
                        archived_at,
                        timestamp_to_micros(anchor.created_at),
                        timestamp_to_micros(anchor.updated_at),
                    ],
                )?;
                Ok(())
            })
            .await?;
        self.get_voice_anchor(&project_id, &id)
            .await?
            .ok_or_else(|| anyhow!("voice anchor vanished after insert: {id}"))
    }

    pub async fn update_voice_anchor(&self, anchor: &VoiceAnchor) -> Result<VoiceAnchor> {
        let anchor = anchor.clone();
        let id = anchor.id.clone();
        let project_id = anchor.project_id.clone();
        let updated = self
            .inner
            .pool
            .write(move |conn| {
                let archived_at = anchor
                    .archived
                    .then(|| timestamp_to_micros(anchor.updated_at));
                let rows = conn.execute(
                    "UPDATE voice_anchor \
                     SET kind = ?1, character_id = ?2, scene_id = ?3, content_rating = ?4, \
                         excerpt = ?5, note = ?6, source_sha256 = ?7, pinned = ?8, \
                         archived_at = ?9, updated_at = ?10 \
                     WHERE id = ?11 AND project_id = ?12 AND branch_id = ?13",
                    rusqlite::params![
                        anchor.kind.as_str(),
                        &anchor.character_id,
                        &anchor.scene_id,
                        anchor.content_rating.as_str(),
                        &anchor.excerpt,
                        &anchor.note,
                        &anchor.source_sha256,
                        if anchor.pinned { 1i64 } else { 0i64 },
                        archived_at,
                        timestamp_to_micros(anchor.updated_at),
                        &anchor.id,
                        &anchor.project_id,
                        &anchor.branch_id,
                    ],
                )?;
                Ok(rows)
            })
            .await?;
        if updated == 0 {
            anyhow::bail!("voice anchor not found on target branch: {id}");
        }
        self.get_voice_anchor(&project_id, &id)
            .await?
            .ok_or_else(|| anyhow!("voice anchor vanished after update: {id}"))
    }

    pub async fn get_voice_anchor(
        &self,
        project_id: &str,
        anchor_id: &str,
    ) -> Result<Option<VoiceAnchor>> {
        let project_id = project_id.to_string();
        let anchor_id = anchor_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let sql = format!(
                    "SELECT {VOICE_ANCHOR_COLUMNS} FROM voice_anchor \
                     WHERE id = ?1 AND project_id = ?2"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                stmt.query_row(
                    rusqlite::params![&anchor_id, &project_id],
                    parse_voice_anchor_row,
                )
                .optional_inner()
            })
            .await
    }

    pub async fn list_voice_anchors_by_project_and_branch(
        &self,
        project_id: &str,
        branch_id: &str,
        include_archived: bool,
    ) -> Result<Vec<VoiceAnchor>> {
        let project_id = project_id.to_string();
        let branch_id = branch_id.to_string();
        self.inner
            .pool
            .read(move |conn| {
                let chain = resolve_branch_lineage_in_conn(conn, Some(&project_id), &branch_id)?;
                let sql = format!(
                    "SELECT {VOICE_ANCHOR_COLUMNS} FROM voice_anchor \
                     WHERE project_id = ?1 AND branch_id = ?2 \
                     ORDER BY pinned DESC, updated_at DESC, id ASC"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut seen_ids = HashSet::new();
                let mut seen_natural_keys = HashSet::new();
                let mut out = Vec::new();
                for candidate_branch_id in &chain {
                    let rows = stmt
                        .query_map(
                            rusqlite::params![&project_id, candidate_branch_id],
                            parse_voice_anchor_row,
                        )?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let mut branch_ids = Vec::new();
                    let mut branch_natural_keys = Vec::new();
                    for row in rows {
                        let natural_key = (
                            row.kind,
                            row.character_id.clone(),
                            row.source_sha256.clone(),
                        );
                        if !seen_ids.contains(&row.id) && !seen_natural_keys.contains(&natural_key)
                        {
                            branch_ids.push(row.id.clone());
                            branch_natural_keys.push(natural_key);
                            if include_archived || !row.archived {
                                out.push(row);
                            }
                        }
                    }
                    seen_ids.extend(branch_ids);
                    seen_natural_keys.extend(branch_natural_keys);
                }
                out.sort_by(|a, b| {
                    b.pinned
                        .cmp(&a.pinned)
                        .then_with(|| b.updated_at.cmp(&a.updated_at))
                        .then_with(|| a.id.cmp(&b.id))
                });
                Ok(out)
            })
            .await
    }
}
