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

fn voice_anchor_source_for_write(
    conn: &rusqlite::Connection,
    anchor: &VoiceAnchor,
    preserve_from: Option<&str>,
    has_new_text: bool,
) -> Result<Option<String>> {
    let scene_id = anchor.scene_id.as_deref();
    let (prior, bind_current) = if let Some(id) = preserve_from {
        let (recorded, prior_scene_id): (Option<DraftingCueSource>, Option<String>) = conn.query_row(
            "SELECT drafting_source, scene_id FROM voice_anchor WHERE id = ?1 AND project_id = ?2",
            rusqlite::params![id, &anchor.project_id],
            |row| Ok((row::opt_json(row, 0)?, row.get(1)?)),
        )?;
        let prior_scene_id = prior_scene_id.as_deref();
        (
            DraftingCueSource::from_previous(prior_scene_id, recorded),
            scene_id != prior_scene_id || has_new_text,
        )
    } else {
        (None, true)
    };
    super::drafting_sources::voice_cue_source_json_in_conn(conn, scene_id, prior, bind_current)
}

impl Repository {
    pub async fn insert_voice_anchor(&self, anchor: &VoiceAnchor) -> Result<VoiceAnchor> {
        self.insert_voice_anchor_with_origin(anchor, None, None, true)
            .await
    }

