//! Shared claim-vs-canon validators (P2 PR F).
//!
//! The lexical prefilter stays as an inexpensive retrieval hint. Deterministic
//! reducers then compare normalized claims against ratified facts, knowledge
//! edges, world rules and secret circles. A semantic adjudication port exists
//! for prose rules that cannot be expressed deterministically; when no route is
//! configured the report says `Degraded` explicitly instead of treating the
//! missing lane as a clean scan.

use crate::character_mentions::{CharacterMentionResolver, normalize_name_spacing};
use crate::models::TextByteRange;
use schemars::JsonSchema;
use serde::{Deserialize, Serialize};
use std::collections::BTreeSet;
use std::ops::Range;
use std::sync::LazyLock;

pub const CLAIM_VALIDATOR_VERSION: &str = "canon-claim-validators-v1";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimValidationLane {
    LexicalPrefilter,
    Deterministic,
    SemanticAdjudication,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(tag = "status", rename_all = "snake_case")]
pub enum ClaimValidationLaneStatus {
    Complete,
    Degraded { reason: String },
    Incomplete { reason: String },
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(rename_all = "snake_case")]
pub enum ClaimValidationSeverity {
    Error,
    Warning,
    Info,
}

impl ClaimValidationSeverity {
    pub fn as_str(&self) -> &'static str {
        match self {
            Self::Error => "error",
            Self::Warning => "warning",
            Self::Info => "info",
        }
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimValidationFindingV1 {
    pub check_type: String,
    pub severity: ClaimValidationSeverity,
    pub message: String,
    pub byte_range: Option<TextByteRange>,
    pub entity_ids: Vec<String>,
    pub lane: ClaimValidationLane,
    pub evidence_quote: Option<String>,
    pub dedup_key: String,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SceneValidationInputV1<'a> {
    pub scene_id: &'a str,
    pub book_number: i32,
    pub chapter_number: i32,
    pub scene_order: i32,
    pub text: &'a str,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct AttributeValidationFactV1 {
    pub fact_id: String,
    pub subject_id: Option<String>,
    pub subject_names: Vec<String>,
    /// True when the caller established that this fact's subject is the
    /// scene's single POV character and the scene is first-person narration.
    #[serde(default)]
    pub first_person_subject: bool,
    pub key: String,
    pub value: String,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct KnowledgeValidationFactV1 {
    pub fact_id: String,
    pub character_id: String,
    pub character_names: Vec<String>,
    /// Resolver-approved mention aliases (full name, forename/surname, cast
    /// nicknames). Empty means use `character_names` only.
    #[serde(default)]
    pub character_aliases: Vec<String>,
    /// True when the caller established first-person POV for this character.
    #[serde(default)]
    pub first_person_subject: bool,
    pub fact: String,
    pub learned_book_number: i32,
    pub learned_chapter_number: i32,
    pub learned_scene_order: Option<i32>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SecretValidationCandidateV1 {
    pub fact_id: String,
    pub predicate: String,
    pub value: String,
    pub character_id: String,
    pub character_name: String,
    /// Resolver-approved mention aliases (full name, forename/surname, cast
    /// nicknames). Empty means use `character_name` only.
    #[serde(default)]
    pub character_aliases: Vec<String>,
    /// Other present characters used to reject a sentence where the candidate
    /// is merely mentioned and someone else performs the leak action.
    pub other_present_character_names: Vec<String>,
    /// Resolver-approved aliases for those other characters.
    #[serde(default)]
    pub other_present_character_aliases: Vec<String>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimValidationContextV1 {
    pub attributes: Vec<AttributeValidationFactV1>,
    pub knowledge: Vec<KnowledgeValidationFactV1>,
    pub secrets: Vec<SecretValidationCandidateV1>,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimValidationReportV1 {
    pub findings: Vec<ClaimValidationFindingV1>,
    pub lexical_prefilter_hit_count: usize,
    pub lane_statuses: Vec<ClaimValidationLaneStatusEntryV1>,
    pub semantic_status: ClaimValidationLaneStatus,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct ClaimValidationLaneStatusEntryV1 {
    pub lane: ClaimValidationLane,
    pub status: ClaimValidationLaneStatus,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SemanticAdjudicationRequestV1 {
    pub scene_id: String,
    pub text: String,
    pub claims: Vec<SemanticClaimV1>,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize, JsonSchema)]
#[serde(deny_unknown_fields)]
pub struct SemanticClaimV1 {
    pub check_type: String,
    pub description: String,
    pub canonical_value: String,
    pub evidence_quote: String,
}

/// Port for bounded model adjudication. Implementations must return an error
/// when the route is unavailable so callers can report a degraded lane rather
/// than a clean scan.
pub trait SemanticClaimAdjudicator: Send + Sync {
    fn adjudicate(
        &self,
        request: &SemanticAdjudicationRequestV1,
    ) -> Result<Vec<ClaimValidationFindingV1>, String>;
}

#[derive(Debug, Clone, PartialEq)]
pub struct ParaphraseMatch {
    pub byte_range: TextByteRange,
    pub quote: String,
    pub matched_tokens: Vec<String>,
}

#[derive(Debug, Clone, PartialEq)]
pub struct AttributeConflictMatch {
    pub byte_range: TextByteRange,
    pub quote: String,
    pub canonical_terms: Vec<String>,
    pub prose_terms: Vec<String>,
}

// ── lexical prefilter (retained, never contradiction proof) ───────────────

pub fn lexical_prefilter_hit(text: &str, key: &str) -> bool {
    !key.trim().is_empty() && contains_phrase(text, key)
}

// ── deterministic attribute contradiction lane ───────────────────────────

const PROSTHETIC_TERMS: &[&str] = &[
    "prosthetic",
    "prosthesis",
    "gauntlet",
    "artificial",
    "mechanical",
    "cybernetic",
    "augmented",
    "implant",
    "replacement",
];

const ORGANIC_TERMS: &[&str] = &[
    "flesh-and-blood",
    "flesh and blood",
    "bare",
    "unscarred",
    "natural",
    "biological",
    "organic",
    "unaugmented",
];

const COLOR_TERMS: &[&str] = &[
    "amber", "black", "blue", "brown", "cerulean", "crimson", "gold", "golden", "gray", "green",
    "grey", "hazel", "red", "scarlet", "silver", "violet", "white",
];

const IRREALIS_MARKERS: &[&str] = &[
    "if ",
    "would ",
    "might ",
    "could ",
    "dream",
    "dreamed",
    "remembered",
    "flashback",
    "recording",
    "legend",
    "rumor",
    "rumour",
    "story",
    "pretend",
    "imagined",
    "supposed",
    "in the mirror of memory",
];

const NEGATION_MARKERS: &[&str] = &[
    "not ",
    "never ",
    "no ",
    "without ",
    "unlike ",
    "instead of ",
    "rather than ",
    "wasn't",
    "was not",
    "isn't",
    "is not",
];

const STOPWORDS: &[&str] = &[
    "about", "after", "again", "against", "also", "and", "the", "that", "this", "their", "there",
    "these", "those", "with", "from", "into", "over", "under", "before", "beneath", "beside",
    "between", "through", "while", "when", "where", "which", "who", "whom", "whose", "had", "has",
    "have", "was", "were", "been", "being", "for", "but", "his", "her", "its", "our", "your",
    "she", "they", "them", "him", "one", "two", "three", "four", "five", "six", "seven",
];

const GENERIC_TITLES: &[&str] = &[
    "commander",
    "captain",
    "director",
    "doctor",
    "dr",
    "inspector",
    "engineer",
    "archivist",
    "quartermaster",
    "scout",
    "envoy",
    "pilot",
    "lieutenant",
    "sergeant",
    "lord",
    "lady",
    "sir",
    "mr",
    "mrs",
    "ms",
];

const LEAK_VERBS: &[&str] = &[
    "said",
    "says",
    "told",
    "tells",
    "tell",
    "repeat",
    "repeats",
    "repeated",
    "warned",
    "warns",
    "remarked",
    "remarks",
    "wrote",
    "writes",
    "copied",
    "copies",
    "logged",
    "logs",
    "recorded",
    "reported",
    "reports",
    "revealed",
    "reveals",
    "explained",
    "explains",
    "ordered",
    "orders",
    "admitted",
    "admits",
    "confirmed",
    "confirms",
    "mentioned",
    "mentions",
    "whispered",
    "whispers",
    "stated",
    "states",
    "claimed",
    "claims",
    "noted",
    "notes",
    "entered",
    "enters",
    "typed",
    "types",
    "inscribed",
    "inscribes",
];

const KNOWLEDGE_IRREALIS: &[&str] = &[
    "if ",
    "would ",
    "might ",
    "could ",
    "dream",
    "dreamed",
    "imagined",
    "supposed",
    "rumor",
    "rumour",
    "flashback",
    "years ago",
    "before learning",
    "had not learned",
    "did not know",
    "didn't know",
    "never learned",
    "unaware",
    "no knowledge",
    "not yet learned",
];

fn stem(word: &str) -> String {
    let trimmed = word.trim_matches(|c: char| !c.is_alphanumeric());
    let trimmed = trimmed.trim_end_matches("'s");
    let lower = trimmed.to_ascii_lowercase();
    if lower.len() > 4
        && (lower.ends_with("ies") || lower.ends_with("ses") || lower.ends_with("xes"))
    {
        return lower[..lower.len() - 2].to_string();
    }
    if lower.len() > 5 && lower.ends_with("ing") {
        return lower[..lower.len() - 3].to_string();
    }
    if lower.len() > 4 && lower.ends_with("ed") {
        return lower[..lower.len() - 2].to_string();
    }
    if lower.len() > 5 && lower.ends_with("ery") {
        return lower[..lower.len() - 3].to_string();
    }
    if lower.len() > 3 && lower.ends_with('s') && !lower.ends_with("ss") {
        return lower[..lower.len() - 1].to_string();
    }
    lower
}

fn tokens(text: &str) -> Vec<String> {
    text.split(|c: char| !c.is_alphanumeric() && c != '\'' && c != '-')
        .filter(|token| !token.is_empty())
        .map(|token| token.to_ascii_lowercase())
        .collect()
}

fn floor_char_boundary(text: &str, mut index: usize) -> usize {
    if index >= text.len() {
        return text.len();
    }
    while index > 0 && !text.is_char_boundary(index) {
        index -= 1;
    }
    index
}

const NEGATED_VERB_PREFIXES: &[&str] = &[
    "not ",
    "never ",
    "no ",
    "didn't ",
    "did not ",
    "doesn't ",
    "does not ",
    "without ",
    "failed to ",
    "refused to ",
    "denied ",
];

const NEGATED_VERB_SUFFIXES: &[&str] = &[" no one", " nobody", " nothing", " not "];

/// Reject "never warned" / "did not mention" / "warned no one" before treating
/// a communication verb as evidence that the learner referenced the fact.
fn communication_is_negated(sentence_lower: &str, verb_index: usize, verb: &str) -> bool {
    let prefix_start = sentence_lower[..verb_index]
        .char_indices()
        .rev()
        .nth(40)
        .map(|(index, _)| index)
        .unwrap_or(0);
    let prefix = &sentence_lower[prefix_start..verb_index];
    if NEGATED_VERB_PREFIXES.iter().any(|cue| prefix.contains(cue)) {
        return true;
    }
    let suffix_end = floor_char_boundary(
        sentence_lower,
        (verb_index + verb.len() + 24).min(sentence_lower.len()),
    );
    let suffix = &sentence_lower[verb_index + verb.len()..suffix_end];
    NEGATED_VERB_SUFFIXES.iter().any(|cue| suffix.contains(cue))
}

fn contains_stemmed_word(haystack: &str, stemmed_needle: &str) -> bool {
    haystack
        .split(|ch: char| !ch.is_alphanumeric() && ch != '\'' && ch != '-')
        .filter(|token| !token.is_empty())
        .any(|token| stem(token) == stemmed_needle)
}

fn contains_word(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    haystack
        .to_ascii_lowercase()
        .split(|c: char| !c.is_alphanumeric() && c != '-' && c != '\'')
        .any(|token| token == needle || token.trim_end_matches("'s") == needle)
}

fn contains_phrase(haystack: &str, needle: &str) -> bool {
    let needle = needle.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return false;
    }
    if needle.contains(' ') {
        let lower = haystack.to_ascii_lowercase();
        let mut from = 0usize;
        while let Some(rel) = lower[from..].find(&needle) {
            let start = from + rel;
            let end = start + needle.len();
            let before_ok = haystack[..start]
                .chars()
                .next_back()
                .is_none_or(|c| !c.is_alphanumeric());
            let after_ok = haystack[end..]
                .chars()
                .next()
                .is_none_or(|c| !c.is_alphanumeric());
            if before_ok && after_ok {
                return true;
            }
            from = end;
        }
        false
    } else {
        contains_word(haystack, &needle)
    }
}

fn contains_any(haystack: &str, needles: &[&str]) -> Option<String> {
    needles
        .iter()
        .find(|needle| contains_phrase(haystack, needle))
        .map(|needle| (*needle).to_string())
}

fn contains_any_token(haystack: &str, needles: &[&str]) -> Option<String> {
    needles
        .iter()
        .find(|needle| contains_word(haystack, needle))
        .map(|needle| (*needle).to_string())
}

/// Sentence spans with byte offsets, keeping trailing punctuation. Abbreviation
/// handling is intentionally conservative; a missed split only widens the
/// evidence window, it never hides a contradiction.
pub fn sentence_spans(text: &str) -> Vec<TextByteRange> {
    let mut spans = Vec::new();
    let mut start = 0usize;
    let mut chars = text.char_indices().peekable();
    while let Some((index, ch)) = chars.next() {
        let boundary = matches!(ch, '.' | '!' | '?') || ch == '\n';
        if !boundary {
            continue;
        }
        let end = index + ch.len_utf8();
        let next_is_boundary = chars
            .peek()
            .is_none_or(|(_, next)| next.is_whitespace() || matches!(next, '.' | '!' | '?' | '\n'));
        let sentence = text[start..end].trim();
        if next_is_boundary && !sentence.is_empty() {
            spans.push(TextByteRange { start, end });
            start = end;
        }
    }
    if start < text.len() {
        let tail = text[start..].trim();
        if !tail.is_empty() {
            spans.push(TextByteRange {
                start,
                end: text.len(),
            });
        }
    }
    spans
}

const ASSERTION_HEDGES: &[&str] = &[
    "allegedly",
    "apparently",
    "maybe",
    "perhaps",
    "possibly",
    "presumably",
    "probably",
    "seemingly",
    "supposedly",
];

fn affirmative_claim(sentence: &str) -> bool {
    let normalized = sentence.contains('’').then(|| sentence.replace('’', "'"));
    let sentence = normalized.as_deref().unwrap_or(sentence);
    !sentence.trim_end().ends_with('?')
        && contains_any(sentence, NEGATION_MARKERS).is_none()
        && contains_any(sentence, KNOWLEDGE_IRREALIS).is_none()
        && contains_any(sentence, ASSERTION_HEDGES).is_none()
        && contains_any(sentence, &["cannot", "can't", "whether"]).is_none()
}

fn exact_proposition_range(text: &str, exact_phrase: Option<&str>) -> Option<Range<usize>> {
    let needle = exact_phrase?.trim().to_ascii_lowercase();
    if needle.is_empty() {
        return None;
    }
    let lower = text.to_ascii_lowercase();
    lower.match_indices(&needle).find_map(|(start, matched)| {
        let end = start + matched.len();
        (lower[..start]
            .chars()
            .next_back()
            .is_none_or(|ch| !ch.is_alphanumeric())
            && lower[end..]
                .chars()
                .next()
                .is_none_or(|ch| !ch.is_alphanumeric()))
        .then_some(start..end)
    })
}

/// Mask exact reported content while preserving the bytes used to locate the verb.
fn outside_known_proposition(
    text: &str,
    exact_phrase: Option<&str>,
    preserved_prefix_len: usize,
) -> Option<String> {
    let mut range = exact_proposition_range(text, exact_phrase)?;
    range.start = range.start.max(preserved_prefix_len);
    if range.is_empty() {
        return None;
    }
    let mut context = text.to_string();
    context.replace_range(range, " ");
    Some(context)
}

fn affirmative_proposition(text: &str, exact_phrase: Option<&str>) -> bool {
    // The question mark belongs to the speech act even when the words are
    // an exact reproduction of an otherwise declarative fact.
    !text.trim_end().ends_with('?')
        && affirmative_claim(
            outside_known_proposition(text, exact_phrase, 0)
                .as_deref()
                .unwrap_or(text),
        )
}

#[derive(Clone, Copy)]
enum DialogueAttribution {
    NamedOrPronoun,
    FoldedPronounOnly,
}

fn affirmative_dialogue_spans(
    text: &str,
    aliases: &[String],
    resolve_pronoun: impl Fn(&str) -> bool,
    exact_phrase: Option<&str>,
    attribution: DialogueAttribution,
) -> Vec<TextByteRange> {
    // A named introduction belongs to the speech act even when a wrap
    // separates it from the opening quotation mark.
    let assert_intro = |quote_start, colon_intro: Option<&str>| {
        let frame = match colon_intro {
            Some(intro) => intro.rsplit(['.', '!', '?', ';']).next(),
            None => text[..quote_start]
                .rsplit(['.', '!', '?', ';', '\n'])
                .next(),
        };
        affirmative_claim(frame.unwrap_or(""))
    };
    let utterances = match attribution {
        DialogueAttribution::NamedOrPronoun => crate::voice::directly_attributed_dialogue_ranges(
            text,
            aliases,
            resolve_pronoun,
            assert_intro,
        ),
        DialogueAttribution::FoldedPronounOnly => {
            crate::voice::drift::pronoun_attributed_dialogue_ranges(
                text,
                aliases,
                resolve_pronoun,
                assert_intro,
            )
        }
    };
    let mut spans = Vec::new();
    for utterance in utterances {
        let dialogue = &text[utterance.start..utterance.end];
        for range in sentence_spans(dialogue) {
            if affirmative_proposition(&dialogue[range.start..range.end], exact_phrase) {
                spans.push(TextByteRange {
                    start: utterance.start + range.start,
                    end: utterance.start + range.end,
                });
            }
        }
    }
    spans
}

/// Locate the value inside a speaker's affirmative, attributed dialogue.
pub fn secret_dialogue_assertion(
    text: &str,
    aliases: &[String],
    value: &str,
) -> Option<TextByteRange> {
    secret_dialogue_assertion_inner(
        text,
        aliases,
        value,
        |_| false,
        DialogueAttribution::NamedOrPronoun,
    )
}

/// Locate the value in dialogue by the cast member, including a postposed
/// pronoun tag when the immediately preceding sentence establishes the speaker.
pub fn secret_dialogue_assertion_with_resolver(
    text: &str,
    resolver: &CharacterMentionResolver,
    character_id: &str,
    value: &str,
) -> Option<TextByteRange> {
    resolved_secret_dialogue_assertion(
        text,
        resolver,
        character_id,
        value,
        DialogueAttribution::NamedOrPronoun,
    )
}

/// Locate the value only in dialogue whose pronoun tag resolves through
/// a whitespace-folded name in that quote's adjacent antecedent.
pub fn secret_dialogue_assertion_with_folded_antecedent(
    text: &str,
    resolver: &CharacterMentionResolver,
    character_id: &str,
    value: &str,
) -> Option<TextByteRange> {
    resolved_secret_dialogue_assertion(
        text,
        resolver,
        character_id,
        value,
        DialogueAttribution::FoldedPronounOnly,
    )
}

fn resolved_secret_dialogue_assertion(
    text: &str,
    resolver: &CharacterMentionResolver,
    character_id: &str,
    value: &str,
    attribution: DialogueAttribution,
) -> Option<TextByteRange> {
    let aliases = resolver.aliases_for(character_id);
    let resolve_pronoun = |previous: &str| {
        local_dialogue_antecedent(previous, aliases, character_id, resolver, attribution)
    };
    secret_dialogue_assertion_inner(text, aliases, value, resolve_pronoun, attribution)
}

fn secret_dialogue_assertion_inner(
    text: &str,
    aliases: &[String],
    value: &str,
    resolve_pronoun: impl Fn(&str) -> bool,
    attribution: DialogueAttribution,
) -> Option<TextByteRange> {
    affirmative_dialogue_spans(text, aliases, resolve_pronoun, None, attribution)
        .into_iter()
        .find(|range| contains_phrase(&text[range.start..range.end], value))
}

/// Cast IDs with a whitespace-folded name in the same bounded antecedent
/// window used for dialogue attribution. Each matching quote still needs its
/// own pronoun tag and antecedent.
pub fn folded_dialogue_speaker_candidates(
    text: &str,
    resolver: &CharacterMentionResolver,
) -> BTreeSet<String> {
    let mut candidates = BTreeSet::new();
    crate::voice::drift::visit_dialogue_antecedents(text, |previous| {
        let folded = normalize_name_spacing(previous);
        if folded != previous.trim()
            && let Some(character_id) = resolver.sole_named_character(&folded)
        {
            candidates.insert(character_id);
        }
    });
    candidates
}

fn local_dialogue_antecedent(
    previous: &str,
    aliases: &[String],
    character_id: &str,
    resolver: &CharacterMentionResolver,
    attribution: DialogueAttribution,
) -> bool {
    // The adjacent sentence is already bounded, and its offsets are used
    // only to compare name spans inside the same normalized text.
    let folded = normalize_name_spacing(previous);
    if matches!(attribution, DialogueAttribution::FoldedPronounOnly)
        && (folded == previous.trim() || resolver.mentions(previous, character_id))
    {
        return false;
    }
    explicit_subject_tail(&folded, aliases, false).is_some_and(|tail| {
        // A possessor and a coordinate subject do not uniquely establish the speaker.
        tail.starts_with(char::is_whitespace)
            && tail
                .split_whitespace()
                .next()
                .is_some_and(|word| !matches!(word.to_ascii_lowercase().as_str(), "and" | "or"))
    }) && resolver.sole_named_character(&folded).as_deref() == Some(character_id)
}

fn is_dialogue(text: &str, range: TextByteRange) -> bool {
    let sentence = &text[range.start..range.end];
    let trimmed = sentence.trim_start();
    if trimmed.starts_with('"') || trimmed.starts_with('“') {
        return true;
    }
    if sentence.chars().filter(|ch| *ch == '"').count() % 2 == 1 {
        return true;
    }
    let mut inside = false;
    for ch in text[..range.start].chars() {
        match ch {
            '"' => inside = !inside,
            '“' => inside = true,
            '”' => inside = false,
            _ => {}
        }
    }
    inside
}

fn context_quote(text: &str, range: TextByteRange) -> String {
    text[range.start..range.end].trim().to_string()
}

fn finding(
    check_type: &str,
    severity: ClaimValidationSeverity,
    message: String,
    range: TextByteRange,
    entity_ids: Vec<String>,
    evidence: String,
    dedup_key: String,
) -> ClaimValidationFindingV1 {
    ClaimValidationFindingV1 {
        check_type: check_type.to_string(),
        severity,
        message,
        byte_range: Some(range),
        entity_ids,
        lane: ClaimValidationLane::Deterministic,
        evidence_quote: Some(evidence),
        dedup_key,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum AttributeFamily {
    EyeColor,
    HairColor,
    SkinColor,
    Handedness,
    Height,
    Scar,
    Build,
    Sight,
    BodyPartLoss,
    Credential,
    BodySide,
}

fn attribute_families(key: &str) -> Vec<AttributeFamily> {
    let normalized = key
        .to_ascii_lowercase()
        .replace(['-', '_'], " ")
        .split_whitespace()
        .collect::<Vec<_>>()
        .join(" ");
    let has = |word: &str| contains_word(&normalized, word);
    let mut families = Vec::new();
    let color_word = has("color") || has("colour") || has("tone") || has("shade");
    if color_word && (has("eye") || has("eyes") || has("gaze")) {
        families.push(AttributeFamily::EyeColor);
    }
    if color_word && (has("hair") || has("locks") || has("mane")) {
        families.push(AttributeFamily::HairColor);
    }
    if color_word && (has("skin") || has("complexion")) {
        families.push(AttributeFamily::SkinColor);
    }
    if has("handed")
        || has("handedness")
        || has("dominant")
        || (has("hand") && (has("writing") || has("writes") || has("dominant")))
    {
        families.push(AttributeFamily::Handedness);
    }
    if has("height") || has("stature") {
        families.push(AttributeFamily::Height);
    }
    if has("scar") || has("scars") || has("scarred") || has("scarring") {
        families.push(AttributeFamily::Scar);
    }
    if has("build") || has("physique") || has("frame") || (has("body") && has("type")) {
        families.push(AttributeFamily::Build);
    }
    if has("sight")
        || has("vision")
        || has("eyesight")
        || has("blind")
        || has("eye")
        || has("eyes")
        || has("gaze")
    {
        families.push(AttributeFamily::Sight);
    }
    if has("finger") || has("fingers") || has("amputat") {
        families.push(AttributeFamily::BodyPartLoss);
    }
    if has("badge")
        || has("clearance")
        || has("rank")
        || has("status")
        || has("tier")
        || has("grade")
    {
        families.push(AttributeFamily::Credential);
    }
    if has("eye")
        || has("eyebrow")
        || has("forearm")
        || has("arm")
        || has("leg")
        || has("hand")
        || has("shoulder")
        || has("face")
    {
        families.push(AttributeFamily::BodySide);
    }
    families
}

fn family_heads(family: AttributeFamily) -> &'static [&'static str] {
    match family {
        AttributeFamily::EyeColor => &["eye", "eyes", "gaze", "irises", "pupils"],
        AttributeFamily::HairColor => &["hair", "locks", "mane"],
        AttributeFamily::SkinColor => &["skin", "complexion"],
        AttributeFamily::Handedness => &["hand", "hands", "handed", "writes", "writing", "grip"],
        AttributeFamily::Height => &[
            "height",
            "stature",
            "tall",
            "short",
            "small",
            "little",
            "diminutive",
            "shoulder",
            "waist",
            "knee",
            "reach",
            "duck",
            "stoop",
            "bend",
            "crouch",
            "feet",
            "foot",
            "cm",
            "centimeter",
            "centimetre",
            "meter",
            "metre",
        ],
        AttributeFamily::Scar => &[
            "scar", "scars", "scarred", "scarring", "skin", "face", "cheek", "jaw",
        ],
        AttributeFamily::Build => &[
            "build", "frame", "physique", "body", "broad", "slender", "wiry", "muscular", "stocky",
            "heavyset", "thin",
        ],
        AttributeFamily::Sight => &[
            "sight", "vision", "eyesight", "eye", "eyes", "blind", "sighted", "see", "sees", "saw",
            "look", "looks", "clear", "bright",
        ],
        AttributeFamily::BodyPartLoss => &["finger", "fingers", "hand", "hands", "lost", "missing"],
        AttributeFamily::Credential => &["badge", "clearance", "rank", "status", "tier", "grade"],
        AttributeFamily::BodySide => &[
            "eye", "eyes", "eyebrow", "forearm", "arm", "leg", "hand", "shoulder", "face",
        ],
    }
}

fn attribute_head_tokens(key: &str, subject_names: &[String]) -> Vec<String> {
    let names: Vec<String> = subject_names.iter().flat_map(|name| tokens(name)).collect();
    tokens(key)
        .into_iter()
        .map(|token| stem(&token))
        .filter(|token| {
            token.len() >= 3
                && !STOPWORDS.contains(&token.as_str())
                && !GENERIC_TITLES.contains(&token.as_str())
                && !names.contains(token)
        })
        .collect()
}

/// Deterministic unkeyed attribute contradiction: subject + attribute head +
/// an explicit value antonym in the same narration sentence.
pub fn detect_attribute_prose_contradiction(
    scene: &SceneValidationInputV1<'_>,
    fact: &AttributeValidationFactV1,
) -> Option<ClaimValidationFindingV1> {
    if fact.key.trim().is_empty() || fact.value.trim().is_empty() {
        return None;
    }
    let canonical = fact.value.to_ascii_lowercase();
    let mut families = attribute_families(&fact.key);
    if !families.contains(&AttributeFamily::Sight)
        && ["blind", "sighted", "partially sighted"]
            .iter()
            .any(|word| contains_phrase(&canonical, word))
    {
        families.push(AttributeFamily::Sight);
    }
    if !families.contains(&AttributeFamily::BodyPartLoss)
        && ["finger", "fingers", "missing", "amputat"]
            .iter()
            .any(|word| contains_inflected_word(&canonical, word))
    {
        families.push(AttributeFamily::BodyPartLoss);
    }
    if !families.contains(&AttributeFamily::BodySide)
        && (contains_word(&canonical, "left") || contains_word(&canonical, "right"))
        && [
            "eye", "eyebrow", "forearm", "arm", "leg", "hand", "shoulder", "face",
        ]
        .iter()
        .any(|word| contains_inflected_word(&canonical, word))
    {
        families.push(AttributeFamily::BodySide);
    }
    let canonical_prosthetic = visible_terms(&canonical, PROSTHETIC_TERMS);
    let canonical_organic = visible_terms(&canonical, ORGANIC_TERMS);
    let canonical_colors = visible_terms(&canonical, COLOR_TERMS);
    if canonical_prosthetic.is_empty()
        && canonical_organic.is_empty()
        && canonical_colors.is_empty()
        && families.is_empty()
    {
        return None;
    }
    let mut heads = attribute_head_tokens(&fact.key, &fact.subject_names);
    for family in &families {
        heads.extend(family_heads(*family).iter().map(|head| (*head).to_string()));
    }
    heads.sort();
    heads.dedup();
    if heads.is_empty() {
        return None;
    }
    let mut subject_mentioned_earlier = false;
    for range in sentence_spans(scene.text) {
        if is_dialogue(scene.text, range) {
            continue;
        }
        let sentence = &scene.text[range.start..range.end];
        let lower = sentence.to_ascii_lowercase();
        let subject_present = fact
            .subject_names
            .iter()
            .any(|name| contains_phrase(sentence, name))
            || (fact.first_person_subject
                && crate::character_mentions::first_person_narration(sentence));
        let pronoun_subject = !subject_present
            && subject_mentioned_earlier
            && families.contains(&AttributeFamily::Height)
            && ["he", "she", "they"]
                .iter()
                .any(|pronoun| contains_word(&lower, pronoun));
        if subject_present {
            subject_mentioned_earlier = true;
        }
        if !subject_present && !pronoun_subject {
            continue;
        }
        if contains_any(&lower, IRREALIS_MARKERS).is_some() {
            continue;
        }
        let negated = NEGATION_MARKERS
            .iter()
            .filter(|marker| **marker != "instead of " && **marker != "rather than ")
            .any(|marker| contains_phrase(&lower, marker));
        if negated
            && !families
                .iter()
                .any(|family| matches!(family, AttributeFamily::Height | AttributeFamily::Scar))
        {
            continue;
        }
        let lower_sentence = sentence.to_ascii_lowercase();
        if !heads
            .iter()
            .any(|head| contains_inflected_word(&lower_sentence, head))
        {
            continue;
        }
        let numeric_height_verified = families.contains(&AttributeFamily::Height)
            && height_measurement_belongs_to_subject(sentence, fact);
        let mut canonical_terms = Vec::new();
        let mut prose_terms = Vec::new();
        if !canonical_prosthetic.is_empty()
            && let Some(term) = contains_any(&lower, ORGANIC_TERMS)
        {
            canonical_terms.extend(canonical_prosthetic.clone());
            prose_terms.push(term);
        }
        if !canonical_organic.is_empty()
            && let Some(term) = contains_any(&lower, PROSTHETIC_TERMS)
        {
            canonical_terms.extend(canonical_organic.clone());
            prose_terms.push(term);
        }
        if families.is_empty()
            && canonical_terms.is_empty()
            && !canonical_colors.is_empty()
            && let Some(term) = contains_any(&lower, COLOR_TERMS)
            && !canonical_colors.contains(&term)
        {
            canonical_terms.extend(canonical_colors.clone());
            prose_terms.push(term);
        }
        for family in &families {
            if !canonical_terms.is_empty() {
                break;
            }
            if !family_heads(*family)
                .iter()
                .any(|head| contains_inflected_word(&lower_sentence, head))
            {
                continue;
            }
            let contradiction = if *family == AttributeFamily::Handedness {
                handedness_side(&canonical)
                    .zip(subject_handedness(&lower, fact))
                    .filter(|(expected, found)| expected != found)
                    .map(|(expected, found)| (expected.to_string(), found.to_string()))
            } else {
                family_contradiction(
                    *family,
                    &fact.key,
                    &canonical,
                    &lower,
                    numeric_height_verified,
                )
            };
            if let Some((expected, found)) = contradiction {
                canonical_terms.push(expected);
                prose_terms.push(found);
            }
        }
        if canonical_terms.is_empty() {
            continue;
        }
        let quote = context_quote(scene.text, range);
        let message = format!(
            "book {} chapter {} scene {}: '{}' conflicts with canonical value '{}' (prose says '{}': {})",
            scene.book_number,
            scene.chapter_number,
            scene.scene_order,
            fact.key.trim(),
            fact.value.trim(),
            prose_terms.join(", "),
            quote
        );
        return Some(finding(
            "canonical_fact_prose_drift",
            ClaimValidationSeverity::Warning,
            message,
            range,
            std::iter::once(fact.fact_id.clone())
                .chain(fact.subject_id.clone())
                .chain(std::iter::once(scene.scene_id.to_string()))
                .collect(),
            quote,
            format!(
                "attribute:{}:{}:{}",
                fact.fact_id,
                scene.scene_id,
                prose_terms.join(",")
            ),
        ));
    }
    None
}

fn earliest_phrase_index(haystack: &str, phrases: &[String]) -> Option<(usize, usize)> {
    let lower = haystack.to_ascii_lowercase();
    phrases
        .iter()
        .filter_map(|phrase| {
            let phrase = phrase.trim().to_ascii_lowercase();
            if phrase.is_empty() {
                return None;
            }
            lower.find(&phrase).map(|index| (index, phrase.len()))
        })
        .min_by_key(|(index, _)| *index)
}

fn contains_inflected_word(haystack: &str, head: &str) -> bool {
    let head = head.to_ascii_lowercase();
    if head.is_empty() {
        return false;
    }
    haystack
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|token| !token.is_empty())
        .any(|token| {
            let token = token.to_ascii_lowercase();
            token == head
                || stem(&token) == stem(&head)
                || (token.len() > head.len()
                    && token.starts_with(&head)
                    && matches!(
                        &token[head.len()..],
                        "s" | "es" | "ed" | "ing" | "er" | "est" | "red" | "ness"
                    ))
        })
}

fn family_contradiction(
    family: AttributeFamily,
    key: &str,
    canonical: &str,
    prose: &str,
    numeric_height_verified: bool,
) -> Option<(String, String)> {
    match family {
        AttributeFamily::EyeColor | AttributeFamily::HairColor | AttributeFamily::SkinColor => {
            let canonical_colors = visible_terms(canonical, COLOR_TERMS);
            if canonical_colors.is_empty() {
                return None;
            }
            let term = contains_any(prose, COLOR_TERMS)?;
            if canonical_colors.contains(&term) {
                return None;
            }
            Some((canonical_colors.join(","), term))
        }
        // Handedness is evaluated against the subject's own claim, not a sentence-wide value.
        AttributeFamily::Handedness => None,
        AttributeFamily::Height => {
            if numeric_height_verified
                && let (Some(canonical_inches), Some(prose_inches)) =
                    (parse_height_inches(canonical), parse_height_inches(prose))
            {
                if (canonical_inches - prose_inches).abs() > 1.0 {
                    return Some((
                        format!("{canonical_inches:.0} in"),
                        format!("{prose_inches:.0} in"),
                    ));
                }
                return None;
            }
            let canonical_height = height_side(canonical)?;
            let prose_height = height_side(prose)?;
            (canonical_height != prose_height)
                .then(|| (canonical_height.to_string(), prose_height.to_string()))
        }
        AttributeFamily::Scar => {
            let canonical_side = body_side(canonical);
            let prose_side = body_side(prose);
            if let (Some(canonical_side), Some(prose_side)) = (canonical_side, prose_side)
                && canonical_side != prose_side
            {
                return Some((canonical_side.to_string(), prose_side.to_string()));
            }
            let canonical_scarred = scar_state(canonical).or_else(|| {
                let trimmed = canonical.trim();
                (!trimmed.is_empty()
                    && !contains_phrase(trimmed, "no scar")
                    && !contains_phrase(trimmed, "no scars")
                    && !["none", "clear", "unscarred", "unblemished"]
                        .iter()
                        .any(|word| contains_word(trimmed, word)))
                .then_some("scarred")
            })?;
            let prose_scarred = scar_state(prose)?;
            (canonical_scarred != prose_scarred)
                .then(|| (canonical_scarred.to_string(), prose_scarred.to_string()))
        }
        AttributeFamily::Build => {
            let canonical_build = build_side(canonical)?;
            let prose_build = build_side(prose)?;
            (canonical_build != prose_build)
                .then(|| (canonical_build.to_string(), prose_build.to_string()))
        }
        AttributeFamily::Sight => {
            let canonical_sight = sight_state(canonical)?;
            let prose_sight = sight_state(prose)?;
            (canonical_sight != prose_sight)
                .then(|| (canonical_sight.to_string(), prose_sight.to_string()))
        }
        AttributeFamily::BodyPartLoss => {
            let canonical_count = lost_finger_count(canonical)?;
            let canonical_side = body_side(canonical).or_else(|| body_side(key));
            let prose_side = body_side(prose);
            if canonical_side.is_some() && prose_side.is_some() && canonical_side != prose_side {
                return None;
            }
            // A hand has five digits; an explicit ten-finger/whole-character
            // fact uses ten. Never subtract an unbounded parsed count.
            let capacity: usize = if canonical_count >= 10 { 10 } else { 5 };
            let remaining = capacity.saturating_sub(canonical_count.min(capacity));
            if let Some(prose_loss) = lost_finger_count(prose) {
                if prose_loss == canonical_count {
                    return None;
                }
                return Some((canonical_count.to_string(), prose_loss.to_string()));
            }
            if let Some(prose_total) = finger_total(prose)
                && prose_total > remaining
            {
                return Some((canonical_count.to_string(), prose_total.to_string()));
            }
            None
        }
        AttributeFamily::Credential => {
            let canonical_tokens = hyphenated_tokens(canonical);
            let prose_tokens = hyphenated_tokens(prose);
            if canonical_tokens.is_empty()
                || prose_tokens.is_empty()
                || prose_tokens
                    .iter()
                    .any(|token| canonical_tokens.contains(token))
            {
                return None;
            }
            Some((canonical_tokens.join(","), prose_tokens.join(",")))
        }
        AttributeFamily::BodySide => {
            let canonical_side = body_side(canonical)?;
            let prose_first_eye_side = first_eye_side(prose);
            if let Some(prose_side) = prose_first_eye_side {
                return (canonical_side != prose_side)
                    .then(|| (canonical_side.to_string(), prose_side.to_string()));
            }
            let prose_side = body_side(prose)?;
            (canonical_side != prose_side)
                .then(|| (canonical_side.to_string(), prose_side.to_string()))
        }
    }
}

// The lead may be fronted context, but an object of another actor's
// predicate cannot supply the subject of this claim.
fn explicit_subject_tail<'a>(
    sentence: &'a str,
    aliases: &[String],
    first_person: bool,
) -> Option<&'a str> {
    let sentence = sentence.trim_start();
    let framed = sentence.split_once(',').and_then(|(prefix, rest)| {
        let lead = prefix.split_whitespace().next()?;
        [
            "after", "at", "before", "beside", "by", "during", "in", "near", "on", "with",
        ]
        .iter()
        .any(|word| lead.eq_ignore_ascii_case(word))
        .then(|| rest.trim_start())
    });
    for lead in std::iter::once(sentence).chain(framed) {
        for name in aliases
            .iter()
            .map(String::as_str)
            .chain(first_person.then_some("I"))
        {
            let Some(prefix) = lead.get(..name.len()) else {
                continue;
            };
            let tail = &lead[name.len()..];
            if prefix.eq_ignore_ascii_case(name)
                && tail.starts_with(|ch: char| ch.is_whitespace() || ch == '\'' || ch == '’')
            {
                return Some(tail);
            }
        }
    }
    None
}

fn after_subject_adverbs(text: &str) -> &str {
    let mut tail = text.trim_start();
    while let Some((word, rest)) = tail.split_once(char::is_whitespace) {
        if !((word.ends_with("ly") && word.starts_with(char::is_lowercase))
            || ["already", "also", "often", "still", "then"]
                .iter()
                .any(|adverb| word.eq_ignore_ascii_case(adverb)))
        {
            break;
        }
        tail = rest.trim_start();
    }
    tail
}

fn subject_handedness(sentence: &str, fact: &AttributeValidationFactV1) -> Option<&'static str> {
    let local = sentence.split([';', ',']).next()?.trim_start();
    if fact.first_person_subject && local.to_ascii_lowercase().starts_with("my ") {
        return hand_side_at_start(&local[3..]);
    }
    let tail = explicit_subject_tail(sentence, &fact.subject_names, fact.first_person_subject)?;
    if let Some(owned) = tail
        .strip_prefix("'s ")
        .or_else(|| tail.strip_prefix("’s "))
    {
        return hand_side_at_start(owned);
    }
    let predicate = after_subject_adverbs(tail);
    let (verb, object) = predicate.split_once(char::is_whitespace)?;
    let object = object.trim_start();
    if matches!(verb, "am" | "is" | "was" | "were" | "are") {
        let value = after_subject_adverbs(object)
            .trim_end_matches(|ch: char| !ch.is_alphanumeric() && ch != '-');
        return match value.split([';', ',']).next()?.trim() {
            "left-handed" | "left handed" => Some("left"),
            "right-handed" | "right handed" => Some("right"),
            "ambidextrous" => Some("ambidextrous"),
            _ => None,
        };
    }
    if !matches!(
        verb,
        "wrote"
            | "write"
            | "writes"
            | "signed"
            | "sign"
            | "signs"
            | "raised"
            | "raise"
            | "raises"
            | "held"
            | "hold"
            | "holds"
            | "waved"
            | "wave"
            | "waves"
            | "used"
            | "use"
            | "uses"
            | "gripped"
            | "grips"
            | "grip"
    ) {
        return None;
    }
    let words: Vec<_> = object
        .split([';', ','])
        .next()?
        .split_whitespace()
        .take_while(|word| !matches!(*word, "and" | "but" | "while" | "though" | "as" | "until"))
        .collect();
    words.windows(3).find_map(|words| {
        if matches!(words[0], "my" | "his" | "her" | "their") {
            direct_hand_side(words[1], words[2])
        } else {
            None
        }
    })
}

fn hand_side_at_start(phrase: &str) -> Option<&'static str> {
    let mut words = phrase.split_whitespace();
    let side = direct_hand_side(words.next()?, words.next()?)?;
    // Possession of a body part alone is insufficient. Require its use.
    matches!(
        words.next()?,
        "held"
            | "holds"
            | "raised"
            | "raises"
            | "gripped"
            | "grips"
            | "wrote"
            | "writes"
            | "signed"
            | "signs"
            | "waved"
            | "waves"
    )
    .then_some(side)
}

fn direct_hand_side(side: &str, hand: &str) -> Option<&'static str> {
    if hand.trim_end_matches(|ch: char| ch.is_ascii_punctuation()) != "hand" {
        return None;
    }
    match side {
        "left" => Some("left"),
        "right" => Some("right"),
        _ => None,
    }
}

