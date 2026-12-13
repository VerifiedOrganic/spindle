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

enum VoiceQuote<'a> {
    Complete(&'a str),
    Possible(&'a str),
    StandaloneOnly(&'a str),
}

// A plural possessive can introduce a noun phrase, but not an immediately
// following finite form of English "be". In this case the quote has ended.
fn followed_by_finite_be(after: &str) -> bool {
    let next = after
        .trim_start()
        .split(|ch| !voice_word_char(ch))
        .next()
        .unwrap_or_default();
    ["am", "is", "are", "was", "were"]
        .iter()
        .any(|verb| next.eq_ignore_ascii_case(verb))
}

fn finish_voice_alternatives<'a>(possible: &mut Vec<&'a str>, quotes: &mut Vec<VoiceQuote<'a>>) {
    // When this is the only matching delimiter, an apostrophe after s is
    // as good a closer as any other. Multiple candidates need the other
    // version to establish which passage was quoted.
    if let [only] = possible.as_slice() {
        quotes.push(VoiceQuote::Complete(only));
        possible.clear();
    } else {
        quotes.extend(possible.drain(..).map(VoiceQuote::Possible));
    }
}

fn quoted_voice_passages(
    text: &str,
    opener: char,
    closer: char,
) -> impl Iterator<Item = VoiceQuote<'_>> {
    let single_quoted = matches!(closer, '\'' | '’');
    let mut start = None;
    let mut possible = Vec::new();
    let mut quotes = Vec::new();
    for (at, mark) in text.match_indices([opener, closer]) {
        let end = at + mark.len();
        let before = &text[..at];
        let after = &text[end..];
        let follows_word = before.ends_with(voice_word_char);
        let precedes_word = after.starts_with(voice_word_char);
        if single_quoted && mark.starts_with(closer) && follows_word && precedes_word {
            continue;
        }

        // After a candidate closer, an opening mark can introduce more
        // dialogue, including a parenthetical quote starting in punctuation.
        let starts_another_quote = !possible.is_empty()
            && (precedes_word
                || before.ends_with(|ch: char| {
                    ch.is_whitespace() || SENTENCE_WRAPPERS.iter().any(|&(open, _)| open == ch)
                }) && after.starts_with(|ch: char| !ch.is_whitespace()));
        let opens_quote = mark.starts_with(opener)
            && (opener != closer || !follows_word && (start.is_none() || starts_another_quote));
        if opens_quote {
            finish_voice_alternatives(&mut possible, &mut quotes);
            start = Some(end);
            continue;
        }

        let Some(opening) = start else {
            continue;
        };
        let passage = text[opening..at].trim();
        let after_s = single_quoted && before.ends_with(['s', 'S']);
        if after_s
            && after
                .trim_start()
                .starts_with(|ch| voice_word_char(ch) || matches!(ch, '-' | '–' | '—'))
            && !followed_by_finite_be(after)
        {
            possible.push(passage);
            continue;
        }
        // Even a punctuation-adjacent apostrophe can be an independent
        // genitive. Protect a whole saved line at an earlier boundary,
        // without treating an embedded prefix as another complete quote.
        if after_s {
            quotes.extend(possible.drain(..).map(VoiceQuote::StandaloneOnly));
        } else {
            possible.clear();
        }
        quotes.push(VoiceQuote::Complete(passage));
        start = None;
    }
    finish_voice_alternatives(&mut possible, &mut quotes);
    quotes.into_iter()
}

fn voice_quotes(text: &str) -> impl Iterator<Item = VoiceQuote<'_>> {
    // Track each delimiter pair independently so an inner quote can use
    // another style. Complete quotes for each pair are disjoint.
    SENTENCE_WRAPPERS
        .iter()
        .copied()
        .filter(|(opener, _)| !matches!(opener, '(' | '['))
        .flat_map(move |(opener, closer)| quoted_voice_passages(text, opener, closer))
}

