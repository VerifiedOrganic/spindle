use super::*;
use serde::{Deserialize, Serialize};
use sha2::{Digest, Sha256};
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
const QUOTE_CONTINUATIONS: &[char] = &[',', ':', ';', '-', '–', '—'];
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
    let mut quote_end = 0;
    text.char_indices()
        .filter_map(move |(at, ch)| {
            if !SENTENCE_ENDS.contains(&ch) {
                return None;
            }
            let end = at + ch.len_utf8();
            let suffix = &text[end..];
            let rest = suffix
                .trim_start_matches(|ch| SENTENCE_WRAPPERS.iter().any(|&(_, closer)| closer == ch));
            let sentence_boundary = rest.is_empty()
                || rest.starts_with(char::is_whitespace)
                || matches!(ch, '。' | '！' | '？' | '…');
            if rest.starts_with(SENTENCE_ENDS)
                || (!sentence_boundary && !rest.starts_with(QUOTE_CONTINUATIONS))
            {
                return None;
            }

            // A terminal inside paired quotes can complete a sentence even
            // when punctuation continues the surrounding sentence. Advance
            // past each closer so later quotes search only new text.
            let quoted = suffix.chars().next().and_then(|closing_char| {
                let &(opener, _) = SENTENCE_WRAPPERS
                    .iter()
                    .find(|&&(_, closer)| closer == closing_char)?;
                let candidate = &text[start.max(quote_end)..end];
                quote_end = text.len() - rest.len();
                let (at, _) = candidate
                    .rmatch_indices(opener)
                    .find(|&(at, _)| !candidate[..at].ends_with(voice_word_char))?;
                Some(candidate[at + opener.len_utf8()..].trim_start())
            });
            let unwrapped = sentence_boundary.then(|| {
                let sentence = &text[start..end];
                start = text.len() - rest.len();
                sentence.trim_start_matches(|ch: char| {
                    ch.is_whitespace() || SENTENCE_WRAPPERS.iter().any(|&(opener, _)| opener == ch)
                })
            });
            Some(unwrapped.into_iter().chain(quoted))
        })
        .flatten()
        .filter(|sentence| sentence.chars().any(voice_word_char))
}

