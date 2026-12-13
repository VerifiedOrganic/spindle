use super::{parse_content_rating_str, truncate_chars};
use crate::sqlite::records::{
    CharacterEmotionalProfile, CharacterState, CharacterVoiceProfile, Scene,
};
use spindle_core::models::{
    CharacterEmotionalProfileData, CharacterVoiceProfileData, ContentRating,
};
use spindle_core::provenance::{Provenance, RecordId};
use spindle_core::subject_snapshot::{CharacterStateSummary, VoiceProfileSummary};
use std::collections::{BTreeMap, BTreeSet};

const MAX_CUES: usize = 4;
const MAX_CUE_CHARS: usize = 100;
const MAX_EXAMPLES: usize = 2;
const MAX_EXAMPLE_CHARS: usize = 180;

pub(super) struct DraftingEvidenceScope<'a> {
    pub scenes: &'a [Scene],
    pub position: (i32, i32, i32),
    pub rating: Option<&'a ContentRating>,
}

impl DraftingEvidenceScope<'_> {
    pub fn allows(&self, source_id: Option<&str>) -> bool {
        source_id.is_none_or(|id| self.eligible_scene(id).is_some())
    }

    fn eligible_scene(&self, id: &str) -> Option<&Scene> {
        let scene = self.scenes.iter().find(|scene| scene.id == id)?;
        if (scene.book_number, scene.chapter_number, scene.scene_order) > self.position {
            return None;
        }
        let source_rating = parse_content_rating_str(&scene.content_rating)?;
        let cleared = match source_rating {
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
        };
        cleared.then_some(scene)
    }

    fn allows_state(&self, state: &CharacterState) -> bool {
        let position = (state.book_number, state.chapter_number, state.scene_order);
        if position >= self.position {
            return false;
        }
        match state.scene_id.as_deref() {
            Some(id) => self.eligible_scene(id).is_some_and(|scene| {
                (scene.book_number, scene.chapter_number, scene.scene_order) == position
            }),
            None => position == (1, 1, 0),
        }
    }

    pub fn entry_states<'a>(
        &self,
        states: &'a [CharacterState],
        branch_lineage: &[String],
    ) -> BTreeMap<&'a str, CharacterState> {
        let mut revisions_by_position = BTreeMap::<_, Vec<_>>::new();
        for state in states {
            revisions_by_position
                .entry((
                    state.character_id.as_str(),
                    state.book_number,
                    state.chapter_number,
                    state.scene_order,
                ))
                .or_default()
                .push(state);
        }
        let branch_depth: BTreeMap<_, _> = branch_lineage
            .iter()
            .enumerate()
            .map(|(depth, branch)| (branch.as_str(), depth))
            .collect();
        let eligible: BTreeSet<_> = states
            .iter()
            .filter(|state| self.allows_state(state))
            .map(|state| state.id.as_str())
            .collect();
        let mut visible = BTreeMap::new();
        for ((id, _, _, _), revisions) in &revisions_by_position {
            // The repository supplies nearest-branch precedence and then the
            // newest revision at each narrative position.
            let state = revisions[0];
            if !eligible.contains(state.id.as_str()) {
                continue;
            }

            // Full snapshots can carry fields from records that existed when
            // they were written. Continuity writes merge through scene_order + 1,
            // including when a following scene was written first.
            let mut history = Vec::new();
            let mut source = state;
            let start = (*id, i32::MIN, i32::MIN, i32::MIN);
            while let Some(source_depth) = branch_depth.get(source.branch_id.as_str()) {
                let max_order = if source.scene_order == 0 {
                    0
                } else {
                    source.scene_order.saturating_add(1)
                };
                let end = (*id, source.book_number, source.chapter_number, max_order);
                let Some(next) =
                    revisions_by_position
                        .range(start..=end)
                        .rev()
                        .find_map(|(_, revisions)| {
                            revisions.iter().copied().find(|next| {
                                next.rowid < source.rowid
                                    && branch_depth
                                        .get(next.branch_id.as_str())
                                        .is_some_and(|next_depth| next_depth >= source_depth)
                            })
                        })
                else {
                    break;
                };
                history.push((next, eligible.contains(next.id.as_str())));
                source = next;
            }
            let mut entry = state.clone();
            let prior = visible.get(id);
            retain_eligible_field(&mut entry.emotional_state, prior, &history, |s| {
                &s.emotional_state
            });
            retain_eligible_field(&mut entry.goals, prior, &history, |s| &s.goals);
            retain_eligible_field(&mut entry.status, prior, &history, |s| &s.status);
            retain_eligible_field(&mut entry.notes, prior, &history, |s| &s.notes);
            retain_eligible_field(&mut entry.source_summary, prior, &history, |s| {
                &s.source_summary
            });
            visible.insert(*id, entry);
        }
        visible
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

