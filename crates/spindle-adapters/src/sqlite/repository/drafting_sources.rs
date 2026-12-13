use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, BTreeSet, HashSet};

const MAX_RETAINED_VOICE_SOURCES: usize = 7;

pub(super) fn normalized_voice_text<'a>(
    text: impl IntoIterator<Item = &'a str>,
) -> BTreeSet<String> {
    text.into_iter()
        .map(|value| value.split_whitespace().collect::<Vec<_>>().join(" "))
        .filter(|value| !value.is_empty())
        .collect()
}

const SENTENCE_ENDS: &[char] = &['.', '!', '?', '。', '！', '？', '…'];
const SENTENCE_WRAPPERS: &[(char, char)] = &[
    ('"', '"'),
    ('\'', '\''),
    ('“', '”'),
    ('‘', '’'),
    ('«', '»'),
    ('‹', '›'),
    ('「', '」'),
    ('『', '』'),
    ('(', ')'),
    ('[', ']'),
];
const MIN_PHRASE_WORDS: usize = 3;
const MIN_PHRASE_BYTES: usize = 16;

fn voice_word_char(ch: char) -> bool {
    ch.is_alphanumeric() || ch == '_'
}

fn complete_voice_sentences(text: &str) -> impl Iterator<Item = &str> {
    let mut start = 0;
    text.char_indices()
        .filter_map(move |(at, ch)| {
            if !SENTENCE_ENDS.contains(&ch) {
                return None;
            }
            let end = at + ch.len_utf8();
            let suffix = &text[end..];
            let rest = suffix
                .trim_start_matches(|ch| SENTENCE_WRAPPERS.iter().any(|&(_, closer)| closer == ch));
            if rest.starts_with(SENTENCE_ENDS)
                || (!rest.is_empty()
                    && !rest.starts_with(char::is_whitespace)
                    && !matches!(ch, '。' | '！' | '？' | '…'))
            {
                return None;
            }

            let sentence = &text[start..end];
            start = text.len() - rest.len();
            let unwrapped = sentence.trim_start_matches(|ch: char| {
                ch.is_whitespace() || SENTENCE_WRAPPERS.iter().any(|&(opener, _)| opener == ch)
            });

            // A terminal inside paired quotes can complete a sentence even
            // when the quote follows an attribution in the surrounding text.
            let quoted = suffix.chars().next().and_then(|closing_char| {
                let &(opener, _) = SENTENCE_WRAPPERS
                    .iter()
                    .find(|&&(_, closer)| closer == closing_char)?;
                let (at, _) = sentence
                    .rmatch_indices(opener)
                    .find(|&(at, _)| !sentence[..at].ends_with(voice_word_char))?;
                Some(sentence[at + opener.len_utf8()..].trim_start())
            });
            Some(std::iter::once(unwrapped).chain(quoted))
        })
        .flatten()
        .filter(|sentence| sentence.chars().any(voice_word_char))
}

fn substantial_voice_phrases(text: &str) -> impl Iterator<Item = &str> {
    let mut words = Vec::new();
    let mut start = None;
    let mut end = 0;
    for (at, ch) in text.char_indices() {
        if voice_word_char(ch) {
            start.get_or_insert(at);
            end = at + ch.len_utf8();
        } else if !matches!(ch, '\'' | '’' | '-')
            && let Some(start) = start.take()
        {
            words.push((start, end));
        }
    }
    if let Some(start) = start {
        words.push((start, end));
    }

    // Pick the shortest qualifying span at each word. Any longer shared
    // span contains one of these, so each start needs only bounded lookahead.
    let extra_words = MIN_PHRASE_WORDS - 1;
    (0..words.len().saturating_sub(extra_words)).filter_map(move |index| {
        let (start, _) = words[index];
        let &(_, end) = words[index + extra_words..]
            .iter()
            .find(|&&(_, end)| end - start >= MIN_PHRASE_BYTES)?;
        Some(&text[start..end])
    })
}

fn voice_fragments(text: &str) -> impl Iterator<Item = &str> {
    complete_voice_sentences(text).chain(substantial_voice_phrases(text))
}