fn handedness_side(text: &str) -> Option<&'static str> {
    if contains_word(text, "ambidextrous") {
        return Some("ambidextrous");
    }
    // Prefer an explicit handedness phrase; then a side directly attached to
    // "hand". This avoids treating an unrelated "right" elsewhere in the same
    // sentence (e.g. "left-handed ... right") as ambiguity.
    for (side, phrases) in [
        ("left", ["left-handed", "left handed"]),
        ("right", ["right-handed", "right handed"]),
    ] {
        if phrases.iter().any(|phrase| contains_phrase(text, phrase)) {
            return Some(side);
        }
    }
    let mentions_hand = ["hand", "hands", "writes", "writing", "grip", "dominant"]
        .iter()
        .any(|word| contains_inflected_word(text, word));
    if mentions_hand {
        let left_hand = ["left hand", "left-hand", "left hands"]
            .iter()
            .any(|phrase| contains_phrase(text, phrase));
        let right_hand = ["right hand", "right-hand", "right hands"]
            .iter()
            .any(|phrase| contains_phrase(text, phrase));
        match (left_hand, right_hand) {
            (true, false) => return Some("left"),
            (false, true) => return Some("right"),
            _ => {}
        }
    }
    let left = contains_inflected_word(text, "left");
    let right = contains_inflected_word(text, "right");
    if contains_word(text, "left") && !mentions_hand {
        return Some("left");
    }
    if contains_word(text, "right") && !mentions_hand {
        return Some("right");
    }
    if !mentions_hand {
        return None;
    }
    match (left, right) {
        (true, false) => Some("left"),
        (false, true) => Some("right"),
        _ => None,
    }
}

