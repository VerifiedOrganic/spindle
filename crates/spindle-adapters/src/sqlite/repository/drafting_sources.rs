use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet};

const MAX_RETAINED_VOICE_SOURCES: usize = 7;

pub(super) fn normalized_voice_text<'a>(
    text: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<String> {
    text.into_iter()
        .map(|value| value.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|value| !value.is_empty())
        .collect()
}

pub(super) fn retains_voice_text(previous: &BTreeSet<String>, edited: &BTreeSet<String>) -> bool {
    fn contains_cue(longer: &str, shorter: &str) -> bool {
        // Short phrases need a sentence boundary as evidence. A common
        // word inside another cue does not carry the previous source.
        let substantial_phrase = shorter.split(' ').take(3).count() == 3 && shorter.len() >= 16;
        let word_char = |ch: char| ch.is_alphanumeric() || ch == '_';
        let sentence_end = |text: &str| text.ends_with(['.', '!', '?', '。', '！', '？', '…']);
        longer.match_indices(shorter).any(|(at, cue)| {
            let prefix = &longer[..at];
            let suffix = &longer[at + cue.len()..];
            let starts_with_word = cue.chars().next().is_some_and(word_char);
            let ends_with_word = cue.chars().next_back().is_some_and(word_char);
            let words_separated = (!starts_with_word
                || !prefix.chars().next_back().is_some_and(word_char))
                && (!ends_with_word || !suffix.chars().next().is_some_and(word_char));
            words_separated
                && (substantial_phrase
                    || (sentence_end(cue)
                        && (prefix.trim_end().is_empty() || sentence_end(prefix.trim_end()))))
        })
    }

    !previous.is_disjoint(edited)
        || previous.iter().any(|old| {
            edited.iter().any(|new| {
                let (longer, shorter) = if old.len() > new.len() {
                    (old, new)
                } else {
                    (new, old)
                };
                longer.len() > shorter.len() && contains_cue(longer, shorter)
            })
        })
}

/// Source revision recorded with the cue at write time. A missing revision is
/// a legacy link, whose source rating must be checked conservatively.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DraftingCueSource {
    pub scene_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<DraftingCueRevision>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    retained: Vec<RetainedCueSource>,
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    unresolved: bool,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
struct RetainedCueSource {
    scene_id: String,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    revision: Option<DraftingCueRevision>,
}

impl DraftingCueSource {
    fn new(scene_id: String, revision: Option<DraftingCueRevision>) -> Self {
        Self {
            scene_id,
            revision,
            retained: Vec::new(),
            unresolved: false,
        }
    }

    pub(super) fn from_previous(scene_id: Option<&str>, recorded: Option<Self>) -> Option<Self> {
        recorded.or_else(|| scene_id.map(|id| Self::new(id.to_owned(), None)))
    }

    pub(super) fn retain(&mut self, previous: Self) {
        let prior = RetainedCueSource {
            scene_id: previous.scene_id,
            revision: previous.revision,
        };
        for source in previous.retained.into_iter().chain(std::iter::once(prior)) {
            if (source.scene_id != self.scene_id || source.revision != self.revision)
                && !self.retained.contains(&source)
            {
                self.retained.push(source);
            }
        }
        self.unresolved |= previous.unresolved || self.retained.len() > MAX_RETAINED_VOICE_SOURCES;
        if self.unresolved {
            self.retained.clear();
        }
    }

    pub(super) fn withheld(existing: Option<Self>, scene_id: Option<String>) -> Self {
        let mut source = existing.unwrap_or_else(|| Self::new(scene_id.unwrap_or_default(), None));
        source.unresolved = true;
        source
    }