fn is_voice_passage(text: &str) -> bool {
    // A lone unpunctuated word or number may just be a title or label.
    text.split_whitespace()
        .filter(|word| word.chars().any(voice_word_char))
        .nth(1)
        .is_some()
        || complete_voice_sentences(text).next().is_some()
}

#[derive(Default)]
struct ExactVoicePassages<'a> {
    exact: BTreeMap<usize, HashSet<&'a str>>,
    standalone: HashSet<&'a str>,
    possible: Vec<&'a str>,
    standalone_only: Vec<&'a str>,
}

impl<'a> ExactVoicePassages<'a> {
    fn from_examples(examples: &'a BTreeSet<String>) -> Self {
        let mut passages = Self::default();
        for example in examples {
            let standalone = SENTENCE_WRAPPERS
                .iter()
                .find_map(|&(open, close)| example.strip_prefix(open)?.strip_suffix(close))
                .unwrap_or(example)
                .trim();
            passages.standalone.insert(standalone);
            passages
                .exact
                .entry(example.len())
                .or_default()
                .insert(example.as_str());
            for quote in voice_quotes(example) {
                match quote {
                    VoiceQuote::Complete(text) if is_voice_passage(text) => {
                        passages.exact.entry(text.len()).or_default().insert(text);
                    }
                    VoiceQuote::Possible(text) => passages.possible.push(text),
                    VoiceQuote::StandaloneOnly(text) => passages.standalone_only.push(text),
                    VoiceQuote::Complete(_) => {}
                }
            }
        }
        passages
    }

    fn shares_exact_passage(&self, other: &Self) -> bool {
        self.exact.iter().any(|(length, passages)| {
            other
                .exact
                .get(length)
                .is_some_and(|other| !passages.is_disjoint(other))
        })
    }

    fn confirms_possible_passage(&self, other: &Self) -> bool {
        // Possible boundaries can form overlapping prefixes. Hash only
        // those whose length matches an independently exact passage.
        let confirmed = |&text: &&str| {
            self.exact
                .get(&text.len())
                .is_some_and(|passages| passages.contains(text) && is_voice_passage(text))
        };
        other.possible.iter().any(confirmed)
            || other
                .standalone_only
                .iter()
                .any(|text| confirmed(text) && self.standalone.contains(text))
    }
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
    std::iter::once(text)
        .chain(complete_voice_sentences(text))
        .chain(substantial_voice_phrases(text))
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
    let previous_fragments: HashSet<_> = previous
        .iter()
        .flat_map(|text| voice_fragments(text))
        .collect();
    if edited
        .iter()
        .flat_map(|text| voice_fragments(text))
        .any(|fragment| previous_fragments.contains(fragment))
    {
        return true;
    }

    let previous = ExactVoicePassages::from_examples(previous);
    let edited = ExactVoicePassages::from_examples(edited);
    previous.shares_exact_passage(&edited)
        || previous.confirms_possible_passage(&edited)
        || edited.confirms_possible_passage(&previous)
}

const MAX_STATE_OBSERVATIONS: usize = 64;
const MAX_STATE_OVERFLOW_SCOPES: usize = 8;

type StateWriteOrder = (i64, i64);
type StatePosition = (i32, i32, i32);