fn height_side(text: &str) -> Option<&'static str> {
    let not_tall = [
        "not tall",
        "isn't tall",
        "is not tall",
        "wasn't tall",
        "was not tall",
    ]
    .iter()
    .any(|phrase| contains_phrase(text, phrase));
    let not_short = [
        "not short",
        "isn't short",
        "is not short",
        "wasn't short",
        "was not short",
    ]
    .iter()
    .any(|phrase| contains_phrase(text, phrase));
    if not_tall {
        return Some("short");
    }
    if not_short {
        return Some("tall");
    }
    let relational_short = [
        "waist-high",
        "waist high",
        "knee-high",
        "knee high",
        "shoulder-high",
        "shoulder high",
        "head shorter",
        "foot shorter",
        "came up to",
        "barely reached",
        "reached only",
        "reached barely",
        "could not reach",
        "couldn't reach",
        "needed a stool",
        "needed a step",
        "stood on tiptoe",
        "on her toes",
        "on his toes",
        "had to climb",
    ]
    .iter()
    .any(|phrase| contains_phrase(text, phrase));
    if relational_short {
        return Some("short");
    }
    let relational_tall = [
        "towered over",
        "head and shoulders above",
        "ducked under",
        "stooped under",
        "had to duck",
        "had to stoop",
    ]
    .iter()
    .any(|phrase| contains_phrase(text, phrase));
    if relational_tall {
        return Some("tall");
    }
    let tall = contains_inflected_word(text, "tall") || contains_word(text, "towering");
    let short = contains_inflected_word(text, "short")
        || contains_word(text, "petite")
        || contains_word(text, "small")
        || contains_word(text, "little")
        || contains_word(text, "diminutive")
        || contains_word(text, "stunted")
        || contains_word(text, "undersized");
    match (tall, short) {
        (true, false) => Some("tall"),
        (false, true) => Some("short"),
        _ => None,
    }
}