fn substantial_voice_phrases(text: &str) -> impl Iterator<Item = &str> {
    // A short, comma-delimited time expression can introduce unrelated
    // prose. Look for substantial phrases after it. Exact cue and sentence
    // evidence still use the full text.
    static TIME_LEAD_IN: std::sync::LazyLock<regex::Regex> = std::sync::LazyLock::new(|| {
        regex::Regex::new(concat!(
            r"(?i)^(?:after|at|before|by|during|for|in|on|since|until) ",
            r"(?:(?:a|an|brief|each|every|few|first|last|next|one|same|second|that|the|this|very) ){0,3}",
            r"(?:dawn|days?|dusk|evenings?|hours?|meantime|midnight|minutes?|moments?|mornings?|nights?|noon|times?|weeks?|years?),",
        ))
        .expect("static time lead-in pattern")
    });
    let text = TIME_LEAD_IN
        .find(text)
        .map_or(text, |lead_in| &text[lead_in.end()..]);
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

const MAX_STATE_OBSERVATIONS: usize = 64;

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ObservedStateField {
    EmotionalState,
    Goals,
    Status,
    Notes,
    SourceSummary,
}

impl ObservedStateField {
    pub(crate) fn authored(self, fields: AuthoredCharacterStateFields) -> bool {
        match self {
            Self::EmotionalState => fields.emotional_state,
            Self::Goals => fields.goals,
            Self::Status => fields.status,
            Self::Notes => fields.notes,
            Self::SourceSummary => fields.source_summary,
        }
    }

    pub(crate) fn fingerprint(value: &impl Serialize) -> serde_json::Result<String> {
        fn normalize(value: &mut Value) {
            match value {
                Value::Array(items) => items.iter_mut().for_each(normalize),
                Value::Object(items) => {
                    items.sort_keys();
                    items.values_mut().for_each(normalize);
                }
                // Signed zero compares equal in serde_json.
                Value::Number(number)
                    if number
                        .as_f64()
                        .is_some_and(|n| n == 0.0 && n.is_sign_negative()) =>
                {
                    *value = serde_json::json!(0.0);
                }
                _ => (),
            }
        }
        let mut value = serde_json::to_value(value)?;
        normalize(&mut value);
        Ok(format!("{:x}", Sha256::digest(serde_json::to_vec(&value)?)))
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StateObservation {
    written_at: i64,
    rowid: i64,
    scene_id: String,
    authored_scene_id: String,
    field: ObservedStateField,
    fingerprint: String,
    rating: Option<String>,
}

impl StateObservation {
    fn order(&self) -> (i64, i64) {
        (self.written_at, self.rowid)
    }
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StateReplayHistory {
    observations: Vec<StateObservation>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    truncated_at: Option<(i64, i64)>,
}

impl StateReplayHistory {
    pub(crate) fn is_empty(&self) -> bool {
        self.observations.is_empty() && self.truncated_at.is_none()
    }

    fn push(&mut self, observation: StateObservation) {
        if let Some(existing) = self.observations.iter_mut().find(|existing| {
            existing.scene_id == observation.scene_id
                && existing.authored_scene_id == observation.authored_scene_id
                && existing.field == observation.field
                && existing.fingerprint == observation.fingerprint
        }) {
            if observation.order() < existing.order() {
                *existing = observation;
            }
        } else if self.observations.len() == MAX_STATE_OBSERVATIONS {
            let order = observation.order();
            self.truncated_at = Some(
                self.truncated_at
                    .map_or(order, |previous| previous.min(order)),
            );
        } else {
            self.observations.push(observation);
        }
    }

    fn extend(&mut self, history: &Self) {
        for observation in &history.observations {
            self.push(observation.clone());
        }
        self.truncated_at = self
            .truncated_at
            .into_iter()
            .chain(history.truncated_at)
            .min();
    }

    pub(crate) fn replay_clearance(
        &self,
        state: &CharacterState,
        field: ObservedStateField,
        fingerprint: &str,
        clears: impl Fn(&str) -> bool,
    ) -> Option<((i64, i64), bool)> {
        let scene_id = state.scene_id.as_deref()?;
        // Save points restore the persisted time, but reinserted rows can
        // acquire new SQLite rowids. Use rowids only to break time ties.
        let state_order = (state.created_at.timestamp_micros(), state.rowid);
        let authored_scene_id = state
            .drafting_source
            .as_ref()
            .and_then(|source| source.authored_state_scene_id.as_deref());
        self.observations
            .iter()
            .filter(|observation| {
                observation.order() <= state_order
                    && observation.scene_id == scene_id
                    && authored_scene_id.is_none_or(|id| observation.authored_scene_id == id)
                    && observation.field == field
                    && observation.fingerprint == fingerprint
            })
            .map(|observation| {
                (
                    observation.order(),
                    observation.rating.as_deref().is_some_and(&clears),
                )
            })
            .chain(
                self.truncated_at
                    .filter(|order| *order <= state_order)
                    .map(|order| (order, false)),
            )
            .min()
    }

    fn rehome(&mut self, original: &str, accepted: &str) {
        for observation in &mut self.observations {
            if observation.scene_id == original {
                observation.scene_id = accepted.to_owned();
            }
        }
    }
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
    // A copied state's physical scene is the merge target. Its authorship
    // remains independent of observations native to that target identity.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) authored_state_scene_id: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub(crate) state_replay_history: Option<Box<StateReplayHistory>>,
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
            authored_state_scene_id: None,
            state_replay_history: None,
        }
    }

    pub(super) fn with_replaced_state_history(
        source: Option<Self>,
        scene_id: Option<&str>,
        mut history: StateReplayHistory,
    ) -> Option<Self> {
        if history.is_empty() {
            return source;
        }
        let mut source =
            source.unwrap_or_else(|| Self::new(scene_id.unwrap_or_default().into(), None));
        if let Some(source_history) = source.state_replay_history.as_deref() {
            history.extend(source_history);
        }
        source.state_replay_history = Some(Box::new(history));
        Some(source)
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

fn character_state_source_rating_in_conn(
    conn: &rusqlite::Connection,
    source_id: &str,
    position: (i32, i32, i32),
    prior: Option<&DraftingCueSource>,
) -> Result<Option<String>> {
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
             ) ORDER BY CASE LOWER(TRIM(rating)) WHEN 'explicit' THEN 3 WHEN 'mature' THEN 2 WHEN 'teen' THEN 1 WHEN 'general' THEN 0 ELSE 4 END DESC LIMIT 1",
            [source_id],
            |row| row::text(row, 0),
        )?
    };
    Ok(Some(effective_rating))
}

pub(super) fn rehome_character_state_source_in_conn(
    conn: &rusqlite::Connection,
    source_id: &str,
    target_id: &str,
    position: (i32, i32, i32),
    prior: Option<&DraftingCueSource>,
) -> Result<Option<DraftingCueSource>> {
    let Some(effective_rating) =
        character_state_source_rating_in_conn(conn, source_id, position, prior)?
    else {
        return Ok(None);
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
            source.authored_state_scene_id = Some(
                prior
                    .and_then(|prior| prior.authored_state_scene_id.clone())
                    .unwrap_or_else(|| source_id.to_owned()),
            );
            source.state_replay_history =
                prior.and_then(|prior| prior.state_replay_history.clone());
            if let Some(history) = source.state_replay_history.as_deref_mut() {
                history.rehome(source_id, target_id);
            }
            source
        }))
}