fn state_position(state: &CharacterState) -> StatePosition {
    (state.book_number, state.chapter_number, state.scene_order)
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ObservedStateField {
    EmotionalState,
    Goals,
    Status,
    Notes,
    SourceSummary,
}

impl ObservedStateField {
    const ALL: [Self; 5] = [
        Self::EmotionalState,
        Self::Goals,
        Self::Status,
        Self::Notes,
        Self::SourceSummary,
    ];

    fn state_fingerprint(self, state: &CharacterState) -> serde_json::Result<String> {
        match self {
            Self::EmotionalState => Self::fingerprint(&state.emotional_state),
            Self::Goals => Self::fingerprint(&state.goals),
            Self::Status => Self::fingerprint(&state.status),
            Self::Notes => Self::fingerprint(&state.notes),
            Self::SourceSummary => Self::fingerprint(&state.source_summary),
        }
    }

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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    dependency_position: Option<StatePosition>,
}

impl StateObservation {
    fn order(&self) -> (i64, i64) {
        (self.written_at, self.rowid)
    }
}

struct ReplayEvidence {
    order: StateWriteOrder,
    rating: Option<String>,
    dependency_position: Option<StatePosition>,
}

impl ReplayEvidence {
    fn unknown(order: StateWriteOrder) -> Self {
        Self {
            order,
            rating: None,
            dependency_position: None,
        }
    }

    fn keep_first(&mut self, other: Self) {
        match self.order.cmp(&other.order) {
            std::cmp::Ordering::Greater => *self = other,
            std::cmp::Ordering::Equal => {
                self.rating = stricter_state_rating(self.rating.take(), other.rating);
                self.dependency_position = self.dependency_position.max(other.dependency_position);
            }
            std::cmp::Ordering::Less => (),
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct StateArchiveGap {
    scene_id: String,
    authored_scene_id: String,
    field: ObservedStateField,
    order: StateWriteOrder,
}

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct StateReplayHistory {
    observations: Vec<StateObservation>,
    // Older archives have only this unscoped marker. It also covers overflow
    // beyond the bounded set of individual scene and field gaps.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    truncated_at: Option<StateWriteOrder>,
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    gaps: Vec<StateArchiveGap>,
}

impl StateReplayHistory {
    pub(crate) fn is_empty(&self) -> bool {
        self.observations.is_empty() && self.gaps.is_empty() && self.truncated_at.is_none()
    }

    fn record_gap(&mut self, gap: StateArchiveGap) {
        if let Some(existing) = self.gaps.iter_mut().find(|existing| {
            existing.scene_id == gap.scene_id
                && existing.authored_scene_id == gap.authored_scene_id
                && existing.field == gap.field
        }) {
            existing.order = existing.order.min(gap.order);
        } else if self.gaps.len() == MAX_STATE_OVERFLOW_SCOPES {
            self.truncated_at = self.truncated_at.into_iter().chain([gap.order]).min();
        } else {
            self.gaps.push(gap);
        }
    }

    fn push(&mut self, observation: StateObservation) {
        if let Some(existing) = self.observations.iter_mut().find(|existing| {
            existing.scene_id == observation.scene_id
                && existing.authored_scene_id == observation.authored_scene_id
                && existing.field == observation.field
                && existing.fingerprint == observation.fingerprint
        }) {
            match existing.order().cmp(&observation.order()) {
                std::cmp::Ordering::Greater => *existing = observation,
                std::cmp::Ordering::Equal => {
                    existing.rating =
                        stricter_state_rating(existing.rating.take(), observation.rating);
                    existing.dependency_position = existing
                        .dependency_position
                        .max(observation.dependency_position);
                }
                std::cmp::Ordering::Less => (),
            }
        } else if self.observations.len() == MAX_STATE_OBSERVATIONS {
            let order = observation.order();
            self.record_gap(StateArchiveGap {
                scene_id: observation.scene_id,
                authored_scene_id: observation.authored_scene_id,
                field: observation.field,
                order,
            });
        } else {
            self.observations.push(observation);
        }
    }

    fn extend(&mut self, history: &Self) {
        for observation in &history.observations {
            self.push(observation.clone());
        }
        for gap in &history.gaps {
            self.record_gap(gap.clone());
        }
        self.truncated_at = self
            .truncated_at
            .into_iter()
            .chain(history.truncated_at)
            .min();
    }

    fn first_replay_evidence(
        &self,
        state: &CharacterState,
        field: ObservedStateField,
        fingerprint: &str,
    ) -> Option<ReplayEvidence> {
        let scene_id = state.scene_id.as_deref()?;
        let state_order = DraftingCueSource::state_write_order(state);
        let origin = state
            .drafting_source
            .as_ref()
            .and_then(|source| source.authored_state_scene_id.as_deref());
        let matches_scope = |scene: &str, author: &str, observed_field| {
            scene == scene_id && origin.is_none_or(|id| id == author) && observed_field == field
        };
        self.observations
            .iter()
            .filter(|observation| {
                matches_scope(
                    &observation.scene_id,
                    &observation.authored_scene_id,
                    observation.field,
                ) && observation.fingerprint == fingerprint
            })
            .map(|observation| ReplayEvidence {
                order: observation.order(),
                rating: observation.rating.clone(),
                dependency_position: observation.dependency_position,
            })
            .chain(
                self.gaps
                    .iter()
                    .filter(|gap| matches_scope(&gap.scene_id, &gap.authored_scene_id, gap.field))
                    .map(|gap| ReplayEvidence::unknown(gap.order)),
            )
            .chain(self.truncated_at.map(ReplayEvidence::unknown))
            .filter(|evidence| evidence.order <= state_order)
            .reduce(|mut first, evidence| {
                first.keep_first(evidence);
                first
            })
    }

    pub(crate) fn replay_clearance(
        &self,
        state: &CharacterState,
        field: ObservedStateField,
        fingerprint: &str,
        position: StatePosition,
        clears: impl Fn(&str) -> bool,
    ) -> Option<(StateWriteOrder, bool)> {
        self.first_replay_evidence(state, field, fingerprint)
            .map(|evidence| {
                let clears = evidence
                    .dependency_position
                    .is_none_or(|source| source < position)
                    && evidence.rating.as_deref().is_some_and(clears);
                (evidence.order, clears)
            })
    }

    fn rehome(&mut self, original: &str, accepted: &str) {
        for scene_id in self
            .observations
            .iter_mut()
            .map(|item| &mut item.scene_id)
            .chain(self.gaps.iter_mut().map(|item| &mut item.scene_id))
        {
            if scene_id == original {
                *scene_id = accepted.to_owned();
            }
        }
    }
}

fn state_rating_rank(rating: Option<&str>) -> u8 {
    match rating.map(str::trim) {
        Some(raw) if raw.eq_ignore_ascii_case("general") => 0,
        Some(raw) if raw.eq_ignore_ascii_case("teen") => 1,
        Some(raw) if raw.eq_ignore_ascii_case("mature") => 2,
        Some(raw) if raw.eq_ignore_ascii_case("explicit") => 3,
        _ => 4,
    }
}

fn stricter_state_rating(left: Option<String>, right: Option<String>) -> Option<String> {
    if state_rating_rank(left.as_deref()) >= state_rating_rank(right.as_deref()) {
        left
    } else {
        right
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct InheritedStateField {
    fingerprint: String,
    rating: Option<String>,
    latest_position: StatePosition,
}

impl InheritedStateField {
    pub(crate) fn clears(&self, position: StatePosition, clears: impl Fn(&str) -> bool) -> bool {
        self.latest_position < position && self.rating.as_deref().is_some_and(clears)
    }
}

#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
struct MergedStateEvidence {
    original_write_order: StateWriteOrder,
    // The merge verified the scene-less anchor before adding provenance.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    story_start: bool,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    inherited_fields: BTreeMap<ObservedStateField, InheritedStateField>,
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
    #[serde(default, skip_serializing_if = "Option::is_none")]
    merged_state_evidence: Option<Box<MergedStateEvidence>>,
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
            merged_state_evidence: None,
        }
    }

    pub(crate) fn has_story_start_anchor(state: &CharacterState) -> bool {
        state.scene_id.is_none()
            && state_position(state) == (1, 1, 0)
            && state.drafting_source.as_ref().is_none_or(|source| {
                source.scene_id.is_empty()
                    && source.revision.is_none()
                    && source.retained.is_empty()
                    && !source.unresolved
                    && source
                        .merged_state_evidence
                        .as_ref()
                        .is_some_and(|evidence| evidence.story_start)
            })
    }

    pub(crate) fn state_write_order(state: &CharacterState) -> StateWriteOrder {
        state
            .drafting_source
            .as_ref()
            .and_then(|source| {
                source
                    .merged_state_evidence
                    .as_ref()
                    .map(|evidence| evidence.original_write_order)
            })
            .unwrap_or_else(|| (state.created_at.timestamp_micros(), state.rowid))
    }

    pub(crate) fn inherited_state_field(
        &self,
        field: ObservedStateField,
        fingerprint: &str,
    ) -> Option<&InheritedStateField> {
        self.merged_state_evidence
            .as_ref()?
            .inherited_fields
            .get(&field)
            .filter(|proof| proof.fingerprint == fingerprint)
    }

    pub(super) fn with_merged_state_fields(
        source: Option<Self>,
        state: &CharacterState,
        inherited_fields: BTreeMap<ObservedStateField, InheritedStateField>,
    ) -> Option<Self> {
        let story_start = Self::has_story_start_anchor(state);
        let mut source = Self::from_previous(state.scene_id.as_deref(), source)
            .or_else(|| story_start.then(|| Self::new(String::new(), None)))?;
        let evidence = source.merged_state_evidence.get_or_insert_with(|| {
            Box::new(MergedStateEvidence {
                original_write_order: Self::state_write_order(state),
                story_start,
                inherited_fields: BTreeMap::new(),
            })
        });
        evidence.inherited_fields.extend(inherited_fields);
        Some(source)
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
            if let Some(prior) = prior {
                source.state_replay_history = prior.state_replay_history.clone();
                source.merged_state_evidence = prior.merged_state_evidence.clone();
            }
            if let Some(history) = source.state_replay_history.as_deref_mut() {
                history.rehome(source_id, target_id);
            }
            source
        }))
}

// Find the state the continuity writer could have read for this snapshot.
// The writer prefers the nearest branch at equal story positions.
fn state_donor_in_conn(
    conn: &rusqlite::Connection,
    state: &CharacterState,
    lineage: &[String],
) -> Result<Option<CharacterState>> {
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {CHARACTER_STATE_COLUMNS} FROM character_state
         WHERE project_id = ?1 AND character_id = ?2 AND branch_id = ?3
           AND (created_at, rowid) < (?4, ?5)
           AND (book_number, chapter_number, scene_order) <= (?6, ?7, ?8)
         ORDER BY book_number DESC, chapter_number DESC, scene_order DESC, created_at DESC, rowid DESC
         LIMIT 1"
    ))?;
    let cutoff = if state.scene_order == 0 {
        0
    } else {
        state.scene_order.saturating_add(1)
    };
    let mut best = None;
    for branch_id in lineage {
        let donor = stmt
            .query_row(
                rusqlite::params![
                    &state.project_id,
                    &state.character_id,
                    branch_id,
                    state.created_at.timestamp_micros(),
                    state.rowid,
                    state.book_number,
                    state.chapter_number,
                    cutoff,
                ],
                |row| CharacterState::try_from(row),
            )
            .optional_inner()?;
        if let Some(donor) = donor
            && best
                .as_ref()
                .is_none_or(|best| state_position(&donor) > state_position(best))
        {
            best = Some(donor);
        }
    }
    Ok(best)
}