fn body_side(text: &str) -> Option<&'static str> {
    let left = contains_inflected_word(text, "left");
    let right = contains_inflected_word(text, "right");
    match (left, right) {
        (true, false) => Some("left"),
        (false, true) => Some("right"),
        _ => None,
    }
}

fn scar_state(text: &str) -> Option<&'static str> {
    if [
        "never existed",
        "was gone",
        "is gone",
        "had gone",
        "vanished",
        "healed",
        "faded",
        "no longer",
    ]
    .iter()
    .any(|phrase| contains_phrase(text, phrase))
    {
        return Some("unscarred");
    }
    let scarred = [
        "scar", "scars", "scarred", "scarring", "mark", "seam", "blemish", "pucker", "notch",
    ]
    .iter()
    .any(|word| contains_inflected_word(text, word));
    let clear = [
        "unscarred",
        "unmarred",
        "unblemished",
        "unmarked",
        "smooth",
        "flawless",
        "clear",
    ]
    .iter()
    .any(|word| contains_inflected_word(text, word))
        || contains_phrase(text, "no scar")
        || contains_phrase(text, "no scars")
        || contains_phrase(text, "without a scar")
        || contains_phrase(text, "not scarred")
        || contains_phrase(text, "never scarred");
    match (scarred, clear) {
        (true, false) => Some("scarred"),
        (false, true) => Some("unscarred"),
        _ => None,
    }
}

fn build_side(text: &str) -> Option<&'static str> {
    let broad = [
        "broad", "heavyset", "stocky", "muscular", "bulky", "thickset",
    ];
    let slender = ["slender", "thin", "wiry", "lithe", "slight", "lean"];
    let broad_hit = broad.iter().any(|word| contains_inflected_word(text, word));
    let slender_hit = slender
        .iter()
        .any(|word| contains_inflected_word(text, word));
    match (broad_hit, slender_hit) {
        (true, false) => Some("broad"),
        (false, true) => Some("slender"),
        _ => None,
    }
}

fn number_word(token: &str) -> Option<f64> {
    Some(match token {
        "zero" => 0.0,
        "one" => 1.0,
        "two" => 2.0,
        "three" => 3.0,
        "four" => 4.0,
        "five" => 5.0,
        "six" => 6.0,
        "seven" => 7.0,
        "eight" => 8.0,
        "nine" => 9.0,
        "ten" => 10.0,
        "eleven" => 11.0,
        "twelve" => 12.0,
        "thirteen" => 13.0,
        "fourteen" => 14.0,
        "fifteen" => 15.0,
        "sixteen" => 16.0,
        "seventeen" => 17.0,
        "eighteen" => 18.0,
        "nineteen" => 19.0,
        "twenty" => 20.0,
        "thirty" => 30.0,
        "forty" => 40.0,
        "fifty" => 50.0,
        "sixty" => 60.0,
        "seventy" => 70.0,
        "eighty" => 80.0,
        "ninety" => 90.0,
        "hundred" => 100.0,
        _ => return None,
    })
}

fn normalize_height_number_words(text: &str) -> String {
    text.split_whitespace()
        .map(|token| {
            let cleaned = token.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '.');
            number_word(&cleaned.to_ascii_lowercase())
                .map(|number| number.to_string())
                .unwrap_or_else(|| token.to_string())
        })
        .collect::<Vec<_>>()
        .join(" ")
}

fn parse_height_measurement(text: &str) -> Option<(f64, usize, usize)> {
    let normalized = normalize_height_number_words(&text.to_ascii_lowercase());
    let cm = regex::Regex::new(r"(\d+(?:\.\d+)?)\s*(?:cm|centimet(?:er|re)s?)")
        .ok()?
        .captures(&normalized);
    if let Some(captures) = cm
        && let Some(value) = captures.get(1).and_then(|m| m.as_str().parse::<f64>().ok())
        && let Some(full) = captures.get(0)
    {
        return Some((value / 2.54, full.start(), full.end()));
    }
    let meters = regex::Regex::new(r"(\d+(?:\.\d+)?)\s*(?:m|meters?|metres?)\b")
        .ok()?
        .captures(&normalized);
    if let Some(captures) = meters
        && let Some(value) = captures.get(1).and_then(|m| m.as_str().parse::<f64>().ok())
        && let Some(full) = captures.get(0)
    {
        return Some((value * 39.370_078_740_157_48, full.start(), full.end()));
    }
    let feet = regex::Regex::new(
        r#"(\d+(?:\.\d+)?)\s*(?:'|ft|feet|foot)\s*(?:(\d+(?:\.\d+)?)\s*(?:"|inch|inches)?)?"#,
    )
    .ok()?
    .captures(&normalized)?;
    let feet_value = feet.get(1)?.as_str().parse::<f64>().ok()?;
    let inches_value = feet
        .get(2)
        .and_then(|m| m.as_str().parse::<f64>().ok())
        .unwrap_or(0.0);
    let full = feet.get(0)?;
    Some((feet_value * 12.0 + inches_value, full.start(), full.end()))
}

fn parse_height_inches(text: &str) -> Option<f64> {
    parse_height_measurement(text).map(|(value, _, _)| value)
}

fn height_measurement_belongs_to_subject(sentence: &str, fact: &AttributeValidationFactV1) -> bool {
    let normalized_case = normalize_height_number_words(sentence);
    let normalized = normalized_case.to_ascii_lowercase();
    let Some((_, measurement_start, measurement_end)) = parse_height_measurement(&normalized)
    else {
        return false;
    };
    let Some((subject_start, subject_end)) = subject_position(&normalized, fact) else {
        return false;
    };
    let (between_case, gap) = if measurement_start >= subject_end {
        (
            &normalized_case[subject_end..measurement_start],
            measurement_start - subject_end,
        )
    } else if subject_start >= measurement_end {
        (
            &normalized_case[measurement_end..subject_start],
            subject_start - measurement_end,
        )
    } else {
        return false;
    };
    if gap > 80 {
        return false;
    }
    // The word immediately before the number must express stature, not merely
    // appear somewhere before it ("was carrying a five foot ladder").
    let before_measurement = normalized[..measurement_start]
        .trim_end_matches(|ch: char| !ch.is_alphanumeric() && !ch.is_whitespace());
    let relation_word = before_measurement
        .split_whitespace()
        .next_back()
        .unwrap_or_default()
        .trim_matches(|ch: char| !ch.is_alphanumeric())
        .to_ascii_lowercase();
    if !matches!(
        relation_word.as_str(),
        "stood"
            | "stands"
            | "stand"
            | "was"
            | "were"
            | "is"
            | "are"
            | "measured"
            | "measures"
            | "height"
            | "stature"
    ) {
        return false;
    }
    // A measured object noun after the number ("five foot ladder", "five feet
    // of rope", "five feet from the door") is not a height assertion. Accept a
    // sentence boundary or an explicit height qualifier/unit follow-up.
    let after_measurement = normalized[measurement_end..]
        .split(|ch: char| ch.is_ascii_punctuation() || ch == '\n')
        .next()
        .unwrap_or_default()
        .trim();
    if let Some(first) = after_measurement.split_whitespace().next() {
        let first = first
            .trim_matches(|ch: char| !ch.is_alphanumeric())
            .to_ascii_lowercase();
        if !matches!(
            first.as_str(),
            "tall" | "short" | "in" | "inch" | "inches" | "and" | "with"
        ) {
            return false;
        }
    }
    // A different capitalized name between the subject and the measurement
    // means the measurement likely belongs to that person, not the subject.
    let another_name = between_case.split_whitespace().any(|token| {
        let token = token.trim_matches(|ch: char| !ch.is_alphanumeric());
        token.chars().next().is_some_and(char::is_uppercase)
            && !fact
                .subject_names
                .iter()
                .any(|name| name.eq_ignore_ascii_case(token))
    });
    !another_name
}

fn subject_position(text: &str, fact: &AttributeValidationFactV1) -> Option<(usize, usize)> {
    let lower = text.to_ascii_lowercase();
    for name in &fact.subject_names {
        let name = name.to_ascii_lowercase();
        if let Some(start) = lower.find(&name) {
            return Some((start, start + name.len()));
        }
    }
    if fact.first_person_subject {
        let mut offset = 0usize;
        for token in lower.split_inclusive(|ch: char| !ch.is_alphanumeric()) {
            let cleaned = token.trim_matches(|ch: char| !ch.is_alphanumeric());
            if matches!(cleaned, "i" | "me" | "my" | "mine" | "myself") {
                let start = offset + token.find(cleaned).unwrap_or(0);
                return Some((start, start + cleaned.len()));
            }
            offset += token.len();
        }
    }
    None
}

fn sight_state(text: &str) -> Option<&'static str> {
    if ["partially sighted", "partial sight", "low vision"]
        .iter()
        .any(|phrase| contains_phrase(text, phrase))
    {
        return Some("partially sighted");
    }
    // Clear/bright/seeing descriptors assert usable sight even when the prose
    // also repeats the word "blind" ("his blind eye was clear and brown").
    if [
        "clear",
        "bright",
        "seeing",
        "open",
        "sighted",
        "can see",
        "could see",
        "saw",
        "sees",
        "see",
    ]
    .iter()
    .any(|phrase| contains_phrase(text, phrase))
    {
        return Some("sighted");
    }
    if [
        "blind",
        "no sight",
        "cannot see",
        "can't see",
        "could not see",
        "couldn't see",
    ]
    .iter()
    .any(|phrase| contains_phrase(text, phrase))
    {
        return Some("blind");
    }
    None
}

fn lost_finger_count(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    if !["lost", "missing", "amputat"]
        .iter()
        .any(|word| contains_inflected_word(&lower, word))
        || !contains_inflected_word(&lower, "finger")
    {
        return None;
    }
    for (word, count) in [
        ("one", 1),
        ("two", 2),
        ("three", 3),
        ("four", 4),
        ("five", 5),
        ("all", 5),
        ("ten", 10),
    ] {
        if contains_word(&lower, word) {
            return Some(count);
        }
    }
    Some(5)
}

fn finger_total(text: &str) -> Option<usize> {
    let lower = text.to_ascii_lowercase();
    if !contains_inflected_word(&lower, "finger") {
        return None;
    }
    for (word, count) in [
        ("one", 1),
        ("two", 2),
        ("three", 3),
        ("four", 4),
        ("five", 5),
        ("ten", 10),
        ("all", 5),
    ] {
        if contains_word(&lower, word) {
            return Some(count);
        }
    }
    None
}

fn hyphenated_tokens(text: &str) -> Vec<String> {
    text.split_whitespace()
        .map(|token| token.trim_matches(|ch: char| !ch.is_alphanumeric() && ch != '-'))
        .filter(|token| token.contains('-') && token.len() >= 4)
        .map(|token| token.to_ascii_lowercase())
        .collect()
}

fn first_eye_side(text: &str) -> Option<&'static str> {
    let lower = text.to_ascii_lowercase();
    let left = lower.find("left eye");
    let right = lower.find("right eye");
    match (left, right) {
        (Some(l), Some(r)) if l < r => Some("left"),
        (Some(_), Some(_)) => Some("right"),
        (Some(_), None) => Some("left"),
        (None, Some(_)) => Some("right"),
        _ => None,
    }
}

fn visible_terms(haystack: &str, terms: &[&str]) -> Vec<String> {
    terms
        .iter()
        .filter(|term| contains_phrase(haystack, term))
        .map(|term| (*term).to_string())
        .collect()
}

// ── deterministic knowledge paraphrase lane ──────────────────────────────

