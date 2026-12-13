use super::drafting_sources::{
    normalized_voice_text, retains_voice_text, voice_cue_source_in_conn,
};
use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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

const MAX_EXACT_REPLAY_REVISIONS: usize = 16;
const REPLAY_FILTER_WORDS: usize = 32;
type TextFingerprint = [u8; 16];
type ReplayFilter = [u64; REPLAY_FILTER_WORDS];

#[derive(Debug, PartialEq, Eq, Deserialize, Serialize)]
struct PriorVoiceText {
    fingerprints: Vec<TextFingerprint>,
    rating: ContentRating,
    source: Option<DraftingCueSource>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    withheld: bool,
}

#[derive(Default, Deserialize, Serialize)]
struct AnchorReplayHistory {
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    exact: Vec<PriorVoiceText>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    overflow: Option<ReplayFilter>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    withheld: bool,
}

impl AnchorReplayHistory {
    fn is_empty(&self) -> bool {
        self.exact.is_empty() && self.overflow.is_none() && !self.withheld
    }

    fn remember(&mut self, text: PriorVoiceText) {
        if text.fingerprints.is_empty()
            || (text.rating == ContentRating::General && text.source.is_none() && !text.withheld)
            || self.exact.contains(&text)
        {
            return;
        }
        self.exact.push(text);
        if self.exact.len() > MAX_EXACT_REPLAY_REVISIONS {
            // Keep membership even after dropping the exact binding. A
            // match to this filter can withhold a cue, never clear one.
            let expired = self.exact.remove(0);
            let overflow = self.overflow.get_or_insert([0; REPLAY_FILTER_WORDS]);
            for (word, mask) in expired.fingerprints.iter().flat_map(replay_filter_slots) {
                overflow[word] |= mask;
            }
        }
    }

    fn apply(
        &self,
        fingerprints: &[TextFingerprint],
        rating: &mut ContentRating,
        source: &mut Option<DraftingCueSource>,
    ) -> bool {
        let mut withheld = self.overflow.as_ref().is_some_and(|filter| {
            fingerprints.iter().any(|fingerprint| {
                replay_filter_slots(fingerprint).all(|(word, mask)| filter[word] & mask != 0)
            })
        });
        for prior in &self.exact {
            if fingerprints
                .iter()
                .any(|digest| prior.fingerprints.contains(digest))
            {
                keep_voice_rating(rating, &prior.rating);
                if let Some(old_source) = prior.source.clone() {
                    match source {
                        Some(current) => current.retain(old_source),
                        None => *source = Some(old_source),
                    }
                }
                withheld |= prior.withheld;
            }
        }
        withheld
    }
}

fn fingerprint_voice_text(text: &str) -> TextFingerprint {
    let mut fingerprint = [0; 16];
    fingerprint.copy_from_slice(&Sha256::digest(text)[..16]);
    fingerprint
}

fn replay_filter_slots(fingerprint: &TextFingerprint) -> impl Iterator<Item = (usize, u64)> + '_ {
    let (pairs, _) = fingerprint.as_chunks::<2>();
    pairs.iter().take(4).map(|&bytes| {
        let bit = usize::from(u16::from_be_bytes(bytes));
        (bit / 64 % REPLAY_FILTER_WORDS, 1 << (bit % 64))
    })
}

// Keep the scene binding flat so existing V77 rows and the scene-history
// query use the same scene_id and retained fields. A scene-independent
// record can still carry replay evidence after a full replacement.
#[derive(Deserialize, Serialize)]
#[serde(untagged)]
enum VoiceAnchorEvidence {
    Linked {
        #[serde(flatten)]
        source: DraftingCueSource,
        #[serde(default, skip_serializing_if = "AnchorReplayHistory::is_empty")]
        anchor_replay: AnchorReplayHistory,
    },
    Independent(IndependentVoiceAnchorEvidence),
}

#[derive(Default, Deserialize, Serialize)]
#[serde(deny_unknown_fields)]
struct IndependentVoiceAnchorEvidence {
    #[serde(default, skip_serializing_if = "AnchorReplayHistory::is_empty")]
    anchor_replay: AnchorReplayHistory,
}

impl VoiceAnchorEvidence {
    fn into_parts(self) -> (Option<DraftingCueSource>, AnchorReplayHistory) {
        match self {
            Self::Linked {
                source,
                anchor_replay,
            } => (Some(source), anchor_replay),
            Self::Independent(evidence) => (None, evidence.anchor_replay),
        }
    }

    fn encode(
        source: Option<DraftingCueSource>,
        anchor_replay: AnchorReplayHistory,
    ) -> Result<Option<String>> {
        let evidence = match source {
            Some(source) => Self::Linked {
                source,
                anchor_replay,
            },
            None if anchor_replay.is_empty() => return Ok(None),
            None => Self::Independent(IndependentVoiceAnchorEvidence { anchor_replay }),
        };
        Ok(Some(serde_json::to_string(&evidence)?))
    }
}