fn constrain_to_prior_replay_evidence(
    conn: &rusqlite::Connection,
    state: &CharacterState,
    lineage: &[String],
    field: ObservedStateField,
    fingerprint: &str,
    evidence: &mut DonorEvidence,
) -> Result<()> {
    let Some(scene_id) = state.scene_id.as_deref() else {
        return Ok(());
    };
    let position = state_position(state);
    let order = DraftingCueSource::state_write_order(state);
    let origin = state
        .drafting_source
        .as_ref()
        .and_then(|source| source.authored_state_scene_id.as_deref());
    let mut stmt = conn.prepare_cached(&format!(
        "SELECT {CHARACTER_STATE_COLUMNS} FROM character_state
         WHERE project_id = ?1 AND character_id = ?2 AND branch_id = ?3
           AND (book_number, chapter_number, scene_order) = (?4, ?5, ?6)"
    ))?;
    let mut first = ReplayEvidence {
        order,
        rating: evidence.rating.clone(),
        dependency_position: None,
    };
    for branch_id in lineage {
        let rows = stmt.query_map(
            rusqlite::params![
                &state.project_id,
                &state.character_id,
                branch_id,
                position.0,
                position.1,
                position.2
            ],
            |row| CharacterState::try_from(row),
        )?;
        for prior in rows {
            let prior = prior?;
            let source = prior.drafting_source.as_ref();
            if let Some(evidence) = source
                .and_then(|source| source.state_replay_history.as_deref())
                .and_then(|history| history.first_replay_evidence(state, field, fingerprint))
            {
                first.keep_first(evidence);
            }
            let prior_order = DraftingCueSource::state_write_order(&prior);
            let inherited =
                source.and_then(|source| source.inherited_state_field(field, fingerprint));
            if prior_order < order
                && prior.scene_id.as_deref() == Some(scene_id)
                && origin.is_none_or(|id| {
                    source
                        .and_then(|source| source.authored_state_scene_id.as_deref())
                        .unwrap_or(scene_id)
                        == id
                })
                && (inherited.is_some()
                    || prior
                        .authored_fields
                        .is_none_or(|fields| field.authored(fields)))
                && field.state_fingerprint(&prior)? == fingerprint
            {
                let mut rating =
                    character_state_source_rating_in_conn(conn, scene_id, position, source)?;
                if let Some(inherited) = inherited {
                    rating = stricter_state_rating(rating, inherited.rating.clone());
                }
                first.keep_first(ReplayEvidence {
                    order: prior_order,
                    rating,
                    dependency_position: inherited.map(|inherited| inherited.latest_position),
                });
            }
        }
    }
    evidence.include(first.rating, first.dependency_position.unwrap_or(position));
    Ok(())
}

