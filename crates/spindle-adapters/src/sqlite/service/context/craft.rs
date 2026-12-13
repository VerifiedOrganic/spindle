use super::{parse_content_rating_str, truncate_chars};
use crate::sqlite::records::{CharacterEmotionalProfile, CharacterVoiceProfile, Scene};
use spindle_core::models::{
    CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating,
};
use spindle_core::subject_snapshot::VoiceProfileSummary;

const MAX_CUES: usize = 4;
const MAX_CUE_CHARS: usize = 100;
const MAX_EXAMPLES: usize = 2;
const MAX_EXAMPLE_CHARS: usize = 180;

pub(super) struct VoiceScope<'a> {
    pub scenes: &'a [Scene],
    pub position: (i32, i32, i32),
    pub rating: Option<&'a ContentRating>,
}

impl VoiceScope<'_> {
    pub fn allows(&self, source_id: Option<&str>) -> bool {
        let Some(id) = source_id else {
            return true;
        };
        let Some(scene) = self.scenes.iter().find(|scene| scene.id == id) else {
            return false;
        };
        if (scene.book_number, scene.chapter_number, scene.scene_order) > self.position {
            return false;
        }
        let Some(source_rating) = parse_content_rating_str(&scene.content_rating) else {
            return false;
        };
        match source_rating {
            ContentRating::General => true,
            ContentRating::Teen => self
                .rating
                .is_some_and(|target| *target != ContentRating::General),
            ContentRating::Mature => {
                matches!(
                    self.rating,
                    Some(ContentRating::Mature | ContentRating::Explicit)
                )
            }
            ContentRating::Explicit => self.rating == Some(&ContentRating::Explicit),
        }
    }

    pub fn character_voice_profile(
        &self,
        profile: CharacterVoiceProfile,
    ) -> Option<CharacterVoiceProfileData> {
        self.allows(profile.established_in_scene_id.as_deref())
            .then(|| {
                bounded_voice_profile(CharacterVoiceProfileData {
                    tone: profile.tone,
                    vocabulary: profile.vocabulary,
                    sentence_structure: profile.sentence_structure,
                    tics: profile.tics,
                    forbidden_words: profile.forbidden_words,
                    example_lines: profile.example_lines,
                    established_in_scene_id: profile.established_in_scene_id,
                    updated_at: profile.updated_at.map(|time| time.to_rfc3339()),
                })
            })
            .flatten()
    }

    pub fn snapshot_voice_profile(
        &self,
        profile: VoiceProfileSummary,
    ) -> Option<VoiceProfileSummary> {
        let established = profile
            .established_in_scene_id
            .as_ref()
            .map(|id| id.to_string());
        if !self.allows(established.as_deref()) {
            return None;
        }
        let bounded = bounded_voice_profile(CharacterVoiceProfileData {
            tone: profile.tone,
            vocabulary: profile.vocabulary,
            sentence_structure: profile.sentence_structure,
            tics: profile.tics,
            forbidden_words: profile.forbidden_words,
            example_lines: profile.example_lines,
            established_in_scene_id: established,
            updated_at: profile.updated_at,
        })?;
        Some(VoiceProfileSummary {
            tone: bounded.tone,
            vocabulary: bounded.vocabulary,
            sentence_structure: bounded.sentence_structure,
            tics: bounded.tics,
            forbidden_words: bounded.forbidden_words,
            example_lines: bounded.example_lines,
            established_in_scene_id: profile.established_in_scene_id,
            updated_at: bounded.updated_at,
            provenance: profile.provenance,
        })
    }
}

fn cue(text: &str, max_chars: usize) -> Option<String> {
    let text = text.trim();
    (!text.is_empty()).then(|| truncate_chars(text, max_chars))
}

fn cues(values: Vec<String>, max_items: usize, max_chars: usize) -> Vec<String> {
    values
        .into_iter()
        .filter_map(|value| cue(&value, max_chars))
        .take(max_items)
        .collect()
}

fn bounded_voice_profile(
    mut profile: CharacterVoiceProfileData,
) -> Option<CharacterVoiceProfileData> {
    profile.tone = profile
        .tone
        .as_deref()
        .and_then(|value| cue(value, MAX_CUE_CHARS));
    profile.vocabulary = cues(profile.vocabulary, MAX_CUES, MAX_CUE_CHARS);
    profile.sentence_structure = cues(profile.sentence_structure, MAX_CUES, MAX_CUE_CHARS);
    profile.tics = cues(profile.tics, MAX_CUES, MAX_CUE_CHARS);
    // Disallowed phrases have exact wording. Skip overlong items to preserve that wording.
    profile.forbidden_words = profile
        .forbidden_words
        .into_iter()
        .filter(|word| word.chars().count() <= MAX_CUE_CHARS)
        .filter_map(|word| cue(&word, MAX_CUE_CHARS))
        .take(MAX_CUES)
        .collect();
    profile.example_lines = cues(profile.example_lines, MAX_EXAMPLES, MAX_EXAMPLE_CHARS);
    (profile.tone.is_some()
        || !profile.vocabulary.is_empty()
        || !profile.sentence_structure.is_empty()
        || !profile.tics.is_empty()
        || !profile.forbidden_words.is_empty()
        || !profile.example_lines.is_empty())
    .then_some(profile)
}

pub(super) fn emotional_profile(
    profile: CharacterEmotionalProfile,
) -> Option<CharacterEmotionalProfileData> {
    let flex_range = profile
        .flex_range
        .map(|range| {
            let mut range = range.into_core();
            range.low = range
                .low
                .as_deref()
                .and_then(|value| cue(value, MAX_CUE_CHARS));
            range.high = range
                .high
                .as_deref()
                .and_then(|value| cue(value, MAX_CUE_CHARS));
            range
        })
        .filter(|range| range.low.is_some() || range.high.is_some());
    let profile = CharacterEmotionalProfileData {
        base_emotions: profile
            .base_emotions
            .into_iter()
            .filter_map(|(key, value)| {
                let key = cue(&key, MAX_CUE_CHARS)?;
                let value = match value {
                    serde_json::Value::String(text) => {
                        serde_json::Value::String(cue(&text, MAX_CUE_CHARS)?)
                    }
                    other if other.to_string().chars().count() <= MAX_CUE_CHARS => other,
                    _ => return None,
                };
                Some((key, value))
            })
            .take(MAX_CUES)
            .collect(),
        suppressed: cues(profile.suppressed, MAX_CUES, MAX_CUE_CHARS),
        triggers: cues(profile.triggers, MAX_CUES, MAX_CUE_CHARS),
        defense_mechanisms: cues(profile.defense_mechanisms, MAX_CUES, MAX_CUE_CHARS),
        flex_range,
    };
    (!profile.base_emotions.is_empty()
        || !profile.suppressed.is_empty()
        || !profile.triggers.is_empty()
        || !profile.defense_mechanisms.is_empty()
        || profile.flex_range.is_some())
    .then_some(profile)
}
