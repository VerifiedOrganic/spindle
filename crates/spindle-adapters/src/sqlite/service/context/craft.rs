use super::{parse_content_rating_str, truncate_chars};
use crate::sqlite::records::{
    CharacterEmotionalProfile, CharacterState, CharacterVoiceProfile, Scene,
};
use crate::sqlite::repository::{
    DraftingCueRevision, DraftingCueSource, ObservedStateField, Repository,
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
    pub cue_history: &'a BTreeMap<String, Vec<DraftingCueRevision>>,
    pub position: (i32, i32, i32),
    pub rating: Option<&'a ContentRating>,
}

impl DraftingEvidenceScope<'_> {
    pub fn allows(&self, source_id: Option<&str>) -> bool {
        source_id.is_none_or(|id| self.eligible_scene(id).is_some())
    }

    fn eligible_scene(&self, id: &str) -> Option<&Scene> {
        let scene = self.scenes.iter().find(|scene| scene.id == id)?;
        let position = (scene.book_number, scene.chapter_number, scene.scene_order);
        let source_rating = parse_content_rating_str(&scene.content_rating)?;
        (position <= self.position && rating_clears(&source_rating, self.rating)).then_some(scene)
    }

    pub fn allows_cue(&self, link: Option<&str>, source: Option<&DraftingCueSource>) -> bool {
        let Some(id) = link else {
            // A relational cascade can clear a live link. The stored binding
            // still distinguishes a deleted source from an independent cue.
            return source.is_none();
        };
        match source {
            Some(source) => {
                source.scene_id == id
                    && source
                        .all_sources_clear(|id, revision| self.allows_cue_revision(id, revision))
            }
            None => self.allows_cue_revision(id, None),
        }
    }

    fn allows_cue_revision(&self, id: &str, bound: Option<&DraftingCueRevision>) -> bool {
        self.allows_cue_revision_with_rating(id, bound, None)
    }

    fn allows_cue_revision_with_rating(
        &self,
        id: &str,
        bound: Option<&DraftingCueRevision>,
        source_rating: Option<&str>,
    ) -> bool {
        let Some(scene) = self.scenes.iter().find(|scene| scene.id == id) else {
            return false;
        };
        if (scene.book_number, scene.chapter_number, scene.scene_order) >= self.position {
            return false;
        }
        let history = self
            .cue_history
            .get(id)
            .map(Vec::as_slice)
            .unwrap_or_default();
        let cleared = |rating: &str| {
            parse_content_rating_str(rating)
                .is_some_and(|rating| rating_clears(&rating, self.rating))
        };
        let Some(bound) = bound else {
            // Old records know their scene ID but cannot establish which
            // rating applied. All verifiable candidates must be compatible.
            return cleared(&scene.content_rating)
                && history.iter().all(|revision| {
                    revision.position < self.position && cleared(&revision.rating)
                });
        };
        if bound.position >= self.position || !cleared(source_rating.unwrap_or(&bound.rating)) {
            return false;
        }
        let live_number = history
            .last()
            .map_or(1, |revision| revision.number.saturating_add(1));
        let matches_live = bound.number == live_number
            && bound.rating == scene.content_rating
            && bound.fingerprint == Repository::scene_revision_fingerprint(scene);
        matches_live
            || history.iter().any(|revision| {
                revision.number == bound.number
                    && revision.rating == bound.rating
                    && revision.fingerprint == bound.fingerprint
            })
    }

    fn allows_state(&self, state: &CharacterState) -> bool {
        let position = (state.book_number, state.chapter_number, state.scene_order);
        if position >= self.position {
            return false;
        }
        match state.scene_id.as_deref() {
            Some(id) => {
                let clears = match state.drafting_source.as_ref() {
                    Some(source) if source.merged_state_rating.is_some() => {
                        source.scene_id == id
                            && source.all_sources_clear(|id, revision| {
                                revision.is_some()
                                    && self.allows_cue_revision_with_rating(
                                        id,
                                        revision,
                                        source.merged_state_rating.as_deref(),
                                    )
                            })
                    }
                    source => self.allows_cue(Some(id), source),
                };
                clears
                    && self.scenes.iter().any(|scene| {
                        scene.id == id
                            && (scene.book_number, scene.chapter_number, scene.scene_order)
                                == position
                    })
            }
            None => DraftingCueSource::has_story_start_anchor(state),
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
        let state_history = StateHistory {
            revisions: revisions_by_position,
            branch_depth,
            eligible,
            position: self.position,
            rating: self.rating,
        };
        let mut visible = BTreeMap::new();
        for ((id, _, _, _), revisions) in &state_history.revisions {
            // Keep nearest-branch precedence while allowing cleared revisions
            // of that branch's scene to contribute their own fields.
            for &state in revisions.iter().rev().filter(|state| {
                state.branch_id == revisions[0].branch_id
                    && state_history.eligible.contains(state.id.as_str())
            }) {
                let history = state_history.inherited_from(state);
                let mut entry = state.clone();
                let prior = visible.get(id);
                state_history.retain_eligible_field(
                    &mut entry.emotional_state,
                    state,
                    prior,
                    &history,
                    |s| &s.emotional_state,
                    ObservedStateField::EmotionalState,
                );
                state_history.retain_eligible_field(
                    &mut entry.goals,
                    state,
                    prior,
                    &history,
                    |s| &s.goals,
                    ObservedStateField::Goals,
                );
                state_history.retain_eligible_field(
                    &mut entry.status,
                    state,
                    prior,
                    &history,
                    |s| &s.status,
                    ObservedStateField::Status,
                );
                state_history.retain_eligible_field(
                    &mut entry.notes,
                    state,
                    prior,
                    &history,
                    |s| &s.notes,
                    ObservedStateField::Notes,
                );
                state_history.retain_eligible_field(
                    &mut entry.source_summary,
                    state,
                    prior,
                    &history,
                    |s| &s.source_summary,
                    ObservedStateField::SourceSummary,
                );
                visible.insert(*id, entry);
            }
        }
        visible
    }

    pub fn character_voice_profile(
        &self,
        profile: CharacterVoiceProfile,
    ) -> Option<CharacterVoiceProfileData> {
        self.allows_cue(
            profile.established_in_scene_id.as_deref(),
            profile.drafting_source.as_ref(),
        )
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
        source: Option<&DraftingCueSource>,
    ) -> Option<VoiceProfileSummary> {
        let established = profile
            .established_in_scene_id
            .as_ref()
            .map(|id| id.to_string());
        if !self.allows_cue(established.as_deref(), source) {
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

type StatePosition<'a> = (&'a str, i32, i32, i32);

struct StateHistory<'a, 'scope> {
    revisions: BTreeMap<StatePosition<'a>, Vec<&'a CharacterState>>,
    branch_depth: BTreeMap<&'scope str, usize>,
    position: (i32, i32, i32),
    rating: Option<&'scope ContentRating>,
    eligible: BTreeSet<&'a str>,
}

impl StateHistory<'_, '_> {
    fn rating_clears(&self, rating: &str) -> bool {
        parse_content_rating_str(rating).is_some_and(|rating| rating_clears(&rating, self.rating))
    }

    fn inherited_from<'a>(&'a self, mut source: &'a CharacterState) -> Vec<&'a CharacterState> {
        // A stored snapshot can inherit from a following scene if it was
        // written first, because continuity writes merge through scene_order + 1.
        let mut history = Vec::new();
        let id = source.character_id.as_str();
        let start = (id, i32::MIN, i32::MIN, i32::MIN);
        loop {
            let max_order = if source.scene_order == 0 {
                0
            } else {
                source.scene_order.saturating_add(1)
            };
            let end = (id, source.book_number, source.chapter_number, max_order);
            let Some(next) = self
                .revisions
                .range(start..=end)
                .rev()
                .find_map(|(_, revisions)| {
                    revisions.iter().copied().find(|next| {
                        Self::written_before(next, source) && self.visible_to(next, source)
                    })
                })
            else {
                break;
            };
            history.push(next);
            source = next;
        }
        history
    }

    fn visible_to(&self, prior: &CharacterState, state: &CharacterState) -> bool {
        self.branch_depth
            .get(state.branch_id.as_str())
            .is_some_and(|depth| {
                self.branch_depth
                    .get(prior.branch_id.as_str())
                    .is_some_and(|prior| prior >= depth)
            })
    }

    fn written_before(prior: &CharacterState, state: &CharacterState) -> bool {
        // A restore can allocate older writes in newer SQLite slots. Match
        // the repository's donor order, using rowid only to break time ties.
        (prior.created_at, prior.rowid) < (state.created_at, state.rowid)
    }

    fn first_field_observation<T: PartialEq + serde::Serialize>(
        &self,
        state: &CharacterState,
        value: &impl Fn(&CharacterState) -> &T,
        field: ObservedStateField,
        include_live: bool,
    ) -> Option<bool> {
        let scene_id = state.scene_id.as_deref()?;
        let key = (
            state.character_id.as_str(),
            state.book_number,
            state.chapter_number,
            state.scene_order,
        );
        let state_origin = state
            .drafting_source
            .as_ref()
            .and_then(|source| source.authored_state_scene_id.as_deref());
        let fingerprint = std::cell::OnceCell::new();
        let write_order = DraftingCueSource::state_write_order(state);
        // A newer ancestor can carry earlier observations. Use their write
        // order even when the snapshots have been moved or restored.
        self.revisions[&key]
            .iter()
            .copied()
            .filter(|prior| self.visible_to(prior, state))
            .flat_map(|prior| {
                let prior_source = prior.drafting_source.as_ref();
                let archived = prior_source
                    .and_then(|source| source.state_replay_history.as_deref())
                    .and_then(|history| {
                        let fingerprint = fingerprint
                            .get_or_init(|| ObservedStateField::fingerprint(value(state)));
                        match fingerprint {
                            Ok(fingerprint) => history.replay_clearance(
                                state,
                                field,
                                fingerprint,
                                self.position,
                                |rating| self.rating_clears(rating),
                            ),
                            Err(_) => Some((write_order, false)),
                        }
                    });
                let prior_order = DraftingCueSource::state_write_order(prior);
                let live = (include_live
                    && Self::written_before(prior, state)
                    && prior_order < write_order
                    && prior.scene_id.as_deref() == Some(scene_id)
                    && state_origin.is_none_or(|id| {
                        prior
                            .drafting_source
                            .as_ref()
                            .and_then(|source| source.authored_state_scene_id.as_deref())
                            .or(prior.scene_id.as_deref())
                            == Some(id)
                    })
                    && value(prior) == value(state))
                .then(|| {
                    let inherited = prior_source.and_then(|source| {
                        let fingerprint = fingerprint
                            .get_or_init(|| ObservedStateField::fingerprint(value(state)))
                            .as_ref()
                            .ok()?;
                        source.inherited_state_field(field, fingerprint)
                    });
                    (inherited.is_some()
                        || prior
                            .authored_fields
                            .is_none_or(|fields| field.authored(fields)))
                    .then(|| {
                        let clears = self.eligible.contains(prior.id.as_str())
                            && inherited.is_none_or(|proof| {
                                proof.clears(self.position, |rating| self.rating_clears(rating))
                            });
                        (prior_order, clears)
                    })
                })
                .flatten();
                archived.into_iter().chain(live)
            })
            .min()
            .map(|(_, clears)| clears)
    }

    fn retain_eligible_field<T: PartialEq + Clone + Default + serde::Serialize>(
        &self,
        field: &mut T,
        state: &CharacterState,
        prior: Option<&CharacterState>,
        history: &[&CharacterState],
        value: impl Fn(&CharacterState) -> &T,
        observed_field: ObservedStateField,
    ) {
        let was_authored = |fields| observed_field.authored(fields);
        let allows_authorship = |state: &CharacterState| {
            self.first_field_observation(state, &value, observed_field, true)
                .unwrap_or(true)
        };
        let fallback = || prior.map(&value).cloned().unwrap_or_default();
        let fingerprint = std::cell::OnceCell::new();
        let inherited_clearance = |source: &CharacterState| {
            let provenance = source.drafting_source.as_ref()?;
            let fingerprint = fingerprint
                .get_or_init(|| ObservedStateField::fingerprint(value(state)))
                .as_ref()
                .ok()?;
            let proof = provenance.inherited_state_field(observed_field, fingerprint)?;
            Some(proof.clears(self.position, |rating| self.rating_clears(rating)))
        };
        if state.authored_fields.is_some_and(was_authored) {
            if !allows_authorship(state) {
                *field = fallback();
            }
            return;
        }
        if let Some(clears) = inherited_clearance(state) {
            if !clears {
                *field = fallback();
            }
            return;
        }
        let mut has_witness = false;
        for source in history.iter().take_while(|source| value(source) == field) {
            if !self.eligible.contains(source.id.as_str()) {
                *field = fallback();
                return;
            }
            has_witness = true;
            if let Some(clears) = inherited_clearance(source) {
                if !clears {
                    *field = fallback();
                }
                return;
            }
            if source.authored_fields.is_some_and(was_authored) {
                if !allows_authorship(source) {
                    *field = fallback();
                }
                return;
            }
        }
        // A modern patch that omitted this field proves the merged snapshot
        // alone cannot establish it when no inherited observation survives.
        if state.authored_fields.is_some()
            && !has_witness
            && self.first_field_observation(state, &value, observed_field, false) != Some(true)
        {
            *field = fallback();
        }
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
        let cleared = |candidate: Option<&ContentRating>| {
            candidate.is_some_and(|source| rating_clears(source, Some(rating)))
        };
        let authored_rating = outline
            .guidance_source_rating
            .as_deref()
            .and_then(parse_content_rating_str);
        if !cleared(authored_rating.as_ref()) {
            return None;
        }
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
        if saved_ratings
            .values()
            .any(|rating| !cleared(rating.as_ref()))
            || plan.is_some_and(|plan| {
                plan.scenes.iter().any(|scene| {
                    !cleared(scene.content_rating.as_ref().or_else(|| {
                        saved_ratings
                            .get(&scene.scene_order)
                            .and_then(Option::as_ref)
                    }))
                })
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

pub(super) fn rating_clears(source: &ContentRating, target: Option<&ContentRating>) -> bool {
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