// Cache physical donor cutoffs inside one project, character and resolved
// lineage. Original write order still governs replay evidence, separately.
type DonorCursor = (StateWriteOrder, StatePosition, usize);
const MAX_DONOR_CACHE_FIELDS: usize = 4096;
const MAX_DONOR_PATH_STEPS: usize = 64;

#[derive(Clone)]
struct DonorEvidence {
    rating: Option<String>,
    latest_position: StatePosition,
    replaced: bool,
    needs_donor: bool,
}

impl DonorEvidence {
    fn include(&mut self, rating: Option<String>, position: StatePosition) {
        self.rating = stricter_state_rating(self.rating.take(), rating);
        self.latest_position = self.latest_position.max(position);
    }

    // An empty tail means traversal ended without another matching donor.
    // The last matching donor decides whether evidence was still missing.
    fn append(prefix: Option<Self>, tail: Option<Self>) -> Option<Self> {
        match (prefix, tail) {
            (Some(mut prefix), Some(tail)) => {
                prefix.include(tail.rating, tail.latest_position);
                prefix.replaced |= tail.replaced;
                prefix.needs_donor = tail.needs_donor;
                Some(prefix)
            }
            (prefix, tail) => prefix.or(tail),
        }
    }
}

type DonorCache = BTreeMap<(DonorCursor, ObservedStateField), (String, Option<DonorEvidence>)>;