fn keep_voice_rating(rating: &mut ContentRating, floor: &ContentRating) {
    if Repository::voice_anchor_rating_rank(floor) > Repository::voice_anchor_rating_rank(rating) {
        *rating = floor.clone();
    }
}

fn voice_anchor_evidence_for_write(
    conn: &rusqlite::Connection,
    anchor: &mut VoiceAnchor,
    previous_id: Option<&str>,
) -> Result<Option<String>> {
    let scene_id = anchor.scene_id.as_deref();
    let Some(id) = previous_id else {
        return super::drafting_sources::drafting_cue_source_json_in_conn(conn, scene_id);
    };
    let (previous, evidence): (VoiceAnchor, Option<VoiceAnchorEvidence>) = conn.query_row(
        &format!("SELECT {VOICE_ANCHOR_COLUMNS}, drafting_source FROM voice_anchor WHERE id = ?1 AND project_id = ?2"),
        rusqlite::params![id, &anchor.project_id],
        |row| Ok((parse_voice_anchor_row(row)?, row::opt_json(row, 14)?)),
    )?;
    let (recorded, mut history) = evidence
        .map(VoiceAnchorEvidence::into_parts)
        .unwrap_or_default();
    let previous_scene = previous.scene_id.as_deref();
    let prior = DraftingCueSource::from_previous(previous_scene, recorded);
    let previous_text = normalized_voice_text(
        std::iter::once(previous.excerpt.as_str()).chain(previous.note.as_deref()),
    );
    let edited_text = normalized_voice_text(
        std::iter::once(anchor.excerpt.as_str()).chain(anchor.note.as_deref()),
    );
    let retains_text = retains_voice_text(&previous_text, &edited_text);
    if retains_text {
        keep_voice_rating(&mut anchor.content_rating, &previous.content_rating);
    }
    let mut source = voice_cue_source_in_conn(
        conn,
        scene_id,
        if retains_text { prior.clone() } else { None },
        scene_id != previous_scene || !edited_text.is_subset(&previous_text),
    )?;

    let fingerprints: Vec<_> = edited_text
        .iter()
        .map(|text| fingerprint_voice_text(text))
        .collect();
    let replay_withheld = history.apply(&fingerprints, &mut anchor.content_rating, &mut source);
    let previous_withheld = history.withheld;
    history.remember(PriorVoiceText {
        fingerprints: previous_text
            .difference(&edited_text)
            .map(|text| fingerprint_voice_text(text))
            .collect(),
        rating: previous.content_rating,
        source: prior,
        withheld: previous_withheld,
    });
    history.withheld = replay_withheld || (retains_text && previous_withheld);
    VoiceAnchorEvidence::encode(source, history)
}

impl Repository {
    pub(crate) fn voice_anchor_rating_rank(rating: &ContentRating) -> u8 {
        match rating {
            ContentRating::General => 0,
            ContentRating::Teen => 1,
            ContentRating::Mature => 2,
            ContentRating::Explicit => 3,
        }
    }

    pub async fn insert_voice_anchor(&self, anchor: &VoiceAnchor) -> Result<VoiceAnchor> {
        self.insert_voice_anchor_with_origin(anchor, None, None)
            .await
    }

    pub(crate) async fn insert_voice_anchor_with_origin(
        &self,
        anchor: &VoiceAnchor,
        origin: Option<String>,
        previous_id: Option<String>,
    ) -> Result<VoiceAnchor> {
        let mut anchor = anchor.clone();
        let id = anchor.id.clone();
        let project_id = anchor.project_id.clone();
        self.inner
            .pool
            .write(move |conn| {
                let tx = conn.savepoint()?;
                let drafting_source = voice_anchor_evidence_for_write(&tx, &mut anchor, previous_id.as_deref())
                    .map_err(|error| rusqlite::Error::ToSqlConversionFailure(error.into()))?;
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

    pub(crate) async fn update_voice_anchor(&self, anchor: &VoiceAnchor) -> Result<VoiceAnchor> {
        let mut anchor = anchor.clone();
        let id = anchor.id.clone();
        let project_id = anchor.project_id.clone();
        let updated = self
            .inner
            .pool
            .write(move |conn| {
                let tx = conn.savepoint()?;
                let previous_id = anchor.id.clone();
                let drafting_source =
                    voice_anchor_evidence_for_write(&tx, &mut anchor, Some(&previous_id))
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
                "SELECT id, drafting_source, scene_id FROM voice_anchor WHERE project_id = ?1 AND drafting_source IS NOT NULL",
            )?;
            let rows = stmt.query_map([project_id], |row| {
                Ok((row::text(row, 0)?, row::json::<VoiceAnchorEvidence>(row, 1)?, row::opt_text(row, 2)?))
            })?;
            let mut sources = std::collections::BTreeMap::new();
            for row in rows {
                let (id, evidence, scene_id) = row?;
                let (source, history) = evidence.into_parts();
                let source = if history.withheld {
                    Some(DraftingCueSource::withheld(source, scene_id))
                } else {
                    source
                };
                if let Some(source) = source {
                    sources.insert(id, source);
                }
            }
            Ok(sources)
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