fn distinctive_tokens(text: &str, excluded_names: &[String]) -> Vec<String> {
    let excluded: Vec<String> = excluded_names
        .iter()
        .flat_map(|name| tokens(name))
        .map(|token| stem(&token))
        .collect();
    let mut out = Vec::new();
    for token in tokens(text) {
        let stemmed = stem(&token);
        if stemmed.len() < 4
            || STOPWORDS.contains(&stemmed.as_str())
            || GENERIC_TITLES.contains(&stemmed.as_str())
            || excluded.contains(&stemmed)
            || out.contains(&stemmed)
        {
            continue;
        }
        out.push(stemmed);
    }
    out
}

const KNOWLEDGE_PREDICATES: &[&str] = &["knew", "know", "knows", "learned", "known"];
const HEARING_PREDICATES: &[&str] = &["heard", "hears", "hear"];
const SPOKEN_INFINITIVES: &[&str] = &["say", "speak", "whisper", "announce", "reply", "remark"];

fn is_knowledge_predicate(word: &str) -> bool {
    LEAK_VERBS.contains(&word) || KNOWLEDGE_PREDICATES.contains(&word)
}

fn begins_with_known_actor(clause: &str, cast: &CharacterMentionResolver) -> bool {
    cast.mentioned_ids(clause)
        .iter()
        .any(|actor| explicit_subject_tail(clause, cast.aliases_for(actor), false).is_some())
}

fn subject_pronoun(word: &str) -> bool {
    matches!(
        word,
        "i" | "you"
            | "he"
            | "she"
            | "it"
            | "we"
            | "they"
            | "someone"
            | "somebody"
            | "anyone"
            | "anybody"
            | "everyone"
            | "everybody"
            | "nobody"
    )
}

fn has_independent_subject(
    clause: &str,
    cast: Option<&CharacterMentionResolver>,
    punctuated: bool,
) -> bool {
    if cast.is_some_and(|cast| begins_with_known_actor(clause, cast)) {
        return true;
    }
    let mut words = clause.split_whitespace();
    let Some(first) = words.next() else {
        return false;
    };
    let lead = first.to_ascii_lowercase();
    if subject_pronoun(&lead) {
        return true;
    }
    let named = first.starts_with(char::is_uppercase);
    let determined = matches!(lead.as_str(), "a" | "an" | "the" | "this" | "that");
    if !(named || determined) {
        return false;
    }
    // A punctuated coordinate can introduce a named subject even in the
    // standalone validator, which has no cast. Require a following predicate
    // slot to distinguish that shape from a name at the end of a noun list.
    if named
        && punctuated
        && let Some(predicate) = words
            .clone()
            .find(|word| !word.starts_with(char::is_uppercase))
        && !matches!(
            predicate,
            "and" | "or" | "of" | "to" | "with" | "at" | "by" | "in" | "for"
        )
    {
        return true;
    }
    words.take(4).any(|word| {
        let word = word
            .trim_matches(|ch: char| !ch.is_alphabetic())
            .to_ascii_lowercase();
        is_knowledge_predicate(&word)
            || HEARING_PREDICATES.contains(&word.as_str())
            || matches!(
                word.as_str(),
                "am" | "is" | "are" | "was" | "were" | "did" | "does"
            )
    })
}

fn before_dependent_contrast(clause: &str) -> &str {
    let lower = clause.to_ascii_lowercase();
    [", though ", ", although ", ", even though "]
        .iter()
        .filter_map(|cue| lower.find(cue))
        .min()
        .map_or(clause, |end| &clause[..end])
}

fn reporting_action(word: &str) -> &str {
    match word {
        "says" | "said" => "say",
        "speaks" | "spoke" | "spoken" => "speak",
        "hears" | "heard" => "hear",
        "whispers" | "whispered" => "whisper",
        "announces" | "announced" => "announce",
        "replies" | "replied" => "reply",
        "remarks" | "remarked" => "remark",
        word => word,
    }
}

fn source_action(words: &[String]) -> Option<(&[String], &str, &[String])> {
    let (predicate, word) = words.iter().enumerate().skip(1).find(|(_, word)| {
        is_knowledge_predicate(word)
            || SPOKEN_INFINITIVES.contains(&reporting_action(word))
            || HEARING_PREDICATES.contains(&word.as_str())
    })?;
    let mut subject_end = predicate;
    while subject_end > 1 {
        let preceding = words[subject_end - 1].as_str();
        if !matches!(
            preceding,
            "had"
                | "has"
                | "have"
                | "did"
                | "actually"
                | "ever"
                | "really"
                | "already"
                | "even"
                | "just"
                | "potentially"
        ) && !ASSERTION_HEDGES.contains(&preceding)
        {
            break;
        }
        subject_end -= 1;
    }
    Some((
        &words[..subject_end],
        reporting_action(word),
        &words[predicate + 1..],
    ))
}

fn clause_adverb(word: &str) -> bool {
    const ADVERBS: &[&str] = &[
        "again", "already", "also", "always", "ever", "even", "first", "indeed", "just", "never",
        "not", "now", "often", "once", "quite", "soon", "still", "then", "too", "twice", "very",
        "yet",
    ];
    word.ends_with("ly") || ADVERBS.contains(&word)
}

fn source_qualifies_clause(relative: &str, clause: &str) -> bool {
    static UNCERTAIN_EVIDENCE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)\b(?:
                (?P<governor>not|never|cannot|can['’]t|won['’]t|unable\s+to|failed\s+to
                    |(?:do|does|did|is|are|was|were|could|would|has|have|had)n['’]t)\s+
                    (?P<modifiers>(?:(?:[\p{Ll}]+ly|just|even|then|now)\s+)*)
                    (?:confirm|verify|corroborate|establish|know|believe|remember|recall|see|hear[ds]?|sure|certain)
                |doubt(?:s|ed)?|den(?:y|ies|ied)|disput(?:e|es|ed)|uncertain|unsure
            )\s+(?:(?:that|whether|if)\s+)?(?P<target>.+)$",
        )
        .expect("static source uncertainty pattern")
    });
    static NEGATED_GOVERNOR: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)\b(?:not|never|no(?:\s+longer)?|[\p{L}]+n['’]t|can['’]t|won['’]t|cannot)
              (?:\s+(?:[\p{Ll}]+ly|at\s+all|seem|appear|remain|feel|be|been))*\s*$",
        )
        .expect("static negated source predicate pattern")
    });
    static REPORTED_EVENTS: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?ix)^(?:(?:any|both|either|neither|all)(?:\s+of)?\s+)?
              (?:(?:the|these|those|this|that)\s+)?
              (?:
                  (?:events?|incidents?|it|what\s+happened)
                  (?:\s+(?:(?:had|has|have)\s+)?(?:happened|occurred|took\s+place))?
                | (?:accounts?|reports?)
                | (?:accounts?|allegations?|claims?|reports?|statements?|utterances?)
                  \s+(?:(?:had|has|have)\s+been|is|are|was|were)
                  \s+(?:(?:ever|actually)\s+)?(?:made|given|spoken|uttered|reported)
              )\s*$",
        )
        .expect("static report occurrence pattern")
    });
    let Some(qualification) = UNCERTAIN_EVIDENCE.captures(relative) else {
        return false;
    };
    let start = qualification
        .get(0)
        .expect("whole qualification match")
        .start();
    // Negating the qualifying predicate can affirm the report. The
    // negation in a cue such as "could not confirm" is part of that cue.
    let ordinary_negation = qualification.name("governor").is_some_and(|governor| {
        let governor = governor.as_str().replace('’', "'").to_ascii_lowercase();
        matches!(governor.as_str(), "don't" | "doesn't" | "didn't")
            || (governor == "not"
                && relative[..start]
                    .split_whitespace()
                    .rev()
                    .find(|word| !clause_adverb(&word.to_ascii_lowercase()))
                    .is_some_and(|word| {
                        ["do", "does", "did"]
                            .iter()
                            .any(|auxiliary| word.eq_ignore_ascii_case(auxiliary))
                    }))
    });
    let additive = ordinary_negation
        && qualification.name("modifiers").is_some_and(|modifier| {
            let mut words = modifier.as_str().split_whitespace();
            words.next().is_some_and(|first| {
                ["merely", "only", "simply"]
                    .iter()
                    .any(|word| first.eq_ignore_ascii_case(word))
                    || (first.eq_ignore_ascii_case("just")
                        && words.next().is_none_or(|next| {
                            !next.eq_ignore_ascii_case("then") && !next.eq_ignore_ascii_case("now")
                        }))
            })
        });
    if additive || NEGATED_GOVERNOR.is_match(&relative[..start]) {
        return false;
    }
    let target = &qualification["target"];
    if REPORTED_EVENTS.is_match(target) {
        return true;
    }
    // A truth qualification belongs to the proposition. To qualify an
    // attributed report, the target must name the same actor and act.
    let event = tokens(target);
    let assertion = tokens(clause);
    if event.len() >= 2 && assertion.starts_with(&event) {
        return true;
    }
    let (Some((actor, act, object)), Some((speaker, predicate, content))) =
        (source_action(&event), source_action(&assertion))
    else {
        return false;
    };
    actor == speaker
        && act == predicate
        && (content.starts_with(object)
            || matches!(
                object.join(" ").as_str(),
                "anything" | "a word" | "it" | "nothing"
            ))
}

fn asserted_narration_body<'a>(
    sentence: &'a str,
    exact_phrase: Option<&str>,
) -> Option<(&'a str, Option<&'a str>)> {
    if sentence.trim_end().ends_with('?') {
        return None;
    }
    let framed = sentence.split_once(',');
    let prefix = framed.map_or(sentence, |(prefix, _)| prefix);
    let lead = prefix
        .split_whitespace()
        .next()
        .unwrap_or("")
        .to_ascii_lowercase();
    let conditional = matches!(lead.as_str(), "if" | "unless" | "whether" | "supposing");
    let source_frame = lead == "according"
        && prefix
            .split_whitespace()
            .nth(1)
            .is_some_and(|word| word.eq_ignore_ascii_case("to"));
    let nominal_frame =
        source_frame || matches!(lead.as_str(), "during" | "in" | "inside" | "on" | "within");
    let fronted_context = nominal_frame || matches!(lead.as_str(), "after" | "before" | "while");
    static RELATIVE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(r"(?i)\s+(?:who|whom|whose|which)\s+")
            .expect("static relative clause marker")
    });
    // A relative can describe the source or setting, or explicitly qualify
    // the events in the report. Resolve the latter before unwrapping the body.
    let relative = nominal_frame.then(|| RELATIVE.find(prefix)).flatten();
    let frame = relative.map_or(prefix, |relative| &prefix[..relative.start()]);
    let asserted = !conditional
        && !ASSERTION_HEDGES.contains(&lead.as_str())
        && (!fronted_context || affirmative_proposition(frame, exact_phrase));
    let body = framed
        .filter(|_| source_frame || relative.is_some())
        .map_or(sentence, |(_, body)| body.trim_start());
    let source_relative = relative
        .filter(|_| source_frame && framed.is_some())
        .map(|relative| &prefix[relative.end()..]);
    asserted.then_some((body, source_relative))
}

fn distinct_frame_past(word: &str) -> bool {
    // These past forms differ from the participle that can modify a noun.
    const PAST_FORMS: &[&str] = &[
        "began", "came", "drew", "fell", "ran", "rode", "sank", "saw", "shook", "spoke", "sprang",
        "swam", "swore", "took", "went", "woke",
    ];
    PAST_FORMS.contains(&word)
}

const FRAME_AUXILIARIES: &[&str] = &[
    "am", "are", "is", "was", "were", "be", "been", "can", "could", "did", "does", "had", "has",
    "have", "must", "will", "would",
];

fn finite_frame_verb(word: &str) -> bool {
    const OTHER_FINITE_FORMS: &[&str] = &[
        "burst", "come", "comes", "cost", "fled", "found", "got", "held", "hurt", "kept", "led",
        "left", "made", "meant", "met", "put", "sent", "slept", "split", "stood", "struck",
        "upset",
    ];
    (word.len() >= 4 && word.ends_with("ed") && word.chars().all(char::is_lowercase))
        || is_knowledge_predicate(word)
        || FRAME_AUXILIARIES.contains(&word)
        || OTHER_FINITE_FORMS.contains(&word)
        || distinct_frame_past(word)
}

fn frame_adjunct(word: &str) -> bool {
    const ADJUNCT_LEADS: &[&str] = &[
        "about", "after", "at", "before", "behind", "because", "beneath", "by", "during", "for",
        "from", "in", "into", "near", "of", "on", "since", "through", "to", "under", "until",
        "when", "while", "with", "without",
    ];
    ADJUNCT_LEADS.contains(&word)
}

fn frame_determiner(word: &str) -> bool {
    matches!(word, "a" | "an" | "the" | "his" | "their" | "her")
}

fn temporal_determiner(word: &str) -> bool {
    frame_determiner(word)
        || matches!(
            word,
            "all"
                | "another"
                | "any"
                | "both"
                | "each"
                | "every"
                | "few"
                | "its"
                | "many"
                | "my"
                | "no"
                | "our"
                | "several"
                | "some"
                | "that"
                | "these"
                | "this"
                | "those"
                | "your"
        )
}

fn frame_nominal_modifier(word: &str) -> bool {
    const DESCRIPTION_WORDS: &[&str] = &[
        "broad", "cold", "dark", "dull", "faint", "former", "fresh", "high", "large", "last",
        "late", "long", "low", "narrow", "new", "next", "old", "previous", "recent", "short",
        "small", "tall", "warm", "wide", "young",
    ];
    DESCRIPTION_WORDS.contains(&word)
        || COLOR_TERMS.contains(&word)
        || ["ful", "less", "ous", "ish", "like"]
            .iter()
            .any(|suffix| word.ends_with(suffix))
}

fn bare_temporal_noun(word: &str) -> bool {
    // Bare plurals and common nominal suffixes can supply a subject without
    // an article. An adjective or a finite verb cannot supply that evidence.
    word.chars().all(char::is_lowercase)
        && !clause_adverb(word)
        && !ASSERTION_HEDGES.contains(&word)
        && !frame_directional(word)
        && !matches!(word, "afterwards" | "indoors" | "outdoors" | "overseas")
        && !frame_nominal_modifier(word)
        && !finite_frame_verb(word)
        && (["ery", "ity", "ment", "ness", "tion"]
            .iter()
            .any(|suffix| word.ends_with(suffix))
            || (word.len() > 3 && word.ends_with('s') && !word.ends_with("ss")))
}

fn frame_directional(word: &str) -> bool {
    matches!(
        word,
        "ahead" | "away" | "back" | "downstairs" | "forward" | "home" | "outside" | "upstairs"
    )
}