struct PendingDonorField {
    fingerprint: String,
    steps: Vec<(DonorCursor, Option<DonorEvidence>)>,
    uncached_tail: Option<DonorEvidence>,
}

impl PendingDonorField {
    fn push(&mut self, cursor: DonorCursor, evidence: Option<DonorEvidence>) {
        if self.steps.len() < MAX_DONOR_PATH_STEPS {
            self.steps.push((cursor, evidence));
        } else {
            // Visit the entire chain while limiting how many intermediate
            // cutoffs are retained for memoization.
            self.uncached_tail = DonorEvidence::append(self.uncached_tail.take(), evidence);
        }
    }

    fn finish(
        self,
        cache: &mut DonorCache,
        field: ObservedStateField,
        cached_tail: Option<DonorEvidence>,
        state: &CharacterState,
        accepted: &mut BTreeMap<ObservedStateField, InheritedStateField>,
    ) {
        let mut tail = DonorEvidence::append(self.uncached_tail, cached_tail);
        for (cursor, evidence) in self.steps.into_iter().rev() {
            tail = DonorEvidence::append(evidence, tail);
            cache.insert((cursor, field), (self.fingerprint.clone(), tail.clone()));
            if cache.len() > MAX_DONOR_CACHE_FIELDS {
                cache.pop_first();
            }
        }
        if let Some(evidence) = tail.filter(|evidence| evidence.replaced) {
            accepted.insert(
                field,
                InheritedStateField {
                    fingerprint: self.fingerprint,
                    rating: if evidence.needs_donor {
                        None
                    } else {
                        evidence.rating
                    },
                    latest_position: state_position(state).max(evidence.latest_position),
                },
            );
        }
    }
}