/// Collect the first observations of each exact authored value before
/// replacing a slot. Keep the clearance and value fingerprints without
/// retaining the replaced snapshots as continuity candidates.
pub(super) fn collect_replaced_state_history(
    conn: &rusqlite::Connection,
    states: impl IntoIterator<Item = rusqlite::Result<CharacterState>>,
) -> Result<StateReplayHistory> {
    let mut history = StateReplayHistory::default();
    for state in states {
        let state = state?;
        let source = state.drafting_source.as_ref();
        if let Some(source_history) =
            source.and_then(|source| source.state_replay_history.as_deref())
        {
            history.extend(source_history);
        }
        let Some(scene_id) = state.scene_id.as_deref() else {
            continue;
        };
        let authored_scene_id = source
            .and_then(|source| source.authored_state_scene_id.as_deref())
            .unwrap_or(scene_id);
        let position = (state.book_number, state.chapter_number, state.scene_order);
        let rating = character_state_source_rating_in_conn(conn, scene_id, position, source)?;
        let mut record = |field: ObservedStateField, fingerprint: String| {
            if state
                .authored_fields
                .is_none_or(|fields| field.authored(fields))
            {
                history.push(StateObservation {
                    written_at: state.created_at.timestamp_micros(),
                    rowid: state.rowid,
                    scene_id: scene_id.to_owned(),
                    authored_scene_id: authored_scene_id.to_owned(),
                    field,
                    fingerprint,
                    rating: rating.clone(),
                });
            }
        };
        use ObservedStateField::*;
        record(
            EmotionalState,
            ObservedStateField::fingerprint(&state.emotional_state)?,
        );
        record(Goals, ObservedStateField::fingerprint(&state.goals)?);
        record(Status, ObservedStateField::fingerprint(&state.status)?);
        record(Notes, ObservedStateField::fingerprint(&state.notes)?);
        record(
            SourceSummary,
            ObservedStateField::fingerprint(&state.source_summary)?,
        );
    }
    Ok(history)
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