fn plural_frame_noun(word: &str) -> bool {
    matches!(word, "children" | "men" | "people" | "women")
        || (bare_temporal_noun(word)
            && word.ends_with('s')
            && !word.ends_with("is")
            && !word.ends_with("us")
            && !matches!(word, "news" | "series" | "species"))
}

#[derive(Default)]
struct TemporalSubject<'a> {
    lead: &'a str,
    head: &'a str,
    coordinated: bool,
}

impl TemporalSubject<'_> {
    fn has_person_head(&self) -> bool {
        let head = self.head.strip_suffix('s').unwrap_or(self.head);
        self.has_personal_title()
            || GENERIC_TITLES.contains(&head)
            || matches!(
                head,
                "attendant"
                    | "child"
                    | "children"
                    | "conductor"
                    | "guard"
                    | "medic"
                    | "men"
                    | "nurse"
                    | "officer"
                    | "patient"
                    | "people"
                    | "sailor"
                    | "soldier"
                    | "women"
                    | "worker"
            )
    }

    fn has_personal_title(&self) -> bool {
        self.head != self.lead
            && self.head.starts_with(char::is_uppercase)
            && matches!(
                self.lead.trim_end_matches('.'),
                "Mr" | "Mrs"
                    | "Ms"
                    | "Dr"
                    | "Sir"
                    | "Dame"
                    | "Lord"
                    | "Lady"
                    | "Prince"
                    | "Princess"
                    | "Captain"
                    | "Lieutenant"
                    | "Admiral"
            )
    }
}

fn frame_interruption_end<'a>(
    words: impl Iterator<Item = &'a str> + Clone,
    may_be_time_phrase: bool,
    set_off_time_phrase: bool,
    subject: &TemporalSubject<'_>,
    singular_frame_object: bool,
) -> Option<usize> {
    let end = words.clone().position(|word| word.ends_with(','))?;
    let mut follows_sequence = false;
    let mut resumed_words = words.clone().skip(end + 1);
    let resumed_token = resumed_words.by_ref().find(|word| {
        let word = word.trim_end_matches(',');
        follows_sequence |= word == "then";
        !word.is_empty() && !clause_adverb(word)
    })?;
    let resumed = resumed_token.trim_end_matches(',');
    if !finite_frame_verb(resumed) {
        return None;
    }

    let plural_subject = subject.coordinated || plural_frame_noun(subject.head);
    let agrees_with_plural = plural_subject && matches!(resumed, "are" | "were" | "have");
    let disagrees_with_plural =
        plural_subject && matches!(resumed, "am" | "is" | "was" | "has" | "does");
    let agreement_favors_clause = agrees_with_plural && singular_frame_object;
    let modifier_words = words
        .take(end + 1)
        .map(|word| word.trim_end_matches(','))
        .filter(|word| !word.is_empty());
    let mut modifiers = modifier_words.clone().filter(|word| !clause_adverb(word));
    let modifier_head = modifiers.next();
    let independent_subject = !may_be_time_phrase || agreement_favors_clause;
    let can_resume_subject = !follows_sequence && !disagrees_with_plural && subject.lead != "no";
    let resumed_tail = if resumed_token.ends_with(',') {
        None
    } else {
        resumed_words.next()
    };
    // A rupture can resume a clause with a physical subject. An inanimate
    // possessive strengthens the link, including across a possessive relative.
    let physical_subject = can_resume_subject
        && singular_frame_object
        && !subject.head.is_empty()
        && !subject.has_person_head()
        && matches!(
            resumed,
            "burst" | "exploded" | "imploded" | "ruptured" | "split"
        )
        && match modifier_head {
            Some("which") => resumed_tail.is_none_or(|word| word == "its"),
            Some("whose") => resumed_tail == Some("its"),
            _ => false,
        };
    if set_off_time_phrase && !agreement_favors_clause && !physical_subject {
        return None;
    }
    let Some(head) = modifier_head else {
        return Some(end);
    };
    let dependent = match head {
        // A personal relative supports a person as the subject. A title can
        // supply the same evidence for a possessive relative.
        "who" | "whom" => independent_subject || can_resume_subject,
        "whose" => {
            independent_subject
                || physical_subject
                || (can_resume_subject && subject.has_personal_title())
        }
        "which" => independent_subject || physical_subject,
        "being" | "having" => true,
        "as" if modifiers
            .clone()
            .next()
            .is_some_and(|word| word.ends_with("ed"))
            && modifiers.clone().nth(1).is_none() =>
        {
            true
        }
        head if finite_frame_verb(head) => {
            // A modifier adjoining the participle supports a state reading
            // when the temporal noun phrase supplies a person for that state.
            let describes_state = modifier_words
                .take_while(|word| clause_adverb(word))
                .last()
                .is_some_and(|word| {
                    matches!(
                        word,
                        "completely"
                            | "entirely"
                            | "obviously"
                            | "quite"
                            | "thoroughly"
                            | "too"
                            | "unusually"
                            | "very"
                            | "visibly"
                    )
                });
            (independent_subject
                || (can_resume_subject && subject.has_person_head() && describes_state))
                && head.ends_with("ed")
                && modifiers.next().is_none()
        }
        _ => !modifiers.any(finite_frame_verb),
    };
    dependent.then_some(end)
}

fn has_finite_frame_suffix<'a>(
    words: impl Iterator<Item = &'a str> + Clone,
    mut before_nominal_head: bool,
    established_relative_predicate: bool,
    frame_is_object: bool,
    mut follows_comma: bool,
    singular_frame_object: bool,
) -> bool {
    let mut words = words.flat_map(|word| word.split_inclusive(',')).peekable();
    let mut adjunct_noun = false;
    let mut adjunct_participle = false;
    enum TemporalClause {
        None,
        NeedsHead { supported: bool, pronominal: bool },
        Subject,
        Auxiliary,
    }
    impl TemporalClause {
        fn has_subject(&self) -> bool {
            matches!(
                self,
                Self::Subject
                    | Self::Auxiliary
                    | Self::NeedsHead {
                        pronominal: true,
                        ..
                    }
            )
        }
    }
    let mut temporal = TemporalClause::None;
    let mut may_be_time_phrase = false;
    let mut set_off_time_phrase = false;
    let mut subject = TemporalSubject::default();
    while let Some(token) = words.next() {
        let closes_phrase = token.ends_with(',');
        let starts_after_comma = std::mem::replace(&mut follows_comma, closes_phrase);
        let word = token.trim_end_matches(',');
        let next = if closes_phrase {
            None
        } else {
            words
                .peek()
                .map(|word| word.trim_end_matches(','))
                .filter(|word| !word.is_empty())
        };
        let adjunct = frame_adjunct(word);
        if adjunct {
            let time_clause = matches!(word, "after" | "before" | "until" | "when" | "while");
            let requires_clause = matches!(word, "when" | "while");
            let permits_nominal_time = time_clause && !requires_clause;
            // An established frame relative or an overt subject pronoun
            // supplies evidence for a clause independently of its modifier.
            may_be_time_phrase = permits_nominal_time
                && !established_relative_predicate
                && !next.is_some_and(subject_pronoun);
            set_off_time_phrase = permits_nominal_time && starts_after_comma;
            subject = TemporalSubject {
                lead: next.unwrap_or(""),
                ..TemporalSubject::default()
            };
            adjunct_noun = next.is_some_and(|next| {
                frame_determiner(next) || (time_clause && temporal_determiner(next))
            });
            adjunct_participle = false;
            temporal = match next {
                Some(next) if time_clause && adjunct_noun => TemporalClause::NeedsHead {
                    supported: requires_clause || frame_is_object || established_relative_predicate,
                    pronominal: next == "both",
                },
                Some(next)
                    if time_clause
                        && (next.starts_with(char::is_uppercase)
                            || subject_pronoun(next)
                            || (requires_clause && bare_temporal_noun(next))) =>
                {
                    TemporalClause::Subject
                }
                _ => TemporalClause::None,
            };
        }
        let temporal_needs_head = matches!(temporal, TemporalClause::NeedsHead { .. });
        let determiner =
            frame_determiner(word) || (temporal_needs_head && temporal_determiner(word));
        let attributive = before_nominal_head
            && word.ends_with("ed")
            && next.is_some_and(|next| {
                next.ends_with("ed")
                    || (!frame_adjunct(next)
                        && !frame_determiner(next)
                        && !finite_frame_verb(next)
                        && (!temporal_needs_head || !clause_adverb(next))
                        && ((adjunct_noun && established_relative_predicate)
                            || !frame_directional(next)))
            });
        if !attributive && finite_frame_verb(word) {
            // An object or adverb after a finite verb does not establish
            // which subject governs it.
            if !temporal.has_subject() {
                return true;
            }
            temporal = if FRAME_AUXILIARIES.contains(&word) {
                TemporalClause::Auxiliary
            } else {
                TemporalClause::None
            };
        } else if matches!(temporal, TemporalClause::Auxiliary) && !clause_adverb(word) {
            temporal = TemporalClause::None;
        }
        if attributive && adjunct_noun {
            adjunct_participle = true;
        } else if adjunct_participle {
            adjunct_noun = false;
            adjunct_participle = false;
        }
        let nominal_modifier = attributive
            || clause_adverb(word)
            || (adjunct_noun && frame_nominal_modifier(word))
            || (adjunct_noun && established_relative_predicate && !temporal_needs_head);
        if let TemporalClause::NeedsHead { supported, .. } = temporal
            && before_nominal_head
            && !determiner
            && !nominal_modifier
        {
            // An identified relative predicate or an independently
            // governed frame noun allows a temporal clause after its head.
            // Otherwise after/before can introduce a time phrase inside
            // the subject of the imagined action.
            temporal = if supported {
                TemporalClause::Subject
            } else {
                TemporalClause::None
            };
        }
        if matches!(temporal, TemporalClause::Subject)
            && !adjunct
            && !determiner
            && !nominal_modifier
            && !word.is_empty()
        {
            if word == "and" {
                subject.coordinated = !subject.head.is_empty()
                    && next.is_some_and(|word| {
                        word.starts_with(char::is_uppercase)
                            || temporal_determiner(word)
                            || bare_temporal_noun(word)
                    });
            } else {
                subject.head = word;
            }
        }
        if closes_phrase {
            // After/before/until can close a set-off time phrase at
            // this comma. A clause can resume its pending predicate
            // after a separately balanced interruption.
            if temporal.has_subject()
                && let Some(end) = frame_interruption_end(
                    words.clone(),
                    may_be_time_phrase && !matches!(temporal, TemporalClause::Auxiliary),
                    set_off_time_phrase,
                    &subject,
                    singular_frame_object,
                )
            {
                words.nth(end);
            } else {
                temporal = TemporalClause::None;
            }
            adjunct_noun = false;
            adjunct_participle = false;
        }
        before_nominal_head =
            !closes_phrase && (determiner || (before_nominal_head && !adjunct && nominal_modifier));
    }
    false
}

fn is_frame_subject_relative(text: &str, punctuated: bool, frame_is_object: bool) -> bool {
    let mut words = after_subject_adverbs(text).split_whitespace();
    let Some(verb) = words.next() else {
        return false;
    };
    let perfect = matches!(verb, "had" | "has" | "have");
    let verb = if perfect {
        words.next().unwrap_or("")
    } else {
        verb
    };
    if !finite_frame_verb(verb) {
        return false;
    }
    let Some(object) = words.next() else {
        return true;
    };
    let established_relative_predicate = perfect || distinct_frame_past(verb);
    if object.starts_with(char::is_uppercase) || matches!(object, "him" | "them" | "us" | "me") {
        let mut preceding = object;
        let mut rest = words.peekable();
        while let Some(word) = rest.next_if(|word| word.starts_with(char::is_uppercase)) {
            preceding = word;
        }
        while let Some(word) = rest.next_if(|word| word.ends_with("ly")) {
            preceding = word;
        }
        let Some(next) = rest.next() else {
            // With an unpunctuated coordinate, a participle and a name can
            // instead be part of the complement's compound subject.
            return punctuated || !verb.ends_with("ed") || !object.starts_with(char::is_uppercase);
        };
        let plausible_complement = frame_adjunct(next)
            || (next.ends_with("ing") && next.chars().all(char::is_lowercase))
            || (matches!(verb, "held" | "kept" | "left" | "made" | "put" | "sent")
                && next.chars().all(char::is_lowercase)
                && rest.clone().next().is_none_or(frame_adjunct));
        // Even an adjunct can intervene between a separate subject and its
        // finite predicate. Inspect the entire suffix before fixing scope.
        return plausible_complement
            && !has_finite_frame_suffix(
                std::iter::once(next).chain(rest),
                false,
                established_relative_predicate,
                frame_is_object,
                preceding.ends_with(','),
                object.starts_with(char::is_uppercase) || matches!(object, "him" | "me"),
            );
    }
    if frame_determiner(object) {
        let nominal = object == "her"
            || words
                .clone()
                .next()
                .is_some_and(|word| !frame_adjunct(word));
        return nominal
            && !has_finite_frame_suffix(
                words,
                true,
                established_relative_predicate,
                frame_is_object,
                false,
                false,
            );
    }
    false
}

fn frame_noun_is_object(prefix: &str) -> bool {
    // A finite predicate immediately before the frame's noun phrase can
    // take that noun phrase as its object. A copula or an intervening phrase
    // leaves the relative and the embedded event readings open.
    let mut words = prefix.split_whitespace().rev();
    let article = words
        .by_ref()
        .take_while(|word| word.chars().all(|ch| ch.is_lowercase() || ch == '-'))
        .find(|word| frame_determiner(word) || frame_adjunct(word));
    article.is_some_and(frame_determiner)
        && words
            .find(|word| !clause_adverb(word))
            .is_some_and(|word| finite_frame_verb(word) && !FRAME_AUXILIARIES.contains(&word))
}

fn opens_frame_complement(text: &str, punctuated: bool) -> bool {
    static EMBEDDED_FRAME: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\b(?P<head>dream(?:ed)?|imagined|supposed|wondered|rumou?r|flashback)\s+(?P<link>that|whether)\s+",
        )
        .expect("static frame complement pattern")
    });
    EMBEDDED_FRAME.captures_iter(text).any(|frame| {
        let head = frame.name("head").expect("frame head");
        if !matches!(
            head.as_str().to_ascii_lowercase().as_str(),
            "dream" | "rumor" | "rumour" | "flashback"
        ) || !frame["link"].eq_ignore_ascii_case("that")
        {
            return true;
        }
        let end = frame.get(0).expect("whole frame match").end();
        !is_frame_subject_relative(
            &text[end..],
            punctuated,
            frame_noun_is_object(&text[..head.start()]),
        )
    })
}