fn inherited_state_fields(
    conn: &rusqlite::Connection,
    state: &CharacterState,
    lineage: &mut Option<Vec<String>>,
    cache: &mut DonorCache,
    will_replace: &impl Fn(&CharacterState) -> bool,
) -> Result<BTreeMap<ObservedStateField, InheritedStateField>> {
    let mut pending = BTreeMap::new();
    let mut accepted = BTreeMap::new();
    for field in ObservedStateField::ALL {
        if state
            .authored_fields
            .is_some_and(|fields| field.authored(fields))
        {
            continue;
        }
        let fingerprint = field.state_fingerprint(state)?;
        if state
            .drafting_source
            .as_ref()
            .is_some_and(|source| source.inherited_state_field(field, &fingerprint).is_some())
        {
            continue;
        }
        pending.insert(
            field,
            PendingDonorField {
                fingerprint,
                steps: Vec::new(),
                uncached_tail: None,
            },
        );
    }

    if pending.is_empty() {
        return Ok(accepted);
    }
    let lineage = match lineage {
        Some(lineage) => lineage,
        None => lineage.insert(resolve_branch_lineage_in_conn(
            conn,
            Some(&state.project_id),
            &state.branch_id,
        )?),
    };
    let mut current = state;
    let mut donor;
    while !pending.is_empty() {
        let start = lineage
            .iter()
            .position(|branch| branch == &current.branch_id)
            .context("character state donor left the source lineage")?;
        let cursor = (
            (current.created_at.timestamp_micros(), current.rowid),
            state_position(current),
            start,
        );
        for (field, trace) in std::mem::take(&mut pending) {
            // Use only proofs for this exact field value. Matching a cached
            // cutoff alone says nothing about which donor supplied the value.
            if let Some((_, tail)) = cache
                .get(&(cursor, field))
                .filter(|(fingerprint, _)| fingerprint == &trace.fingerprint)
            {
                trace.finish(cache, field, tail.clone(), state, &mut accepted);
            } else {
                pending.insert(field, trace);
            }
        }

        if pending.is_empty() {
            break;
        }
        let Some(next) = state_donor_in_conn(conn, current, &lineage[start..])? else {
            for (field, mut trace) in std::mem::take(&mut pending) {
                trace.push(cursor, None);
                trace.finish(cache, field, None, state, &mut accepted);
            }
            break;
        };
        let position = state_position(&next);
        let rating = match next.scene_id.as_deref() {
            Some(id) => character_state_source_rating_in_conn(
                conn,
                id,
                position,
                next.drafting_source.as_ref(),
            )?,
            None => DraftingCueSource::has_story_start_anchor(&next).then(|| "general".into()),
        };
        let replaced = will_replace(&next);
        for (field, mut trace) in std::mem::take(&mut pending) {
            if field.state_fingerprint(&next)? != trace.fingerprint {
                trace.push(cursor, None);
                trace.finish(cache, field, None, state, &mut accepted);
                continue;
            }

            let mut evidence = DonorEvidence {
                rating: Some("general".into()),
                latest_position: position,
                replaced,
                needs_donor: false,
            };
            evidence.include(rating.clone(), position);
            let inherited = next
                .drafting_source
                .as_ref()
                .and_then(|source| source.inherited_state_field(field, &trace.fingerprint));
            let follow_donor = if let Some(proof) = inherited {
                evidence.include(proof.rating.clone(), proof.latest_position);
                false
            } else {
                evidence.needs_donor = next
                    .authored_fields
                    .is_some_and(|fields| !field.authored(fields));
                if !evidence.needs_donor {
                    let owner = lineage
                        .iter()
                        .position(|branch| branch == &next.branch_id)
                        .context("character state author left the source lineage")?;
                    constrain_to_prior_replay_evidence(
                        conn,
                        &next,
                        &lineage[owner..],
                        field,
                        &trace.fingerprint,
                        &mut evidence,
                    )?;
                }
                next.authored_fields.is_none() || evidence.needs_donor
            };
            trace.push(cursor, Some(evidence));
            if follow_donor {
                pending.insert(field, trace);
            } else {
                trace.finish(cache, field, None, state, &mut accepted);
            }
        }
        donor = next;
        current = &donor;
    }
    Ok(accepted)
}