fn retain_eligible_field<T: PartialEq + Clone + Default>(
    field: &mut T,
    eligible: Option<&CharacterState>,
    history: &[(&CharacterState, bool)],
    value: impl Fn(&CharacterState) -> &T,
) {
    let copied_from_withheld_state = history
        .iter()
        .take_while(|(state, _)| value(state) == field)
        .any(|(_, allowed)| !allowed);
    if copied_from_withheld_state {
        *field = eligible.map(value).cloned().unwrap_or_default();
    }
}

pub(super) fn snapshot_entry_state(state: &CharacterState) -> CharacterStateSummary {
    CharacterStateSummary {
        emotional_state: state.emotional_state.clone(),
        goals: state.goals.clone(),
        status: state.status.clone(),
        notes: state.notes.clone(),
        source_summary: state.source_summary.clone(),
        provenance: state
            .scene_id
            .as_deref()
            .map(|scene_id| Provenance::scene(RecordId::new(scene_id.to_string()), None))
            .unwrap_or_else(|| Provenance::asserted_by_author(state.created_at)),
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

pub(super) fn has_free_form_chapter_guidance(
    outline: &crate::sqlite::records::ChapterOutline,
    origin: crate::sqlite::repository::ChapterOutlineOrigin,
) -> bool {
    origin != crate::sqlite::repository::ChapterOutlineOrigin::Derived
        && outline.beats.is_empty()
        && !outline.content.trim().is_empty()
}

pub(super) fn cleared_chapter_guidance(
    outline: &crate::sqlite::records::ChapterOutline,
    plan: Option<&crate::sqlite::records::ChapterPlan>,
    scenes: &[Scene],
    chapter: (i32, i32),
    rating: &ContentRating,
) -> Option<spindle_core::models::PrepareSceneChapterGuidance> {
    if *rating != ContentRating::Explicit {
        let saved_ratings: BTreeMap<_, _> = scenes
            .iter()
            .filter(|scene| (scene.book_number, scene.chapter_number) == chapter)
            .map(|scene| {
                (
                    scene.scene_order,
                    parse_content_rating_str(&scene.content_rating),
                )
            })
            .collect();
        let cleared = |candidate: Option<&ContentRating>| {
            candidate.is_some_and(|source| rating_clears(source, Some(rating)))
        };
        let plan = plan.filter(|plan| !plan.scenes.is_empty())?;
        if saved_ratings
            .values()
            .any(|rating| !cleared(rating.as_ref()))
            || plan.scenes.iter().any(|scene| {
                !cleared(scene.content_rating.as_ref().or_else(|| {
                    saved_ratings
                        .get(&scene.scene_order)
                        .and_then(Option::as_ref)
                }))
            })
        {
            return None;
        }
    }
    Some(spindle_core::models::PrepareSceneChapterGuidance {
        chapter_id: outline.chapter_id.clone(),
        branch_id: outline.branch_id.clone(),
        updated_at: outline.updated_at.to_rfc3339(),
        format: outline.format.clone(),
        content: truncate_chars(outline.content.trim(), 640),
    })
}

fn rating_clears(source: &ContentRating, target: Option<&ContentRating>) -> bool {
    match source {
        ContentRating::General => true,
        ContentRating::Teen => target.is_some_and(|rating| *rating != ContentRating::General),
        ContentRating::Mature => matches!(
            target,
            Some(ContentRating::Mature | ContentRating::Explicit)
        ),
        ContentRating::Explicit => target == Some(&ContentRating::Explicit),
    }
}