fn knowledge_clauses(
    sentence: &str,
    cast: Option<&CharacterMentionResolver>,
    exact_phrase: Option<&str>,
) -> Vec<Range<usize>> {
    static BOUNDARY: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?i)\s*;\s*|(?:,\s*|\s+)(?:(?:and|but|or|so|yet)(?:\s+then)?|then|while|whereas)\s+",
        )
        .expect("static clause boundary")
    });
    let exact = exact_proposition_range(sentence, exact_phrase);
    let mut start = 0;
    let mut clauses = Vec::new();
    for boundary in BOUNDARY.find_iter(sentence) {
        let right = &sentence[boundary.end()..];
        let explicit_boundary = boundary.as_str().contains([';', ',']);
        if !explicit_boundary
            && exact
                .as_ref()
                .is_some_and(|exact| exact.contains(&boundary.start()))
        {
            // A conjunction inside an exact reported proposition can join
            // its content without introducing a new speech act.
            continue;
        }
        if !boundary.as_str().contains(';') {
            if !has_independent_subject(right, cast, explicit_boundary) {
                continue;
            }
            let left = &sentence[start..boundary.start()];
            let frame = outside_known_proposition(left, exact_phrase, 0);
            if opens_frame_complement(frame.as_deref().unwrap_or(left), explicit_boundary) {
                // An ordinary conjunction can still be within the complement
                // of the imagined or questioned event.
                continue;
            }
        }
        clauses.push(start..boundary.start());
        start = boundary.end();
    }
    clauses.push(start..sentence.len());
    clauses
}

/// Recover the speaker only if a preceding clause supplies the sole
/// antecedent and the next actor explicitly hears that person speak.
fn overheard_proposition<'a>(
    clause: &'a str,
    previous: &str,
    cast: &CharacterMentionResolver,
    fact: &KnowledgeValidationFactV1,
    aliases: &[String],
    source_relative: Option<&str>,
) -> Option<&'a str> {
    let previous = previous.trim_start();
    let tail = explicit_subject_tail(previous, aliases, false)?;
    let lead = &previous[..previous.len() - tail.len()];
    if !aliases.iter().any(|alias| lead.eq_ignore_ascii_case(alias))
        || cast.single_mentioned_character(previous).as_deref() != Some(fact.character_id.as_str())
    {
        return None;
    }
    // A proper name, noun phrase or third-person pronoun can introduce a
    // competitor absent from the cast, including a possessed relation.
    static COMPETING_REFERENCE: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)\b(?:\p{Lu}\p{L}*|(?i:a|an|the|another|this|that|someone|somebody|anyone|anybody
              |he|she|they|her|him|them|his|their))\b",
        )
        .expect("static overt referent grammar")
    });
    // Clothing can leave its owner as the only participant. The direct
    // object position must be clear before an ambiguous "her" can agree.
    static POSSESSED_CLOTHING: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)^\s*(?P<predicate>[\p{Ll}]+(?:\s+(?:off|on|out|up|down|away))?)\s+(?P<preposition>at\s+)?
              (?P<part>the\s+(?P<part_modifiers>(?:[\p{Ll}-]+\s+)*)
                (?:cuffs?|edges?|hems?|seams?|straps?)\s+of\s+)?
              (?P<possessive>her|his|their)\s+
              (?P<own>own\s+)?
              (?P<modifiers>(?:[\p{Ll}-]+\s+)*)
              (?:(?P<equipment>hat|helmet|mask|hood)
                |(?P<singular>(?P<action_or_garment>coat|dress|scarf)|glove|jacket|shirt|sleeve)
                |coats|dresses|gloves|jackets|scar(?:fs|ves)|shirts|sleeves|trousers)\s*$",
        )
        .expect("static clothing part grammar")
    });
    // An ambiguous "her" before a bare plural needs affirmative
    // evidence of a direct clothing action. A singular count noun already
    // needs its own determiner to be a separate object.
    static DIRECT_CLOTHING_ACTION: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)^(?:
                (?:adjust|button|clasp|clutch|fasten|fold|grasp|inspect|loosen|smooth|straighten
                    |tighten|touch|tuck|unbutton|unfasten)(?:ed|s)?
                |brush(?:ed|es)?|don(?:ned|s)?|examin(?:e|ed|es)|grip(?:ped|s)?
                |remov(?:e|ed|es)|(?:un)?(?:zip(?:ped|s)?|buckl(?:e|ed|es))|holds?|held
                |(?:wears?|wore)(?:\s+out)?|outgrow(?:s|n)?|outgrew
                |(?:take|takes|took)\s+off|puts?\s+on
                |(?:pull(?:ed|s)?|slip(?:ped|s)?)\s+(?:off|on|up)
                |(?:set|sets)\s+(?:down|away)
              )$",
        )
        .expect("static direct clothing action grammar")
    });
    // Making, cleaning or repairing clothing can also take a beneficiary
    // and a separate object. A bare singular requires the possessive.
    static SINGULAR_GARMENT_WORK: LazyLock<regex::Regex> = LazyLock::new(|| {
        regex::Regex::new(
            r"(?x)^(?:
                (?:darn|iron|launder|mend|repair|ruin|sew)(?:ed|s)?
                |(?:bleach|patch|press|stitch|wash)(?:ed|es)?
                |dy(?:e|ed|es)|hem(?:med|s)?
              )$",
        )
        .expect("static singular garment work grammar")
    });
    // These function words introduce additional phrases in this slot.
    // A positional adjective can instead describe the garment or its part.
    const GARMENT_MODIFIER_BOUNDARIES: &[&str] = &[
        "about", "after", "at", "before", "by", "during", "for", "from", "in", "into", "of", "on",
        "out", "over", "than", "through", "to", "under", "until", "when", "while", "with",
        "without",
    ];
    let competing_reference = COMPETING_REFERENCE.is_match(tail);
    let owner = POSSESSED_CLOTHING
        .captures(after_subject_adverbs(tail))
        .filter(|parts| {
            let own = parts.name("own").is_some();
            let distinct_possessive =
                own || parts.name("part").is_some() || &parts["possessive"] != "her";
            // A recipient cannot introduce a bare singular count object.
            // In "her dress", though, "her" can introduce a participant
            // and "dress" can be their action. Ordinary attributive words
            // (including nouns) support the garment reading; adverbs do not.
            let nominal_modifier = parts.name("modifiers").is_some_and(|mods| {
                let words = mods.as_str().split_whitespace();
                // Bare go/come can govern another action. A degree
                // adverb alone likewise leaves the action reading open.
                !words.clone().any(|word| matches!(word, "go" | "come"))
                    && words.last().is_some_and(|last| {
                        !clause_adverb(last)
                            && !matches!(
                                last,
                                "and"
                                    | "but"
                                    | "or"
                                    | "almost"
                                    | "nearly"
                                    | "rather"
                                    | "fast"
                                    | "hard"
                                    | "right"
                                    | "well"
                            )
                    })
            });
            let direct_object = DIRECT_CLOTHING_ACTION.is_match(&parts["predicate"])
                || parts.name("preposition").is_some()
                || (parts.name("singular").is_some()
                    && (SINGULAR_GARMENT_WORK.is_match(&parts["predicate"])
                        || nominal_modifier
                        || (parts.name("action_or_garment").is_none()
                            && parts.name("modifiers").is_none_or(|mods| mods.is_empty()))));
            const SECOND_OBJECT_DETERMINERS: &[&str] = &[
                "all", "any", "both", "each", "either", "enough", "every", "few", "many", "more",
                "neither", "no", "several", "some", "such", "dozen",
            ];
            let second_object = parts.name("modifiers").is_some_and(|words| {
                let mut size = false;
                words.as_str().split_whitespace().any(|word| {
                    let quantity = !size && word.split('-').all(|part| number_word(part).is_some());
                    size = word == "size";
                    SECOND_OBJECT_DETERMINERS.contains(&word) || quantity
                })
            });
            (own || parts.name("equipment").is_none())
                && (distinct_possessive || (direct_object && !second_object))
                && ["part_modifiers", "modifiers"]
                    .into_iter()
                    .filter_map(|name| parts.name(name))
                    .flat_map(|words| words.as_str().split_whitespace())
                    .all(|word| {
                        !COMPETING_REFERENCE.is_match(word)
                            && !matches!(word, "my" | "our" | "your" | "its" | "these" | "those")
                            && !GARMENT_MODIFIER_BOUNDARIES.contains(&word)
                            && !word.ends_with("ing")
                    })
        })
        .and_then(|parts| parts.name("possessive"));
    for listener in cast.mentioned_ids(clause) {
        if listener == fact.character_id {
            continue;
        }
        let Some(tail) = explicit_subject_tail(clause, cast.aliases_for(&listener), false) else {
            continue;
        };
        let tail = after_subject_adverbs(tail);
        let Some((verb, object)) = tail.split_once(char::is_whitespace) else {
            continue;
        };
        let Some((pronoun, speech)) = object.trim_start().split_once(char::is_whitespace) else {
            continue;
        };
        let Some((speech_verb, content)) = speech.trim_start().split_once(char::is_whitespace)
        else {
            continue;
        };
        let possessive = match pronoun.to_ascii_lowercase().as_str() {
            "her" => "her",
            "him" => "his",
            "them" => "their",
            _ => continue,
        };
        if HEARING_PREDICATES.contains(&verb.to_ascii_lowercase().as_str())
            && (!competing_reference || owner.is_some_and(|owner| owner.as_str() == possessive))
            && SPOKEN_INFINITIVES.contains(&speech_verb.to_ascii_lowercase().as_str())
            && !source_relative.is_some_and(|relative| {
                source_qualifies_clause(relative, &format!("{lead} {speech_verb} {content}"))
            })
        {
            return Some(content);
        }
    }
    None
}

/// Deterministic paraphrase leak: the learner is named near at least three
/// distinctive fact tokens plus a communication/recording verb, before the
/// recorded learned position (the caller filters that position).
pub fn detect_knowledge_paraphrase_leak(
    scene: &SceneValidationInputV1<'_>,
    fact: &KnowledgeValidationFactV1,
) -> Option<ClaimValidationFindingV1> {
    detect_knowledge_reference_inner(scene, fact, None, None, DialogueAttribution::NamedOrPronoun)
}

/// Give an exact reference and a paraphrase the same actor and polarity checks.
pub fn detect_knowledge_reference(
    scene: &SceneValidationInputV1<'_>,
    fact: &KnowledgeValidationFactV1,
    exact_phrase: &str,
    resolver: &CharacterMentionResolver,
) -> Option<ClaimValidationFindingV1> {
    detect_knowledge_reference_inner(
        scene,
        fact,
        Some(exact_phrase),
        Some(resolver),
        DialogueAttribution::NamedOrPronoun,
    )
}

/// Check dialogue when the speaker is present only in a folded antecedent.
pub fn detect_knowledge_dialogue_reference(
    scene: &SceneValidationInputV1<'_>,
    fact: &KnowledgeValidationFactV1,
    exact_phrase: &str,
    resolver: &CharacterMentionResolver,
) -> Option<ClaimValidationFindingV1> {
    detect_knowledge_reference_inner(
        scene,
        fact,
        Some(exact_phrase),
        Some(resolver),
        DialogueAttribution::FoldedPronounOnly,
    )
}

fn detect_knowledge_reference_inner(
    scene: &SceneValidationInputV1<'_>,
    fact: &KnowledgeValidationFactV1,
    exact_phrase: Option<&str>,
    resolver: Option<&CharacterMentionResolver>,
    attribution: DialogueAttribution,
) -> Option<ClaimValidationFindingV1> {
    let mut excluded_names = fact.character_names.clone();
    excluded_names.extend(fact.character_aliases.iter().cloned());
    let fact_tokens = distinctive_tokens(&fact.fact, &excluded_names);
    let aliases = if fact.character_aliases.is_empty() {
        &fact.character_names
    } else {
        &fact.character_aliases
    };
    // The standalone deterministic context supplies stored wording without
    // the adapter's normalized exact-match key. Its literal assertion still
    // supplies exact content and can carry its own polarity.
    let exact_phrase = exact_phrase.or(Some(fact.fact.as_str()));
    let content_matches = |text: &str| {
        if exact_phrase.is_some_and(|phrase| contains_phrase(text, phrase)) {
            return Some(true);
        }
        if fact_tokens.len() < 3 {
            return None;
        }
        let mut matched = fact_tokens
            .iter()
            .filter(|token| contains_stemmed_word(text, token));
        let distinctive = matched.clone().any(|token| token.len() >= 5);
        (distinctive && matched.nth(1).is_some()).then_some(false)
    };
    let matching_narrated_predicate = |tail: &str| {
        let lower_tail = tail.to_ascii_lowercase();
        let coordinated = lower_tail
            .match_indices(" and ")
            .filter_map(|(offset, word)| {
                // A shared subject can govern a following bare verb. A named
                // intervening actor leaves the attachment open.
                let before = &tail[..offset];
                if before.contains(',')
                    || resolver.is_some_and(|cast| !cast.mentioned_ids(before).is_empty())
                {
                    return None;
                }
                Some(&tail[offset + word.len()..])
            });
        std::iter::once(tail).chain(coordinated).find_map(|clause| {
            let mut predicate = after_subject_adverbs(clause);
            if let Some((auxiliary, rest)) = predicate.split_once(char::is_whitespace)
                && ["had", "has", "have"]
                    .iter()
                    .any(|verb| auxiliary.eq_ignore_ascii_case(verb))
            {
                predicate = after_subject_adverbs(rest);
            }
            let lower = predicate.to_ascii_lowercase();
            let verb = lower.split(|ch: char| !ch.is_alphabetic()).next()?;
            if !is_knowledge_predicate(verb) {
                return None;
            }
            // An exact proposition can include the verb itself. Keep its
            // bytes so the polarity check still starts after the verb.
            let predicate_frame = outside_known_proposition(&lower, exact_phrase, verb.len());
            if communication_is_negated(predicate_frame.as_deref().unwrap_or(&lower), 0, verb) {
                return None;
            }
            content_matches(&lower)
        })
    };
    let narration = matches!(attribution, DialogueAttribution::NamedOrPronoun)
        .then(|| sentence_spans(scene.text))
        .into_iter()
        .flatten()
        .filter_map(|range| {
            let sentence = &scene.text[range.start..range.end];
            if sentence.contains(['"', '“', '”']) || is_dialogue(scene.text, range) {
                return None;
            }
            let (body, source_relative) = asserted_narration_body(sentence, exact_phrase)?;
            let body_start = range.start + sentence.len() - body.len();
            let clauses = knowledge_clauses(body, resolver, exact_phrase);
            for (index, clause_range) in clauses.iter().enumerate() {
                let clause = &body[clause_range.clone()];
                let span = TextByteRange {
                    start: body_start + clause_range.start,
                    end: body_start + clause_range.end,
                };
                if source_relative.is_some_and(|relative| source_qualifies_clause(relative, clause))
                    || !affirmative_proposition(before_dependent_contrast(clause), exact_phrase)
                {
                    continue;
                }
                if let Some(tail) =
                    explicit_subject_tail(clause, aliases, fact.first_person_subject)
                    && let Some(exact) = matching_narrated_predicate(tail)
                {
                    return Some((span, exact));
                }
                if let Some(previous) = index.checked_sub(1).and_then(|i| clauses.get(i))
                    && let Some(cast) = resolver
                    && let Some(proposition) = overheard_proposition(
                        clause,
                        &body[previous.clone()],
                        cast,
                        fact,
                        aliases,
                        source_relative,
                    )
                    && let Some(exact) = content_matches(&proposition.to_ascii_lowercase())
                {
                    return Some((span, exact));
                }
            }
            None
        });
    let resolve_pronoun = |previous: &str| {
        resolver.is_some_and(|cast| {
            local_dialogue_antecedent(previous, aliases, &fact.character_id, cast, attribution)
        })
    };
    let utterances = affirmative_dialogue_spans(
        scene.text,
        aliases,
        resolve_pronoun,
        exact_phrase,
        attribution,
    );
    let dialogue = utterances.into_iter().filter_map(|range| {
        let sentence = scene.text[range.start..range.end].to_ascii_lowercase();
        let exact = content_matches(&sentence)?;
        let phrase = sentence.trim_matches(|ch: char| !ch.is_alphanumeric());
        // Merely naming a noun phrase copied from the fact does not
        // establish that the speaker knows the rest of the proposition.
        if !exact
            && contains_phrase(&fact.fact, phrase)
            && !tokens(phrase).iter().any(|word| {
                word.ends_with("ed")
                    || matches!(
                        word.as_str(),
                        "am" | "is" | "are" | "was" | "were" | "has" | "have" | "had"
                    )
            })
        {
            return None;
        }
        Some((range, exact))
    });
    let (range, exact) = narration
        .chain(dialogue)
        .min_by_key(|(range, _)| range.start)?;
    let quote = context_quote(scene.text, range);
    let qualifier = if exact { "quoted" } else { "paraphrased" };
    let message = format!(
        "book {} chapter {} scene {}: '{}' references '{}' before learning it in book {} chapter {} ({qualifier}: '{}')",
        scene.book_number,
        scene.chapter_number,
        scene.scene_order,
        fact.character_names.join(" / "),
        fact.fact,
        fact.learned_book_number,
        fact.learned_chapter_number,
        quote
    );
    Some(finding(
        "knowledge_timing",
        ClaimValidationSeverity::Warning,
        message,
        range,
        vec![
            fact.fact_id.clone(),
            fact.character_id.clone(),
            scene.scene_id.to_string(),
        ],
        quote,
        format!("knowledge:{}:{}", fact.fact_id, scene.scene_id),
    ))
}