    pub(crate) fn all_sources_clear(
        &self,
        mut clears: impl FnMut(&str, Option<&DraftingCueRevision>) -> bool,
    ) -> bool {
        !self.unresolved
            && clears(&self.scene_id, self.revision.as_ref())
            && self
                .retained
                .iter()
                .all(|source| clears(&source.scene_id, source.revision.as_ref()))
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct DraftingCueRevision {
    pub number: i32,
    pub fingerprint: String,
    pub rating: String,
    pub position: (i32, i32, i32),
}

pub(super) fn drafting_cue_source_in_conn(
    conn: &rusqlite::Connection,
    scene_id: Option<&str>,
) -> Result<Option<DraftingCueSource>> {
    let Some(scene_id) = scene_id else {
        return Ok(None);
    };
    let sql = format!("SELECT {SCENE_COLUMNS} FROM scene WHERE id = ?1");
    let scene = conn
        .query_row(&sql, [scene_id], |row| Scene::try_from(row))
        .optional_inner()?;
    let revision = scene
        .as_ref()
        .map(|scene| -> Result<DraftingCueRevision> {
            let latest: Option<i32> = conn.query_row(
                "SELECT MAX(version_number) FROM scene_version                  WHERE scene_id = ?1 AND project_id = ?2 AND branch_id = ?3",
                rusqlite::params![scene_id, &scene.project_id, &scene.branch_id],
                |row| row.get(0),
            )?;
            Ok(DraftingCueRevision {
                number: latest.unwrap_or_default().saturating_add(1),
                fingerprint: Repository::scene_revision_fingerprint(scene),
                rating: scene.content_rating.clone(),
                position: (scene.book_number, scene.chapter_number, scene.scene_order),
            })
        })
        .transpose()?;
    Ok(Some(DraftingCueSource::new(scene_id.to_owned(), revision)))
}

pub(super) fn drafting_cue_source_json_in_conn(
    conn: &rusqlite::Connection,
    scene_id: Option<&str>,
) -> Result<Option<String>> {
    drafting_cue_source_in_conn(conn, scene_id)?
        .map(|source| serde_json::to_string(&source))
        .transpose()
        .map_err(Into::into)
}

pub(super) fn voice_cue_source_json_in_conn(
    conn: &rusqlite::Connection,
    scene_id: Option<&str>,
    prior: Option<DraftingCueSource>,
    bind_current: bool,
) -> Result<Option<String>> {
    voice_cue_source_in_conn(conn, scene_id, prior, bind_current)?
        .map(|source| serde_json::to_string(&source))
        .transpose()
        .map_err(Into::into)
}

pub(super) fn voice_cue_source_in_conn(
    conn: &rusqlite::Connection,
    scene_id: Option<&str>,
    prior: Option<DraftingCueSource>,
    bind_current: bool,
) -> Result<Option<DraftingCueSource>> {
    match prior {
        Some(prior) if bind_current => {
            // A partial edit can add evidence, but each retained source must
            // still clear before the mixed cue can reach a writer.
            if let Some(mut current) = drafting_cue_source_in_conn(conn, scene_id)? {
                current.retain(prior);
                Ok(Some(current))
            } else {
                Ok(Some(prior))
            }
        }
        Some(prior) => Ok(Some(prior)),
        None => drafting_cue_source_in_conn(conn, scene_id),
    }
}

impl Repository {
    /// Read history for scene IDs referenced by this project's drafting cues.
    /// Exact owner matching prevents a malformed history row from supplying a
    /// rating or material fingerprint to another scene.
    pub(crate) async fn list_drafting_cue_history(
        &self,
        project_id: &str,
    ) -> Result<BTreeMap<String, Vec<DraftingCueRevision>>> {
        let project_id = project_id.to_owned();
        self.inner.pool.read(move |conn| {
            let mut stmt = conn.prepare_cached(
                "WITH voice_sources(link, binding) AS (
                    SELECT established_in_scene_id, drafting_source FROM character_voice_profile
                    JOIN character ON character.id = character_id
                    WHERE character.project_id = ?1
                    UNION ALL
                    SELECT scene_id, drafting_source FROM voice_anchor WHERE project_id = ?1
                 ), source_ids(id) AS (
                    SELECT link FROM voice_sources WHERE link IS NOT NULL
                    UNION
                    SELECT json_extract(retained.value, '$.scene_id')
                    FROM voice_sources JOIN json_each(voice_sources.binding, '$.retained') AS retained
                    UNION
                    SELECT scene_id FROM character_state WHERE project_id = ?1 AND scene_id IS NOT NULL
                 )
                 SELECT v.scene_id, v.version_number, v.summary, v.full_text, v.content_rating, v.tone,
                        v.book_number, v.chapter_number, v.scene_order
                 FROM source_ids
                 JOIN scene_version AS v ON v.scene_id = source_ids.id
                 JOIN scene AS s ON s.id = v.scene_id AND s.project_id = v.project_id
                    AND s.branch_id = v.branch_id
                 WHERE v.project_id = ?1
                 ORDER BY v.scene_id, v.version_number",
            )?;
            let mut history = BTreeMap::<String, Vec<DraftingCueRevision>>::new();
            let mut rows = stmt.query([project_id])?;
            while let Some(row) = rows.next()? {
                let id = row::text(row, 0)?;
                let summary = row::text(row, 2)?;
                let full_text = row::text(row, 3)?;
                let rating = row::text(row, 4)?;
                let tone = row::opt_text(row, 5)?;
                history.entry(id).or_default().push(DraftingCueRevision {
                    number: row::int(row, 1)? as i32,
                    fingerprint: super::reviews::scene_material_fingerprint(
                        &summary, &full_text, &rating, tone.as_deref(),
                    ),
                    rating,
                    position: (
                        row::int(row, 6)? as i32,
                        row::int(row, 7)? as i32,
                        row::int(row, 8)? as i32,
                    ),
                });
            }
            Ok(history)
        }).await
    }
}