pub(super) fn retains_voice_text(previous: &BTreeSet<String>, edited: &BTreeSet<String>) -> bool {
    if !previous.is_disjoint(edited) {
        return true;
    }
    if previous.is_empty() || edited.is_empty() {
        return false;
    }

    // The inputs already normalize whitespace. Index borrowed slices from
    // one version so we compare both directions without scanning every pair
    // of cues. Fragments preserve case and interior punctuation.
    let previous: HashSet<_> = previous
        .iter()
        .flat_map(|text| voice_fragments(text))
        .collect();
    edited
        .iter()
        .flat_map(|text| voice_fragments(text))
        .any(|fragment| previous.contains(fragment))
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
    // A merge verifies the source revision before attaching the state to the
    // accepted scene's identity. That target revision proves placement, while
    // this rating is still the one under which the state was authored.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) merged_state_rating: Option<String>,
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
            merged_state_rating: None,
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

pub(super) fn rehome_character_state_source_in_conn(
    conn: &rusqlite::Connection,
    source_id: &str,
    target_id: &str,
    position: (i32, i32, i32),
    prior: Option<&DraftingCueSource>,
) -> Result<Option<DraftingCueSource>> {
    if prior.is_some_and(|prior| {
        prior.scene_id != source_id || prior.unresolved || !prior.retained.is_empty()
    }) {
        return Ok(None);
    }
    let Some(live) = drafting_cue_source_in_conn(conn, Some(source_id))?
        .and_then(|source| source.revision)
        .filter(|live| live.position == position)
    else {
        return Ok(None);
    };
    let effective_rating = if let Some(bound) = prior.and_then(|prior| prior.revision.as_ref()) {
        if bound.position != position {
            return Ok(None);
        }
        if bound != &live {
            let archived = conn
                .query_row(
                    "SELECT v.summary, v.full_text, v.content_rating, v.tone
                 FROM scene_version v JOIN scene s ON s.id = v.scene_id
                 AND s.project_id = v.project_id AND s.branch_id = v.branch_id
                 WHERE v.scene_id = ?1 AND v.version_number = ?2
                   AND v.book_number = ?3 AND v.chapter_number = ?4 AND v.scene_order = ?5",
                    rusqlite::params![source_id, bound.number, position.0, position.1, position.2],
                    |row| {
                        let summary = row::text(row, 0)?;
                        let full_text = row::text(row, 1)?;
                        let rating = row::text(row, 2)?;
                        let tone = row::opt_text(row, 3)?;
                        Ok(rating == bound.rating
                            && super::reviews::scene_material_fingerprint(
                                &summary,
                                &full_text,
                                &rating,
                                tone.as_deref(),
                            ) == bound.fingerprint)
                    },
                )
                .optional_inner()?;
            if archived != Some(true) {
                return Ok(None);
            }
        }
        prior
            .and_then(|prior| prior.merged_state_rating.clone())
            .unwrap_or_else(|| bound.rating.clone())
    } else {
        // Legacy links do not identify an authored revision. All observed
        // candidates must clear, so transfer their highest rating.
        conn.query_row(
            "SELECT rating FROM (
                SELECT content_rating AS rating FROM scene WHERE id = ?1
                UNION ALL
                SELECT v.content_rating FROM scene_version v JOIN scene s ON s.id = v.scene_id
                AND s.project_id = v.project_id AND s.branch_id = v.branch_id WHERE v.scene_id = ?1
             ) ORDER BY CASE rating WHEN 'Explicit' THEN 3 WHEN 'Mature' THEN 2 WHEN 'Teen' THEN 1 ELSE 0 END DESC LIMIT 1",
            [source_id],
            |row| row::text(row, 0),
        )?
    };
    let accepted = drafting_cue_source_in_conn(conn, Some(target_id))?;
    Ok(accepted
        .filter(|source| {
            source
                .revision
                .as_ref()
                .is_some_and(|revision| revision.position == position)
        })
        .map(|mut source| {
            source.merged_state_rating = Some(effective_rating);
            source
        }))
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