/// Keep the exact inherited fields whose donors are about to be discarded.
/// The memo only holds folded evidence from this transaction's pre-merge rows.
pub(super) fn collect_inherited_state_fields<'a>(
    conn: &rusqlite::Connection,
    states: &'a [CharacterState],
    will_replace: impl Fn(&CharacterState) -> bool,
) -> Result<BTreeMap<&'a str, BTreeMap<ObservedStateField, InheritedStateField>>> {
    fn scope(state: &CharacterState) -> (&str, &str, &str) {
        (&state.project_id, &state.character_id, &state.branch_id)
    }

    let mut ordered: Vec<_> = states.iter().collect();
    // A donor always has an earlier physical write order. Only the evidence
    // pass uses this order. The caller keeps its original write order.
    ordered.sort_unstable_by_key(|state| (scope(state), state.created_at, state.rowid));
    let mut inherited = BTreeMap::new();
    for group in ordered.chunk_by(|left, right| scope(left) == scope(right)) {
        let mut lineage = None;
        let mut cache = DonorCache::new();
        for state in group {
            let fields =
                inherited_state_fields(conn, state, &mut lineage, &mut cache, &will_replace)?;
            if !fields.is_empty() {
                inherited.insert(state.id.as_str(), fields);
            }
        }
    }
    Ok(inherited)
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
        let (written_at, rowid) = DraftingCueSource::state_write_order(&state);
        for field in ObservedStateField::ALL {
            let fingerprint = field.state_fingerprint(&state)?;
            let inherited =
                source.and_then(|source| source.inherited_state_field(field, &fingerprint));
            if inherited.is_none()
                && state
                    .authored_fields
                    .is_some_and(|fields| !field.authored(fields))
            {
                continue;
            }
            let rating = inherited.map_or_else(
                || rating.clone(),
                |proof| stricter_state_rating(rating.clone(), proof.rating.clone()),
            );
            history.push(StateObservation {
                written_at,
                rowid,
                scene_id: scene_id.to_owned(),
                authored_scene_id: authored_scene_id.to_owned(),
                field,
                fingerprint,
                rating,
                dependency_position: inherited.map(|proof| proof.latest_position),
            });
        }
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