// ── deterministic secret narration lane ─────────────────────────────────

/// Secret value in a narration sentence that names an out-of-circle character.
/// Dialogue attribution is handled by the existing attributed-dialogue lane;
/// this complements it for unquoted narration.
pub fn detect_secret_narration_leak(
    scene: &SceneValidationInputV1<'_>,
    candidate: &SecretValidationCandidateV1,
) -> Option<ClaimValidationFindingV1> {
    if candidate.value.trim().is_empty() || candidate.value == "<unset>" {
        return None;
    }
    for range in sentence_spans(scene.text) {
        let sentence = &scene.text[range.start..range.end];
        if is_dialogue(scene.text, range)
            || sentence.contains(['"', '“', '”'])
            || !affirmative_claim(sentence)
        {
            continue;
        }
        let lower_sentence = sentence.to_ascii_lowercase();
        let mention_aliases = if candidate.character_aliases.is_empty() {
            std::slice::from_ref(&candidate.character_name)
        } else {
            candidate.character_aliases.as_slice()
        };
        let Some((name_index, name_len)) = earliest_phrase_index(&lower_sentence, mention_aliases)
        else {
            continue;
        };
        let value_index = lower_sentence.find(&candidate.value.to_ascii_lowercase());
        let paraphrased = value_index.is_none();
        if !paraphrased {
            let value_index = value_index.unwrap_or_default();
            if name_index >= value_index {
                continue;
            }
        }
        if paraphrased
            && !secret_content_overlap(sentence, &candidate.value, &candidate.character_name)
        {
            continue;
        }
        let window_end = value_index.unwrap_or(sentence.len());
        let actor_window = &sentence[name_index + name_len..window_end];
        let mut other_names = candidate.other_present_character_names.clone();
        other_names.extend(candidate.other_present_character_aliases.iter().cloned());
        if other_names
            .iter()
            .any(|name| contains_phrase(actor_window, name))
        {
            continue;
        }
        if contains_any_token(&actor_window.to_ascii_lowercase(), LEAK_VERBS).is_none() {
            continue;
        }
        let quote = context_quote(scene.text, range);
        let message = format!(
            "book {} chapter {} scene {}: {} narrates secret fact '{}' ('{}') outside dialogue — no recorded reveal to {} before this scene",
            scene.book_number,
            scene.chapter_number,
            scene.scene_order,
            candidate.character_name,
            candidate.predicate,
            candidate.value,
            candidate.character_name
        );
        return Some(finding(
            "secret_leak",
            ClaimValidationSeverity::Warning,
            message,
            range,
            vec![
                candidate.fact_id.clone(),
                candidate.character_id.clone(),
                scene.scene_id.to_string(),
            ],
            quote,
            format!(
                "secret-narration:{}:{}:{}",
                candidate.fact_id, candidate.character_id, scene.scene_id
            ),
        ));
    }
    None
}

pub fn secret_content_overlap(text: &str, value: &str, excluded_names: &str) -> bool {
    let excluded = if excluded_names.trim().is_empty() {
        Vec::new()
    } else {
        vec![excluded_names.to_string()]
    };
    let tokens = distinctive_tokens(value, &excluded);
    let lower = text.to_ascii_lowercase();
    let matched: Vec<&String> = tokens
        .iter()
        .filter(|token| contains_stemmed_word(&lower, token))
        .collect();
    matched.len() >= 2 && matched.iter().any(|token| token.len() >= 5)
}

const SECRET_DISCLOSURE_VERBS: &[&str] = &[
    "said",
    "says",
    "shouted",
    "shouts",
    "announced",
    "announces",
    "printed",
    "prints",
    "wrote",
    "writes",
    "written",
    "reported",
    "reports",
    "claimed",
    "claims",
    "spread",
    "spreads",
    "told",
    "tells",
    "whispered",
    "whispers",
    "murmured",
    "murmurs",
    "repeated",
    "repeats",
    "knew",
    "knows",
    "know",
    "learned",
    "learns",
    "disclosed",
    "discloses",
    "revealed",
    "reveals",
    "published",
    "publishes",
    "posted",
    "posts",
    "carved",
    "carves",
    "sang",
    "sings",
];

const SECRET_DISCLOSURE_PHRASES: &[&str] = &["read aloud", "read out"];

const SECRET_GENERIC_ACTORS: &[&str] = &[
    "everyone",
    "everybody",
    "someone",
    "somebody",
    "people",
    "crowd",
    "town",
    "village",
    "dockworker",
    "dockworkers",
    "worker",
    "workers",
    "clerk",
    "clerks",
    "carrier",
    "carriers",
    "picker",
    "pickers",
    "sailor",
    "sailors",
    "guard",
    "guards",
    "servant",
    "servants",
    "merchant",
    "merchants",
    "courier",
    "couriers",
    "reader",
    "readers",
];

const SECRET_WRITTEN_CHANNELS: &[&str] = &[
    "broadsheet",
    "broadsheets",
    "notice",
    "noticeboard",
    "board",
    "letter",
    "letters",
    "headline",
    "headlines",
    "gazette",
    "placard",
    "placards",
    "handbill",
    "handbills",
    "printed",
    "posted",
    "published",
    "read aloud",
];

fn contains_any_word(text: &str, words: &[&str]) -> bool {
    words.iter().any(|word| contains_inflected_word(text, word))
}

/// Paraphrased secret disclosure through a generic/collective actor, reported
/// speech or a written notice. Named-character dialogue/narration remains in
/// the caller's circle-aware lane.
pub fn detect_secret_generic_disclosure(
    scene: &SceneValidationInputV1<'_>,
    fact_id: &str,
    value: &str,
    holder_names: &[String],
    in_circle_names: &[String],
) -> Option<ClaimValidationFindingV1> {
    if value.trim().is_empty() || value == "<unset>" {
        return None;
    }
    let tokens = distinctive_tokens(value, &[]);
    for range in sentence_spans(scene.text) {
        let sentence = &scene.text[range.start..range.end];
        let lower = sentence.to_ascii_lowercase();
        if !affirmative_claim(sentence)
            || sentence.contains("?\"")
            || sentence.contains("?”")
            || contains_any(&lower, IRREALIS_MARKERS).is_some()
        {
            continue;
        }
        if [
            "in a dream",
            "dreamed",
            "dream",
            "remembered",
            "memory",
            "flashback",
            "years ago",
            "before the death",
            "before her death",
            "before his death",
            "rumor",
            "rumour",
            "legend",
        ]
        .iter()
        .any(|marker| contains_phrase(&lower, marker))
        {
            continue;
        }
        let matched = tokens
            .iter()
            .filter(|token| contains_stemmed_word(&lower, token))
            .count();
        if matched < 2
            || !tokens
                .iter()
                .any(|token| token.len() >= 5 && contains_stemmed_word(&lower, token))
        {
            continue;
        }
        let read_aloud = (contains_word(&lower, "read") || contains_word(&lower, "reads"))
            && (contains_word(&lower, "aloud") || contains_word(&lower, "out"));
        let verb = contains_any_word(&lower, SECRET_DISCLOSURE_VERBS)
            || read_aloud
            || SECRET_DISCLOSURE_PHRASES
                .iter()
                .any(|phrase| contains_phrase(&lower, phrase));
        let written = contains_any_word(&lower, SECRET_WRITTEN_CHANNELS);
        let generic_actor = contains_any_word(&lower, SECRET_GENERIC_ACTORS);
        if !(verb && (written || generic_actor)) {
            continue;
        }
        // If an in-circle actor/author appears before the first disclosure verb,
        // treat the sentence as the holder's own knowledge/private writing.
        let mut verb_positions: Vec<usize> = SECRET_DISCLOSURE_VERBS
            .iter()
            .filter_map(|verb| lower.match_indices(verb).next().map(|(pos, _)| pos))
            .collect();
        if read_aloud && let Some(pos) = lower.find("read").or_else(|| lower.find("reads")) {
            verb_positions.push(pos);
        }
        let first_verb_pos = verb_positions.into_iter().min().unwrap_or(lower.len());
        let in_circle_before = in_circle_names.iter().any(|name| {
            let name = name.to_ascii_lowercase();
            lower
                .match_indices(&name)
                .next()
                .is_some_and(|(pos, _)| pos < first_verb_pos)
        });
        let holder_before = holder_names.iter().any(|name| {
            let name = name.to_ascii_lowercase();
            lower
                .match_indices(&name)
                .next()
                .is_some_and(|(pos, _)| pos < first_verb_pos)
        });
        if in_circle_before || holder_before {
            continue;
        }
        let quote = context_quote(scene.text, range);
        let message = format!(
            "book {} chapter {} scene {}: paraphrased secret fact '{}' is disclosed through a generic/reported/written channel — no recorded reveal before this scene ({})",
            scene.book_number, scene.chapter_number, scene.scene_order, fact_id, quote
        );
        return Some(finding(
            "secret_leak",
            ClaimValidationSeverity::Warning,
            message,
            range,
            vec![fact_id.to_string(), scene.scene_id.to_string()],
            quote,
            format!("secret-generic:{}:{}", fact_id, scene.scene_id),
        ));
    }
    None
}

// ── report assembly ────────────────────────────────────────────────────

pub fn validate_scene_claims(
    scene: &SceneValidationInputV1<'_>,
    context: &ClaimValidationContextV1,
    adjudicator: Option<&dyn SemanticClaimAdjudicator>,
) -> ClaimValidationReportV1 {
    let mut findings = Vec::new();
    let mut lexical_prefilter_hit_count = 0usize;
    for fact in &context.attributes {
        if lexical_prefilter_hit(scene.text, &fact.key) {
            lexical_prefilter_hit_count += 1;
        }
        if let Some(finding) = detect_attribute_prose_contradiction(scene, fact) {
            findings.push(finding);
        }
    }
    for fact in &context.knowledge {
        if let Some(finding) = detect_knowledge_paraphrase_leak(scene, fact) {
            findings.push(finding);
        }
    }
    for candidate in &context.secrets {
        if let Some(finding) = detect_secret_narration_leak(scene, candidate) {
            findings.push(finding);
        }
    }
    let semantic_status = match adjudicator {
        None => ClaimValidationLaneStatus::Degraded {
            reason: "no semantic adjudication route configured; deterministic lanes only".into(),
        },
        Some(port) => {
            let request = SemanticAdjudicationRequestV1 {
                scene_id: scene.scene_id.to_string(),
                text: scene.text.to_string(),
                claims: context
                    .attributes
                    .iter()
                    .map(|fact| SemanticClaimV1 {
                        check_type: "canonical_fact_prose_drift".into(),
                        description: format!("{} = {}", fact.key, fact.value),
                        canonical_value: fact.value.clone(),
                        evidence_quote: scene.text.to_string(),
                    })
                    .chain(context.knowledge.iter().map(|fact| SemanticClaimV1 {
                        check_type: "knowledge_timing".into(),
                        description: fact.fact.clone(),
                        canonical_value: format!(
                            "learned in chapter {}",
                            fact.learned_chapter_number
                        ),
                        evidence_quote: scene.text.to_string(),
                    }))
                    .collect(),
            };
            match port.adjudicate(&request) {
                Ok(extra) => {
                    findings.extend(extra);
                    ClaimValidationLaneStatus::Complete
                }
                Err(reason) => ClaimValidationLaneStatus::Degraded {
                    reason: format!("semantic adjudication unavailable: {reason}"),
                },
            }
        }
    };
    ClaimValidationReportV1 {
        findings,
        lexical_prefilter_hit_count,
        lane_statuses: vec![
            ClaimValidationLaneStatusEntryV1 {
                lane: ClaimValidationLane::LexicalPrefilter,
                status: ClaimValidationLaneStatus::Complete,
            },
            ClaimValidationLaneStatusEntryV1 {
                lane: ClaimValidationLane::Deterministic,
                status: ClaimValidationLaneStatus::Complete,
            },
            ClaimValidationLaneStatusEntryV1 {
                lane: ClaimValidationLane::SemanticAdjudication,
                status: semantic_status.clone(),
            },
        ],
        semantic_status,
    }
}

#[cfg(test)]
#[path = "claim_validation_tests.rs"]
mod tests;