    pub(crate) async fn insert_voice_anchor_with_origin(
        &self,
        anchor: &VoiceAnchor,
        origin: Option<String>,
        preserve_source_from: Option<String>,
        has_new_text: bool,
    ) -> Result<VoiceAnchor> {
        let anchor = anchor.clone();
        let id = anchor.id.clone();
        let project_id = anchor.project_id.clone();
        self.inner
            .pool
            .write(move |conn| {
                let tx = conn.savepoint()?;
                let drafting_source = voice_anchor_source_for_write(
                    &tx, &anchor, preserve_source_from.as_deref(), has_new_text,
                ).map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
                let archived_at = anchor
                    .archived
                    .then(|| timestamp_to_micros(anchor.updated_at));
                tx.execute(
                    "INSERT INTO voice_anchor (id, project_id, branch_id, kind, character_id, \
                     scene_id, content_rating, excerpt, note, source_sha256, pinned, archived_at, \
                     created_at, updated_at, origin_anchor_id, drafting_source) \
                     VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)",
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
                        origin,
                        drafting_source,
                    ],
                )?;
                tx.commit()?;
                Ok(())
            })
            .await?;
        self.get_voice_anchor(&project_id, &id)
            .await?
            .ok_or_else(|| anyhow!("voice anchor vanished after insert: {id}"))
    }

    pub(crate) async fn update_voice_anchor(
        &self,
        anchor: &VoiceAnchor,
        retains_text: bool,
        has_new_text: bool,
    ) -> Result<VoiceAnchor> {
        let anchor = anchor.clone();
        let id = anchor.id.clone();
        let project_id = anchor.project_id.clone();
        let updated = self
            .inner
            .pool
            .write(move |conn| {
                let tx = conn.savepoint()?;
                let drafting_source = voice_anchor_source_for_write(
                    &tx,
                    &anchor,
                    retains_text.then_some(anchor.id.as_str()),
                    has_new_text,
                )
                .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
                let archived_at = anchor
                    .archived
                    .then(|| timestamp_to_micros(anchor.updated_at));
                let rows = tx.execute(
                    "UPDATE voice_anchor \
                     SET kind = ?1, character_id = ?2, scene_id = ?3, content_rating = ?4, \
                         excerpt = ?5, note = ?6, source_sha256 = ?7, pinned = ?8, \
                         archived_at = ?9, updated_at = ?10, drafting_source = ?14 \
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
                        drafting_source,
                    ],
                )?;
                tx.commit()?;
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

    pub(crate) async fn list_voice_anchor_drafting_sources(
        &self,
        project_id: &str,
    ) -> Result<std::collections::BTreeMap<String, DraftingCueSource>> {
        let project_id = project_id.to_owned();
        self.inner.pool.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "SELECT id, drafting_source FROM voice_anchor WHERE project_id = ?1 AND drafting_source IS NOT NULL",
            )?;
            stmt.query_map([project_id], |row| Ok((row::text(row, 0)?, row::json(row, 1)?)))?
                .collect()
        }).await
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

    /// Locate an exact retry on the selected branch. Preserve ambiguous old
    /// duplicates, which must be edited explicitly by ID.
    pub(crate) async fn local_voice_anchor_id(
        &self,
        project: &str,
        branch: &str,
        kind: VoiceAnchorKind,
        character: Option<&str>,
        digest: &str,
    ) -> Result<Option<String>> {
        let (project, branch, character, digest) = (
            project.to_owned(),
            branch.to_owned(),
            character.map(str::to_owned),
            digest.to_owned(),
        );
        let ids = self
            .pool()
            .read(move |conn| {
                conn.prepare_cached(
                    "SELECT id FROM voice_anchor WHERE project_id = ?1 AND branch_id = ?2
                     AND kind = ?3 AND character_id IS ?4 AND source_sha256 = ?5 LIMIT 2",
                )?
                .query_map(
                    rusqlite::params![project, branch, kind.as_str(), character, digest],
                    |row| row.get::<_, String>(0),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()
            })
            .await?;
        anyhow::ensure!(
            ids.len() < 2,
            "multiple local voice samples match this excerpt; specify anchor_id"
        );
        Ok(ids.into_iter().next())
    }

    /// A caller may still have the original ID. Patch the nearest revision
    /// in its lineage so omitted fields retain the current branch's values.
    pub(crate) async fn voice_anchor_for_edit(
        &self,
        project: &str,
        branch: &str,
        requested: &str,
    ) -> Result<(VoiceAnchor, String)> {
        let (project, branch, requested) =
            (project.to_owned(), branch.to_owned(), requested.to_owned());
        let result = self
            .pool()
            .read(move |conn| {
                let chain = resolve_branch_lineage_in_conn(conn, Some(&project), &branch)?;
                let source = conn
                    .query_row(
                        "SELECT project_id, branch_id, COALESCE(origin_anchor_id, id)
                         FROM voice_anchor WHERE id = ?1",
                        [&requested],
                        |row| {
                            Ok((
                                row.get::<_, String>(0)?,
                                row.get::<_, String>(1)?,
                                row.get::<_, String>(2)?,
                            ))
                        },
                    )
                    .optional_inner()?;
                let origin = match source {
                    Some((owner_project, owner_branch, origin))
                        if owner_project == project && chain.contains(&owner_branch) =>
                    {
                        origin
                    }
                    Some(_) => return Ok(None),
                    // A parent rewind can remove the original row while a
                    // descendant still stores this exact origin.
                    None => requested,
                };
                let mut stmt = conn.prepare_cached(&format!(
                    "SELECT {VOICE_ANCHOR_COLUMNS} FROM voice_anchor
                     WHERE project_id = ?1 AND branch_id = ?2 AND COALESCE(origin_anchor_id, id) = ?3"
                ))?;
                for owner in chain {
                    if let Some(revision) = stmt
                        .query_row([&project, &owner, &origin], parse_voice_anchor_row)
                        .optional_inner()?
                    {
                        return Ok(Some((revision, origin)));
                    }
                }
                Ok(None)
            })
            .await?;
        result.context("voice anchor not found on the target branch or an ancestor")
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
                    "SELECT {VOICE_ANCHOR_COLUMNS}, COALESCE(origin_anchor_id, id) AS effective_origin FROM voice_anchor \
                     WHERE project_id = ?1 AND branch_id = ?2 \
                     ORDER BY pinned DESC, updated_at DESC, id ASC"
                );
                let mut stmt = conn.prepare_cached(&sql)?;
                let mut seen_origins = HashSet::new();
                let mut seen_natural_keys = HashSet::new();
                let mut out = Vec::new();
                for candidate_branch_id in &chain {
                    let rows = stmt
                        .query_map(
                            rusqlite::params![&project_id, candidate_branch_id],
                            |row| Ok((parse_voice_anchor_row(row)?, row.get::<_, String>("effective_origin")?)),
                        )?
                        .collect::<rusqlite::Result<Vec<_>>>()?;
                    let mut branch_natural_keys = Vec::new();
                    for (row, origin) in rows {
                        // Resolve ownership before archive, rating and kind filters.
                        // A hidden revision still shadows its ancestor.
                        if !seen_origins.insert(origin) {
                            continue;
                        }
                        let natural_key = (
                            row.kind,
                            row.character_id.clone(),
                            row.source_sha256.clone(),
                        );
                        if !seen_natural_keys.contains(&natural_key) {
                            branch_natural_keys.push(natural_key);
                            if include_archived || !row.archived {
                                out.push(row);
                            }
                        }
                    }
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
